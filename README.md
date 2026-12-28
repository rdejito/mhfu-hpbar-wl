# mhfu-hpbar-wl

Live Monster Hunter Freedom Unite (ULUS10391) HP overlay for PPSSPP on
Wayland. GTK4 + wlr layer-shell window; reads monster HP via PPSSPP's
WebSocket remote debugger (port 45593), polling once per second.

- Boss bar: the first large monster **by name** (Bulldrome, Congalala,
  Blangonga, Velocidrome, Giadrome, Khezu; Giadrome/Velocidrome are
  semi-bosses at any HP). Known small mobs are never bosses, however
  high their HP scales at high rank. For still-unmapped species
  (`Monster #id`), max HP >= 400 is used as a last-resort guess.
- Small-mob window below it: up to 6 non-boss monsters.
- Right-click either overlay window to open Settings (quit is in there);
  or launch with `--settings`. Settings (poll interval,
  small-window toggle) persist to `~/.config/mhfu-hpbar/config.txt`.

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
- Giadrome (320 HP) and Velocidrome (360 HP) in village quests are
  semi-bosses: treated as bosses by name regardless of HP.
