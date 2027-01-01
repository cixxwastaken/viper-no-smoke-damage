//! No Smoke Damage (`viper_no_smoke_damage`): smoking a cigarette, cigar, joint/weed or a vape no
//! longer costs the player health (or max health).
//!
//! How it works: no VIper API reports *why* health went down, and the smokable item hashes are not
//! in VIper's tables, so the mod works from what it can see:
//! 1. It finds smokables in the player's inventory by the name the game shows for each item
//!    (cigarette, cigar, weed, joint, blunt, vape, ...; weapons such as smoke grenades are skipped).
//!    `[mod] extra_items` adds item hashes and `[mod] extra_keywords` adds name words.
//! 2. When one of them leaves the inventory (the player used it), a protection window opens. The
//!    health to keep is the highest health seen in the last `lookback_ms` (default 4 s) before the
//!    item went, so damage applied at the start of the animation is undone too.
//! 3. The window lasts only as long as the smoke drain: it waits up to `start_ms` (default 10 s)
//!    for the first drop, then stays open while drops keep coming and closes `idle_ms` (default
//!    6 s) after the last one, so a long cigar is covered to the end and nothing is protected once
//!    the drain stops. `max_window_ms` (default 90 s) caps it.
//! 4. During the window, health that drops below the kept level is put back, and max health is
//!    kept. A single drop larger than `max_smoke_drop` (default 40) counts as real damage (a
//!    gunshot, a fall) and is not undone; the kept level moves down by that much instead.
//! 5. Jason and Lucia each have their own inventory and health. When the player becomes another
//!    ped (a character switch, a respawn), everything remembered is dropped, and item counts are
//!    only learned, not acted on, for `SETTLE_MS`. Otherwise the other character carrying fewer
//!    smokables would look like one being used, and they would get the first one's health.
//!
//! Every window logs what it saw and restored to `mods/viper-no-smoke-damage.log`, so the
//! thresholds can be tuned to what the game really does.
//!
//! Actions (unbound by default; bind them in VIper's Key Bindings tab):
//! - `toggle`: turn the protection on or off (saved as `[mod] enabled`).
//! - `list_smokables`: show which inventory items the mod treats as smokables.

#![cfg_attr(not(test), no_std)]
#![cfg_attr(test, allow(dead_code))]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use viper::items::Item;
use viper::{Flow, Game, Mod, Result};

// Left out of `cargo test` on Windows, where its panic handler clashes with std's.
#[cfg(not(test))]
viper::register!(register);

const TICK_MS: u64 = 150;
/// How often the whole inventory is rescanned for new smokables (counts of known ones are read
/// every tick).
const RESCAN_MS: u64 = 2_000;
/// How long after the player becomes another ped a drop in an item count is ignored. Seen in a
/// log: a second drop 5 s after a switch.
const SETTLE_MS: u64 = 8_000;

const DEFAULT_START_MS: u64 = 10_000;
const DEFAULT_IDLE_MS: u64 = 6_000;
const DEFAULT_MAX_WINDOW_MS: u64 = 90_000;
const DEFAULT_LOOKBACK_MS: u64 = 4_000;
const DEFAULT_MAX_SMOKE_DROP: i32 = 40;

/// Words in an item's display name (lower case) that mark it as something smoked.
const KEYWORDS: &[&str] = &[
    "cigarette", "cig", "cigar", "cigarillo", "tobacco", "weed", "joint", "blunt", "spliff",
    "marijuana", "cannabis", "kush", "pre-roll", "preroll", "pre roll", "vape", "e-cig", "ecig",
];

struct Config {
    enabled: bool,
    start_ms: u64,
    idle_ms: u64,
    max_window_ms: u64,
    lookback_ms: u64,
    max_smoke_drop: i32,
    extra_items: Vec<u32>,
    extra_keywords: Vec<String>,
}

impl Config {
    fn load(g: &Game<'_>) -> Self {
        let s = g.settings();
        let extra_items = s
            .get("extra_items")
            .map(|v| v.split(',').filter_map(|t| parse_hash(t.trim())).collect())
            .unwrap_or_default();
        let extra_keywords = s
            .get("extra_keywords")
            .map(|v| {
                v.split(',')
                    .map(|t| t.trim().to_lowercase())
                    .filter(|t| !t.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        Self {
            enabled: s.get_bool("enabled").unwrap_or(true),
            start_ms: s.get_u64("start_ms").unwrap_or(DEFAULT_START_MS).clamp(1_000, 60_000),
            idle_ms: s.get_u64("idle_ms").unwrap_or(DEFAULT_IDLE_MS).clamp(500, 60_000),
            max_window_ms: s
                .get_u64("max_window_ms")
                .unwrap_or(DEFAULT_MAX_WINDOW_MS)
                .clamp(5_000, 600_000),
            lookback_ms: s.get_u64("lookback_ms").unwrap_or(DEFAULT_LOOKBACK_MS).min(30_000),
            max_smoke_drop: s
                .get_i64("max_smoke_drop")
                .map_or(DEFAULT_MAX_SMOKE_DROP, |v| v.clamp(1, 10_000) as i32),
            extra_items,
            extra_keywords,
        }
    }
}

fn parse_hash(t: &str) -> Option<u32> {
    let t = t.trim_matches('"');
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u32::from_str_radix(&hex.replace('_', ""), 16).ok()
    } else {
        t.parse().ok()
    }
}

/// A protection window opened by a smokable leaving the inventory. It stays open while the smoke
/// drain goes on.
struct Window {
    opened: u64,
    /// Before this the window waits for the drain to start.
    grace_until: u64,
    /// Last time a drop was put back (0: none yet).
    last_drain: u64,
    /// Hard limit.
    cap_until: u64,
    /// Health to keep.
    keep: i32,
    /// Max health to keep.
    keep_max: i32,
    restored: i32,
    restores: u32,
    real_damage: i32,
    item: u32,
}

/// Which ped the player is: address, pool slot and model hash.
type PedId = (usize, u32, u64);

struct State {
    cfg: Config,
    /// The ped everything below was read from.
    ped: Option<PedId>,
    /// Until then, item counts are only learned.
    settle_until: u64,
    /// Item hash -> whether it is a smokable (cache of name checks).
    classified: BTreeMap<u32, bool>,
    /// Smokables the player carries (or carried) -> last count seen.
    counts: BTreeMap<u32, u32>,
    names: BTreeMap<u32, String>,
    last_rescan: u64,
    /// Recent (time, health, max health) samples.
    history: VecDeque<(u64, i32, i32)>,
    last_health: Option<i32>,
    window: Option<Window>,
}

impl Window {
    fn done(&self, now: u64, idle_ms: u64) -> bool {
        now >= self.cap_until
            || (now >= self.grace_until && (self.last_drain == 0 || now >= self.last_drain + idle_ms))
    }
}

impl State {
    fn new(cfg: Config) -> Self {
        Self {
            cfg,
            ped: None,
            settle_until: 0,
            classified: BTreeMap::new(),
            counts: BTreeMap::new(),
            names: BTreeMap::new(),
            last_rescan: 0,
            history: VecDeque::new(),
            last_health: None,
            window: None,
        }
    }

    fn is_smokable(&mut self, g: &Game<'_>, item: Item) -> bool {
        let h = item.hash();
        if let Some(&v) = self.classified.get(&h) {
            return v;
        }
        let mut yes = self.cfg.extra_items.contains(&h);
        if !yes {
            if let Some(info) = g.item_info(item) {
                if !info.is_weapon {
                    if let Some(name) = info.name.as_deref() {
                        let lower = name.to_lowercase();
                        yes = KEYWORDS.iter().any(|k| contains_word(&lower, k))
                            || self.cfg.extra_keywords.iter().any(|k| lower.contains(k.as_str()));
                        if yes {
                            self.names.insert(h, name.to_string());
                        }
                    }
                }
            }
        }
        if yes {
            self.names.entry(h).or_insert_with(|| format!("item {h:08X}"));
            viper::log!("no-smoke-damage: smokable {:08X} = {}", h, self.names[&h]);
        }
        self.classified.insert(h, yes);
        yes
    }

    /// Forgets everything about the current ped. The next tick starts over, settling first.
    fn reset(&mut self) {
        self.ped = None;
        self.last_rescan = 0;
        for n in self.counts.values_mut() {
            *n = u32::MAX;
        }
        self.history.clear();
        self.last_health = None;
        self.window = None;
    }
}

/// `word` appears in `text` at a word start (so "cig" matches "cigs" and "e-cig" but not "magic").
fn contains_word(text: &str, word: &str) -> bool {
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(i) = text[from..].find(word) {
        let at = from + i;
        if at == 0 || !bytes[at - 1].is_ascii_alphanumeric() {
            return true;
        }
        from = at + 1;
    }
    false
}

fn tick(g: &Game<'_>, st: &mut State) -> Result<()> {
    if !st.cfg.enabled {
        st.reset();
        return Ok(());
    }
    let me = match g.player() {
        Ok(p) => p,
        Err(_) => {
            st.reset();
            return Ok(());
        }
    };
    if !me.is_alive() || me.death_state().map_or(true, |d| d.is_dead()) {
        st.reset();
        return Ok(());
    }
    let now = g.now_ms();
    let id: PedId = (me.entity().address(), me.entity().slot(), me.model()?.hash());
    if st.ped != Some(id) {
        if st.ped.is_some() {
            viper::log!(
                "no-smoke-damage: the player is another ped now{}; starting over",
                if st.window.is_some() { " (protection dropped)" } else { "" }
            );
        }
        st.reset();
        st.ped = Some(id);
        st.settle_until = now + SETTLE_MS;
    }
    let health = me.health()?;
    let max = me.max_health()?;

    // 1. Did a smokable leave the inventory?
    let mut used: Option<u32> = None;
    if now.saturating_sub(st.last_rescan) >= RESCAN_MS || st.last_rescan == 0 {
        st.last_rescan = now;
        if let Ok(items) = me.items() {
            for (item, _) in items {
                if st.is_smokable(g, item) {
                    st.counts.entry(item.hash()).or_insert(u32::MAX);
                }
            }
        }
    }
    let hashes: Vec<u32> = st.counts.keys().copied().collect();
    for h in hashes {
        let Ok(n) = me.item_count(Item::from_hash(h)) else { continue };
        let before = st.counts.insert(h, n).unwrap_or(u32::MAX);
        if before != u32::MAX && n < before && now >= st.settle_until {
            used = Some(h);
        }
    }

    // 2. Open (or extend) a protection window.
    if let Some(item) = used {
        // The last sample before the item went counts however old it is: using an item from the
        // inventory pauses the mod's timer for a few seconds, longer than the look-back.
        let since = now.saturating_sub(st.cfg.lookback_ms);
        let last = st.history.back().copied();
        let (keep, keep_max) = st
            .history
            .iter()
            .filter(|s| s.0 >= since)
            .chain(last.iter())
            .fold((health, max), |(h, m), s| (h.max(s.1), m.max(s.2)));
        let keep = keep.min(keep_max);
        let name = st.names.get(&item).cloned().unwrap_or_default();
        match st.window.as_mut() {
            Some(w) => {
                w.grace_until = now + st.cfg.start_ms;
                w.cap_until = now + st.cfg.max_window_ms;
                w.keep = w.keep.max(keep);
                w.keep_max = w.keep_max.max(keep_max);
            }
            None => {
                st.window = Some(Window {
                    opened: now,
                    grace_until: now + st.cfg.start_ms,
                    last_drain: 0,
                    cap_until: now + st.cfg.max_window_ms,
                    keep,
                    keep_max,
                    restored: 0,
                    restores: 0,
                    real_damage: 0,
                    item,
                })
            }
        }
        viper::log!(
            "no-smoke-damage: used {item:08X} ({name}); health {health}/{max}, keeping {keep}/{keep_max} while it drains"
        );
    }

    // 3. Inside a window, put back what smoking took.
    let mut health_now = health;
    let mut max_now = max;
    if let Some(w) = st.window.as_mut() {
        if w.done(now, st.cfg.idle_ms) {
            viper::log!(
                "no-smoke-damage: window for {:08X} closed after {} ms{}; restored {} health in {} step(s), let {} real damage through; now {health}/{max}",
                w.item,
                now - w.opened,
                if now >= w.cap_until { " (max_window_ms reached)" } else { "" },
                w.restored,
                w.restores,
                w.real_damage
            );
            st.window = None;
        } else {
            // The drop across the tick that saw the item go is the smoking itself (the timer was
            // paused while the item was used), never real damage.
            let step = if used.is_some() { 0 } else { st.last_health.map_or(0, |prev| prev - health) };
            if step > st.cfg.max_smoke_drop {
                // A big hit: real damage, keep it.
                w.real_damage += step;
                w.keep = (w.keep - step).max(1);
                viper::log!("no-smoke-damage: {step} damage at once, treated as real damage");
            }
            if max < w.keep_max {
                w.last_drain = now;
                let got = me.set_max_health(w.keep_max)?;
                viper::log!("no-smoke-damage: max health {max} -> {got}");
                max_now = got;
            }
            if health > w.keep {
                // Healed meanwhile (or the restore landed): keep the higher value.
                w.keep = health;
            } else if health < w.keep {
                me.set_health(w.keep)?;
                w.restored += w.keep - health;
                w.restores += 1;
                w.last_drain = now;
                health_now = w.keep;
            }
        }
    }

    st.last_health = Some(health_now);
    st.history.push_back((now, health_now, max_now));
    let horizon = now.saturating_sub(st.cfg.lookback_ms.max(TICK_MS * 2));
    while st.history.front().is_some_and(|s| s.0 < horizon) {
        st.history.pop_front();
    }
    Ok(())
}

fn register(m: &mut Mod) {
    let state: Rc<RefCell<Option<State>>> = Rc::new(RefCell::new(None));

    let s = state.clone();
    m.on_start(move |g| {
        let cfg = Config::load(g);
        viper::log!(
            "no-smoke-damage: start (enabled={}, start_ms={}, idle_ms={}, max_window_ms={}, lookback_ms={}, max_smoke_drop={}, extra_items={}, extra_keywords={})",
            cfg.enabled,
            cfg.start_ms,
            cfg.idle_ms,
            cfg.max_window_ms,
            cfg.lookback_ms,
            cfg.max_smoke_drop,
            cfg.extra_items.len(),
            cfg.extra_keywords.len()
        );
        *s.borrow_mut() = Some(State::new(cfg));
        let s = s.clone();
        g.every(TICK_MS, move |g| {
            if let Some(st) = s.borrow_mut().as_mut() {
                if let Err(e) = tick(g, st) {
                    // Never stop the loop over one failed read (loading screens, cutscenes).
                    viper::log!("no-smoke-damage: tick skipped: {e:?}");
                    st.reset();
                }
            }
            Ok(Flow::Continue)
        });
        Ok(())
    });

    let s = state.clone();
    m.unbound_action("toggle", move |g| {
        let mut b = s.borrow_mut();
        let Some(st) = b.as_mut() else { return Ok(()) };
        st.cfg.enabled = !st.cfg.enabled;
        st.reset();
        g.settings().set("enabled", st.cfg.enabled)?;
        g.settings().save()?;
        g.notify(if st.cfg.enabled { "No Smoke Damage on." } else { "No Smoke Damage off." })
    });

    let s = state.clone();
    m.unbound_action("list_smokables", move |g| {
        let mut b = s.borrow_mut();
        let Some(st) = b.as_mut() else { return Ok(()) };
        let me = g.player()?;
        let mut found: Vec<String> = Vec::new();
        for (item, n) in me.items()? {
            if st.is_smokable(g, item) {
                let name = st.names.get(&item.hash()).cloned().unwrap_or_default();
                viper::log!("no-smoke-damage: carrying {:08X} {} x{}", item.hash(), name, n);
                found.push(format!("{name} x{n}"));
            }
        }
        if found.is_empty() {
            g.notify("No Smoke Damage: no smokables in your inventory.")
        } else {
            g.notify(&format!("No Smoke Damage watches: {}", found.join(", ")))
        }
    });

    m.on_unload(|_| Ok(()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn smokable(name: &str) -> bool {
        let lower = name.to_lowercase();
        KEYWORDS.iter().any(|k| contains_word(&lower, k))
    }

    #[test]
    fn matches_smokables() {
        for n in ["Cigarettes", "Pack of Cigs", "Cuban Cigar", "Weed", "Joint", "Blunt", "Vape Pen", "Pre-Roll", "E-Cig"] {
            assert!(smokable(n), "{n}");
        }
    }

    #[test]
    fn skips_other_items() {
        for n in ["Coffee", "Body Armor", "Magic Mushroom", "Energy Drink", "Burger", "Tweed Jacket"] {
            assert!(!smokable(n), "{n}");
        }
    }

    #[test]
    fn parses_hashes() {
        assert_eq!(parse_hash("0x9C0E_774C"), Some(0x9C0E_774C));
        assert_eq!(parse_hash("123"), Some(123));
        assert_eq!(parse_hash("nope"), None);
    }
}
