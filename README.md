# No Smoke Damage (`viper_no_smoke_damage.dll`)

Smoking (cigarettes, cigars, weed, joints, blunts, vapes) no longer lowers the player's health or
max health.

VIper has no API that says why health dropped, and the smokable item hashes aren't in its tables
yet, so the mod works from what it can see:

1. It finds smokables in the inventory by their in-game name (weapons are skipped).
2. When one leaves the inventory, it opens a protection window. It keeps the highest health from
   the 4 s before that moment.
3. The window follows the drain: it waits up to 10 s for the first drop, stays open while drops
   keep coming, and closes 6 s after the last one (90 s at most). A long cigar is covered to the
   end, and nothing is protected once smoking stops hurting.
4. In the window it puts back any drop below that level and keeps max health. A single drop
   bigger than `max_smoke_drop` counts as real damage and isn't undone.

Each window logs what it saw to `mods/viper-no-smoke-damage.log`. Use that to tune the settings
(see `viper_no_smoke_damage.example.toml`). Bind `list_smokables` to check which items were
detected. On a non-English game, add the item words to `extra_keywords`.

Build: `cargo build --release`, then `python3 <viper checkout>/scripts/pe-check.py --strict target/x86_64-pc-windows-msvc/release/viper_no_smoke_damage.dll`.
