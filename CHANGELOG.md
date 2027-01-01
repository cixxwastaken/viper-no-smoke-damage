## v0.1.3

- Fixed: switching between Jason and Lucia could give the new character the previous one's health
  (and max health). The other character carrying fewer smokables looked like one being smoked. The
  mod now starts over whenever the player becomes another ped, including after a respawn.

## v0.1.2

- Protection now lasts exactly as long as the smoke drain instead of a fixed 20 s: it stays open
  while health keeps ticking down and closes 6 s after the last drop. Cigars, which drain for
  longer than 20 s, no longer cost health at the end. `window_ms` is replaced by `start_ms`,
  `idle_ms` and `max_window_ms`.

## v0.1.1

- Joints (and anything else used from the inventory) are now covered: the health and max health
  from just before the item was used are kept even though the game pauses the mod while the
  inventory is open, and the drop across that pause is no longer mistaken for real damage.

## v0.1.0

- First release: undoes health and max-health loss from smoking cigarettes, cigars, weed and vapes.
