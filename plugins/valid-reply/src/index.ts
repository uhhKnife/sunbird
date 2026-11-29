const { gateway } = phoenix;

const CONCURRENCY = 2;
const SEEN_LIMIT = 2048;

interface Pending {
  message: Phoenix.GatewayMessage;
  channel: string;
  target: string;
}

// Replies already looked at, so a reload doesn't fetch their target again.
const seen = new Set<string>();
const queue: Pending[] = [];
let running = 0;
let pausedUntil = 0;

const markSeen = (id: string) => {
  if (seen.size >= SEEN_LIMIT) seen.delete(seen.values().next().value!);
  seen.add(id);
};

// Stored message keys end in the message id, zero-padded to 20 digits.
const storedLocally = async (id: string) => {
  const rows = await phoenix.stores.sql("SELECT 1 FROM messages WHERE k LIKE ? LIMIT 1", `%${id.padStart(20, "0")}`);
  return rows.length > 0;
};

// Only the app's copy of the reply changes: enqueued events skip plugins and
// never reach Discord. A `null` target shows as deleted.
const update = (message: Phoenix.GatewayMessage, target: Phoenix.Message | null) => {
  phoenix.enqueue(gateway.messageUpdate, {
    id: message.id,
    channel_id: message.channel_id,
    ...(message.guild_id ? { guild_id: message.guild_id } : {}),
    referenced_message: target,
  });
};

// User accounts can't fetch one message by id, so this asks for the one
// message around it, which is that message when it still exists.
const lookup = async ({ message, channel, target }: Pending) => {
  if (await storedLocally(target)) return;
  const res = await phoenix.discord.get(`/channels/${channel}/messages?limit=1&around=${target}`);
  if (res.status === 429) {
    const retry = Number(res.json<{ retry_after?: number }>()?.retry_after ?? 5);
    pausedUntil = Date.now() + Math.max(1, retry) * 1000;
    seen.delete(message.id);
    return;
  }
  // No access to the channel says nothing about whether the message exists.
  if (res.status === 403) return;
  if (!res.ok && res.status !== 404) return;
  const found = res.ok ? res.json<Phoenix.Message[]>()?.find((m) => m.id === target) : undefined;
  update(message, found ?? null);
};

// Lookups never hold up a response: the replies are updated once their
// target arrives.
const pump = () => {
  while (running < CONCURRENCY && queue.length) {
    // Plugins have no timers, so after a 429 the queue waits for the next
    // message load or event past the pause.
    if (Date.now() < pausedUntil) return;
    const pending = queue.shift()!;
    running++;
    lookup(pending)
      .catch((err) => phoenix.log.warn(`loading the reply target ${pending.target}: ${err}`))
      .finally(() => {
        running--;
        pump();
      });
  }
};

// Discord leaves `referenced_message` out (rather than `null`, which means
// deleted) when it didn't load the target, and the app then can't show it.
const check = (message: Phoenix.GatewayMessage) => {
  const reference = message?.message_reference;
  const target = reference?.message_id;
  if (!target || message.referenced_message !== undefined || seen.has(message.id)) return;
  // Forwards carry their content in `message_snapshots` instead.
  if (reference.type === 1) return;
  markSeen(message.id);
  queue.push({ message, channel: reference.channel_id ?? message.channel_id, target });
};

phoenix.discord.onResponse({ method: "GET", pathPrefix: "/channels/", pathSuffix: "/messages" }, (res) => {
  if (res.status !== 200 || !res.body.includes("message_reference")) return;
  const messages = res.json<Phoenix.GatewayMessage[]>();
  if (!Array.isArray(messages)) return;
  for (const message of messages) check(message);
  pump();
});
