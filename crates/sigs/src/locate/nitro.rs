//! Phoenix's Nitro checks behind Go Live quality, color themes and app icons:
//! the stream quality table's check, `canUsePremiumFeature` and the premium
//! perks accessor.

use std::collections::HashMap;

use crate::{
   Found,
   index::{
      Func,
      Index,
      Op,
   },
};

/// Nitro Basic's and Classic's feature lists on the build where unlocking one
/// feature at a time showed app icons as 0x17. No code passes the id as a
/// constant, so it is trusted only while the lists around it stay the same: a
/// new or renumbered feature changes them.
const BASIC_FEATURES: [u8; 11] = [
   0x00, 0x01, 0x05, 0x06, 0x08, 0x0B, 0x0D, 0x0F, 0x15, 0x16, 0x17,
];
const CLASSIC_FEATURES: [u8; 8] = [0x00, 0x01, 0x02, 0x08, 0x12, 0x15, 0x16, 0x17];
const MEASURED_APP_ICONS: u8 = 0x17;
/// Nitro's own list, every feature in order.
const FEATURE_COUNT: u8 = 0x1C;

/// Phoenix's Go Live stream quality check,
/// `bool f(&User, has_guild, guild_tier, preset, resolution, fps)`.
///
/// Found from the static 18-entry `ApplicationStreamSettingRequirements` table
/// (starting with Source at 60, 30 and 15 FPS, each requiring full Nitro): the
/// check loads it in each of its Nitro and guild branches.
pub fn stream_quality(ix: &Index<'_>) -> Found<usize> {
   const TABLE_HEAD: [u8; 48] = [
      0x00, 0x00, 0x00, 0x00, 0x3C, 0x00, 0x00, 0x00, 0xFF, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
      0x00, 0x00, 0x00, 0x00, 0x00, 0x1E, 0x00, 0x00, 0x00, 0xFF, 0x00, 0x00, 0x01, 0x00, 0x00,
      0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0F, 0x00, 0x00, 0x00, 0xFF, 0x00, 0x00, 0x01, 0x00,
      0x00, 0x00, 0x00,
   ];
   let mut loads = HashMap::<usize, usize>::new();
   for table in ix.text(&TABLE_HEAD) {
      for (site, _) in ix.loads_of(table..table + 1) {
         if let Some(func) = ix.function(site) {
            *loads.entry(func.start).or_default() += 1;
         }
      }
   }
   let checks = loads
      .into_iter()
      .filter(|&(_, count)| count >= 2)
      .map(|(func, _)| func)
      .collect::<Vec<_>>();
   crate::one("stream quality check", &checks)
}

/// Phoenix's `canUsePremiumFeature(feature, tier, ..) -> bool`, and the
/// feature the Go Live picker asks it for before HD.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct PremiumFeature {
   pub func:        usize,
   /// `STREAM_HIGH_QUALITY`: the HD preset, its upsell and the picker's Nitro
   /// banner all ask for it.
   pub stream_high: u8,
   /// The feature User Settings, Appearance, App Icon asks for, when the tier
   /// lists are the ones it was measured on.
   pub app_icons:   Option<u8>,
}

/// The premium feature check and its stream feature.
///
/// The check keeps a static list of features per tier and loads each with its
/// length, Nitro's being every feature in order (`00 01 .. 1B`). Other enums
/// list `00 .. 1B` too, but only the check loads more lists beside it. The
/// stream feature comes from the picker's "Stream in HD resolution" banner,
/// which opens with a call to a gate passing the feature as its second
/// argument.
pub fn premium_feature(ix: &Index<'_>) -> Found<PremiumFeature> {
   let every = (0..FEATURE_COUNT).collect::<Vec<u8>>();
   let mut funcs = ix
      .text(&every)
      .into_iter()
      .flat_map(|list| ix.loads_of(list..list + 1))
      .filter_map(|(site, _)| leaf_at(ix, site))
      .filter(|&(start, end)| {
         let lists = tier_lists(ix, start, end);
         lists.len() >= 2 && lists.contains(&every)
      })
      .collect::<Vec<_>>();
   funcs.sort_unstable();
   funcs.dedup();
   let (start, end) = crate::one("premium feature check", &funcs)?;

   let banner = ix
      .literal(b"Stream in HD resolution")
      .one("HD stream banner")?;
   let stream_high = stream_gate(ix, &banner)?;

   let lists = tier_lists(ix, start, end);
   let measured = lists.len() == 3
      && lists.contains(&every)
      && lists.iter().any(|list| list.as_slice() == BASIC_FEATURES)
      && lists.iter().any(|list| list.as_slice() == CLASSIC_FEATURES);
   Ok(PremiumFeature {
      func: start,
      stream_high,
      app_icons: measured.then_some(MEASURED_APP_ICONS),
   })
}

/// The feature the banner's first gate asks for: of the banner's first calls,
/// the first whose callee sets its second argument to a small constant
/// before it calls on.
fn stream_gate(ix: &Index<'_>, banner: &Func<'_>) -> Found<u8> {
   const CALLS: usize = 4;
   const HEAD: usize = 8;
   let feature = ix.isa.arg(1).ok_or("no second argument register")?;
   banner
      .calls()
      .into_iter()
      .take(CALLS)
      .find_map(|callee| {
         let head = ix.func(callee).ok()?.head(HEAD);
         let set = head.iter().position(|step| {
            matches!(step.op, Op::Imm { reg, value } if reg == feature && value < u64::from(FEATURE_COUNT))
         })?;
         head[set + 1..]
            .iter()
            .any(|step| matches!(step.op, Op::Call(_) | Op::Jump(_)))
            .then(|| match head[set].op {
               Op::Imm { value, .. } => u8::try_from(value).ok(),
               _ => None,
            })
            .flatten()
      })
      .ok_or_else(|| format!("the HD stream banner at {banner:?} opens with no feature gate"))
}

/// The leaf holding `site`, `(start, end)` through its first return after
/// `site`, which calls nothing. Phoenix reaches the check by jumping to it, so
/// on Win64, where leaves have no unwind entry, no call target starts it and
/// the index folds it into the function before: it starts after the `int3`
/// padding closest before `site`. Its own jump tables rule out ending the
/// previous function at a jump.
fn leaf_at(ix: &Index<'_>, site: usize) -> Option<(usize, usize)> {
   let steps = ix.function(site)?.steps();
   let at = steps.iter().position(|step| step.at == site)?;
   let first = steps[..at]
      .iter()
      .rposition(|step| int3(ix, step.at, step.len))
      .map_or(0, |pad| pad + 1);
   let ret = at + steps[at..].iter().position(|step| step.op == Op::Ret)?;
   let body = &steps[first..=ret];
   (!body.iter().any(|step| matches!(step.op, Op::Call(_)))).then(|| {
      let last = &steps[ret];
      (steps[first].at, last.at + usize::from(last.len))
   })
}

fn int3(ix: &Index<'_>, at: usize, len: u8) -> bool {
   ix.image
      .read(at, usize::from(len))
      .is_some_and(|bytes| bytes.iter().all(|&byte| byte == 0xCC))
}

/// The lists the code in `start..end` loads with their length: each address
/// it takes right after setting a register to a small constant.
fn tier_lists(ix: &Index<'_>, start: usize, end: usize) -> Vec<Vec<u8>> {
   const MAX_LEN: u64 = 0x40;
   let Some(func) = ix.function(start) else {
      return Vec::new();
   };
   let steps = func
      .steps()
      .into_iter()
      .filter(|step| (start..end).contains(&step.at))
      .collect::<Vec<_>>();
   steps
      .windows(2)
      .filter_map(|pair| {
         let (Op::Imm { value, .. }, Op::Addr { target, .. }) = (pair[0].op, pair[1].op) else {
            return None;
         };
         if value == 0 || value > MAX_LEN {
            return None;
         }
         Some(ix.image.read(target, usize::try_from(value).ok()?)?.to_vec())
      })
      .collect()
}

/// The accessor that copies the account's premium perks out of Phoenix's
/// store, `fn(out: &mut Perks, store) -> &mut Perks`, and the perks byte that
/// unlocks Nitro color themes.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct ThemePerk {
   pub accessor: usize,
   pub field:    u8,
}

/// The premium perks accessor and the byte Appearance, Theme reads from it.
///
/// The section, which picks between "Unlock more themes with Nitro" and the
/// Nitro page, opens by calling the accessor and loading one byte of the
/// perks it filled. The perks hold the tier's upload limit and its booleans,
/// built from the tier, not from `canUsePremiumFeature`.
pub fn theme_perk(ix: &Index<'_>) -> Found<ThemePerk> {
   const HEAD: usize = 48;
   let mut found = ix
      .literal(b"Unlock more themes with")
      .into_iter()
      .filter_map(|section| {
         let head = section.head(HEAD);
         head.windows(2).find_map(|pair| {
            let (Op::Call(accessor), Op::Load { offset, size: 1, .. }) = (pair[0].op, pair[1].op)
            else {
               return None;
            };
            Some(ThemePerk {
               accessor,
               field: u8::try_from(offset).ok()?,
            })
         })
      })
      .map(|perk| (perk.accessor, perk.field))
      .collect::<Vec<_>>();
   found.sort_unstable();
   found.dedup();
   let (accessor, field) = crate::one("theme perk load", &found)?;
   Ok(ThemePerk { accessor, field })
}
