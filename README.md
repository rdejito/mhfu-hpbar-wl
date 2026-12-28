# mhfu-hpbar-wl

Live Monster Hunter Freedom Unite (ULUS10391) HP overlay for PPSSPP on
Wayland. GTK4 + wlr layer-shell window; reads monster HP via PPSSPP's
WebSocket remote debugger (port 45593), polling once per second.

- Boss bar: the large monster with the highest max HP (>= 400).
- Small-mob window below it: up to 6 monsters under 400 max HP.
- Right-click either window to close.

## Build & run

```
cargo build --release
./target/release/mhfu-hpbar-wl
```

PPSSPP must be running with the remote debugger enabled, in a quest.

## HP reference

Per-quest max HP values were cross-checked against thundermin's
"Large Monster HP List" (GameFAQs FAQ 79232, v1.1, 2021-04-27):
https://gamefaqs.gamespot.com/psp/943356-monster-hunter-freedom-unite/faqs/79232

Notes from that list:

- Max HP varies per quest for the same monster (e.g. Giadrome: 320 HP in
  the village quest, 560-1,040 HP in Guild quests), so live readings can
  only be validated against the specific quest, not the monster alone.
- Elder dragons (and HR6/HR9 Fatalis variants) carry damage over between
  quests but never drop below 20% of max HP.
- Large monsters below this overlay's 400-HP boss cutoff exist
  (Giadrome 320 HP, Velocidrome 360 HP in village quests); in those
  quests they appear in the small-mob window instead of the boss bar.
