const { gateway } = phoenix;

const MENTION = /<@!?(\d{15,22})>/g;
const CONCURRENCY = 2;
const CACHE_LIMIT = 1024;

// Users fetched so far, `null` for one Discord would not show.
const users = new Map<string, Phoenix.User | null>();
// Messages waiting on a lookup, by the user they wait for.
const waiting = new Map<string, Map<string, Phoenix.GatewayMessage>>();
const queue: string[] = [];
let running = 0;
let pausedUntil = 0;

const remember = (id: string, user: Phoenix.User | null) => {
  if (users.size >= CACHE_LIMIT) users.delete(users.keys().next().value!);
  users.set(id, user);
};

// Mentions Discord leaves out of `mentions`: people outside the server, and
// mentions inside embeds or forwarded messages.
const textOf = (message: Phoenix.GatewayMessage): string[] => {
  const parts: string[] = [message.content ?? ""];
  const embeds = (list: Phoenix.Embed[] | undefined) => {
    for (const embed of list ?? []) {
      parts.push(embed.title ?? "", embed.description ?? "", embed.footer?.text ?? "", embed.author?.name ?? "");
      for (const field of embed.fields ?? []) parts.push(field.name ?? "", field.value ?? "");
    }
  };
  embeds(message.embeds);
  for (const snapshot of message.message_snapshots ?? []) {
    parts.push(snapshot.message?.content ?? "");
    embeds(snapshot.message?.embeds);
  }
  return parts;
};

const missing = (message: Phoenix.GatewayMessage): string[] => {
  const known = new Set((message.mentions ?? []).map((user) => user.id));
  const ids = new Set<string>();
  for (const text of textOf(message)) {
    for (const [, id] of text.matchAll(MENTION)) if (!known.has(id)) ids.add(id);
  }
  return [...ids];
};

// Adds the users already fetched, and says whether any were added.
const fill = (message: Phoenix.GatewayMessage): boolean => {
  let added = false;
  for (const id of missing(message)) {
    const user = users.get(id);
    if (!user) continue;
    message.mentions = [...(message.mentions ?? []), user];
    added = true;
  }
  return added;
};

// Only the app's copy of the message changes: enqueued events skip plugins
// and never reach Discord.
const update = (message: Phoenix.GatewayMessage) => {
  phoenix.enqueue(gateway.messageUpdate, {
    id: message.id,
    channel_id: message.channel_id,
    ...(message.guild_id ? { guild_id: message.guild_id } : {}),
    mentions: message.mentions,
  });
};

const settle = (id: string) => {
  const messages = waiting.get(id);
  waiting.delete(id);
  for (const message of messages?.values() ?? []) if (fill(message)) update(message);
};

// `/users/{id}` answers user accounts with 403, so lookups go through the
// profile. They never hold up a response: messages that wait on one are
// updated once it arrives.
const pump = () => {
  while (running < CONCURRENCY && queue.length) {
    // Plugins have no timers, so after a 429 the queue waits for the next
    // message load or event past the pause.
    if (Date.now() < pausedUntil) return;
    const id = queue.shift()!;
    running++;
    phoenix.discord
      .get(`/users/${id}/profile`)
      .then((res) => {
        if (res.status === 429) {
          const retry = Number(res.json<{ retry_after?: number }>()?.retry_after ?? 5);
          pausedUntil = Date.now() + Math.max(1, retry) * 1000;
          queue.unshift(id);
          return;
        }
        remember(id, res.ok ? (res.json<{ user?: Phoenix.User }>()?.user ?? null) : null);
        settle(id);
      })
      .catch((err) => {
        phoenix.log.warn(`looking up ${id}: ${err}`);
        remember(id, null);
        settle(id);
      })
      .finally(() => {
        running--;
        pump();
      });
  }
};

const request = (id: string, message: Phoenix.GatewayMessage) => {
  let messages = waiting.get(id);
  if (!messages) {
    messages = new Map();
    waiting.set(id, messages);
    queue.push(id);
  }
  messages.set(message.id, message);
};

// Fills what it can now and queues the rest. Returns whether it filled any.
const check = (message: Phoenix.GatewayMessage): boolean => {
  if (!message?.id || !message.channel_id) return false;
  const filled = fill(message);
  for (const id of missing(message)) if (!users.has(id)) request(id, message);
  return filled;
};

phoenix.discord.onResponse({ method: "GET", pathPrefix: "/channels/", pathSuffix: "/messages" }, (res) => {
  if (res.status !== 200 || !res.body.includes("<@")) return;
  const messages = res.json<Phoenix.GatewayMessage[]>();
  if (!Array.isArray(messages)) return;
  let changed = false;
  for (const message of messages) if (check(message)) changed = true;
  pump();
  return changed ? { body: messages } : undefined;
});

const live = (message: Phoenix.GatewayMessage) => {
  if (check(message)) update(message);
  pump();
};
if (gateway.messageCreate) phoenix.on(gateway.messageCreate, live);
if (gateway.messageUpdate) phoenix.on(gateway.messageUpdate, live);
