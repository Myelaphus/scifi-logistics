# Proposal: Automatic Battle Group Staging, Reserve Storage, and Base-Area Map Generation

**Status:** Proposal (deferred / not currently prioritized)

## Problem Statement
When a match runs unattended with active combat production or spawners:
1. **Unassigned Battle Groups (`Hold: Unset`)** all fall back to the same `default_hub_defensive_line` right in front of the Hub, piling up to `max_groups` full Battle Groups (e.g. `6 × 28 = 168` drones) onto a single strip.
2. **Reserve Combat Units** (units produced after all Battle Groups reach per-class caps, or before a Commander creates a new Battle Group) stack in concentric rings directly over the Hub, starting lake, and nearby base buildings.
3. **Starting-Base Terrain Clearance** around the Hub currently allows large scattered lakes and rivers close enough to encroach on immediate neighbor sectors (`555.6 × 555.6` on the `18 × 9` grid), limiting clean dry staging room around the starting base.

---

## 1. Automatically Assigning Staging Sectors for Battle Groups

When a new Commander forms a Battle Group and no manual Hold order has been given yet:

### Alternative A — Ring-Arc Auto-Staging Around Hub *(Recommended)*
- Immediately assign the new BG the nearest **unoccupied, dry, non-hostile, ground-reachable** single sector around the friendly Hub using a deterministic priority ring:
  1. **Forward-facing arc first** (for Blue at `(1, 4)`: `(2, 4)`, `(2, 5)`, `(2, 3)`, `(1, 5)`, `(1, 3)`, `(2, 6)`, `(2, 2)`),
  2. **Rear staging sectors second** (`(0, 4)`, `(0, 5)`, `(0, 3)`),
  3. **Outward Chebyshev ring expansion** if inner sectors are occupied or obstructed.
- Mark the order with an `is_auto_staged: bool` flag (e.g. rendered with a subtler/dashed outline in the Army overlay) so the player can distinguish auto-staged BGs from manually ordered ones. Any manual Hold/Retreat order clears `is_auto_staged`.
- **Pros:** Zero clumping up to `8/8` full BGs; creates a natural defensive perimeter around the starting base; reuses the existing sector-Hold system and UI cleanly.
- **Cons:** Auto-staged BGs reserve their sector on the strategic grid until moved or cleared.

### Alternative B — Player-Painted Staging Zone (With Ring Fallback)
- Add a **Staging Sectors** brush in the Army menu defining a shared pool of staging sectors (e.g. behind the player's active frontline).
- Newly created BGs automatically claim the first free sector in the Staging Zone, falling back to Alternative A if no staging sectors are painted or all are occupied.
- **Pros:** Lets late-game players stage new BGs near forward factories and depots rather than back at the Hub.
- **Cons:** Introduces another sector-painting mode and extra UI complexity.

### Alternative C — Non-Exclusive Soft Rally Arc Behind Hub
- Leave `hold_sector_line` unset (`Hold: Unset`), but give each unassigned BG its own deterministic offset slot keyed by `bg.id` along a wide rear arc around the Hub instead of sharing one `default_hub_defensive_line`.
- **Pros:** Does not occupy sectors on the strategic grid.
- **Cons:** Units are not framed cleanly inside sector boxes and can still interfere with base expansion near the Hub.

---

## 2. Storing & Managing Reserve Combat Units

When all Battle Groups are at capacity (or no Commander is available to open a new BG):

### Alternative 1 — Buildable Reserve Hangar / Combat Staging Yard *(Recommended for Full Economy)*
- Add a passive buildable structure (e.g. `StagingYard` / `ReserveHangar`, or extending `ParkingStation` with a combat-reserve filter):
  - Reserve combat drones drive in, power down (**zero idle fuel/battery drain**), and enter **garrisoned internal storage** (e.g. `20–30` drone capacity per `3×2` or `4×2` building) or structured bay pads.
  - Whenever a BG loses a member or a new Commander creates a BG, the nearest Reserve Hangar automatically dispatches matching unit(s) to rally to that BG's Commander.
- **Pros:** Eliminates physical clutter, collision overhead, and idle power/fuel waste; aligns well with the game's physical logistics buildings (`ParkingStation`, `LaunchStation`).
- **Cons:** Requires constructing a building, so a zero-building fallback is still needed.

### Alternative 2 — Dedicated Reserve Sector(s) *(Recommended as Zero-Building Default / Fallback)*
- Instead of ringing the Hub, unassigned reserve combat drones automatically stage in a dedicated **rear Reserve Sector** (defaulting to the sector behind the Hub, e.g. `(0, mid_row)` for Blue and `(cols - 1, mid_row)` for Red, optionally re-assignable in the Army menu).
- Reserves arrange themselves into tidy, non-overlapping grid blocks sorted by class (`LightCombat`, `HeavyCombat`, `Artillery`, `Commander`) and **power down** while waiting in reserve (zero idle fuel/battery drain).
- When a BG opens a vacancy, the closest matching reserve wakes up and rallies to that BG's Commander.
- **Pros:** Works immediately with zero buildings in both Spawner Test and Full Economy; keeps the Hub and factory area clear; cleanly holds 60–100+ reserves.
- **Cons:** Reserve entities remain physically spawned on the map (rendering/collision cost if uncapped).

### Alternative 3 — Hard Reserve Cap / Auto-Pause on Full BGs
- Add configurable reserve limits (e.g. `max_reserve_lights`, `max_reserve_heavies`, `max_reserve_artillery`, or `max_total_reserves`) and/or auto-pause spawners & factories once all BGs + reserve buffer are full.
- **Pros:** Prevents unbounded unit buildup during long or unattended runs and protects frame rate.
- **Cons:** Does not define *where* allowed reserve units wait.

### Alternative 4 — Combined Approach *(Best Overall)*
1. **Default / Fallback (Alt 2):** Unassigned reserves park in a tidy, powered-down **rear Reserve Sector** behind the Hub.
2. **Spawner Guardrail (Alt 3):** Cap spawner overflow once all `max_groups` BGs are full plus a modest reserve buffer (e.g. `+10L / +3H / +2A`).
3. **Economy Upgrade (Alt 1):** Add an optional buildable **Reserve Hangar** for compact garrisoned reserve storage near forward production hubs.

---

## 3. Starting-Base Map Generation Tweaks

Current keep-clear distances in `crates/sim/src/map.rs`, `crates/sim/src/cliffs.rs`, and `config.toml` relative to the `555.6 × 555.6` (`18 × 9`) sector grid:

| Feature | Current Radius from Hub | Approx. Sectors | Proposed Radius | Rationale |
| --- | --- | --- | --- | --- |
| Guaranteed small starting lake | `200–310u` | ~0.5 | Keep `200–310u` | Needed early for Water Pumps |
| Guaranteed small starting forest | `200–310u` | ~0.5 | Keep `200–310u` | Needed early for Power Plant Wood |
| Scattered large lakes (`water_hub_keep_clear`) | `460.0u` | ~0.8 | **`1050–1150u`** | Prevents huge lakes from flooding inner staging sectors |
| Procedural rivers (`river_hub_keep_clear`) | `520.0u` | ~0.9 | **`1200–1300u`** | Keeps rivers from bisecting the starting staging ring or Reserve Sector |
| Scattered forests (`forest_hub_keep_clear`) | `360.0u` | ~0.65 | **`550–650u`** | Leaves room around Hub for base layout & early staging |
| Cliffs / plateaus (`cliff_min_hub_dist`) | `1100.0u` | ~2.0 | **`1350–1450u`** | Guarantees flat, passable terrain across the 3×3 sector ring around Hub |

### Additional Map-Gen Guarantee
- Explicitly keep each faction's **rear Reserve Sector** (`(0, mid_row)` and `(cols - 1, mid_row)`) clear of scattered lakes, rivers, cliffs, and extra resource patches (or guarantee ≥ 75% open dry buildable tiles) so reserve staging never spawns underwater or on a cliff face.

---

## Recommended Implementation Order (When Prioritized)
1. **Map-Gen Keep-Clear Tweaks** (`config.toml`, `crates/sim/src/map.rs`, `crates/sim/src/cliffs.rs`).
2. **BG Ring-Arc Auto-Staging (Alternative A)** (`crates/sim/src/battle_groups/mod.rs`, `crates/app/src/render.rs`).
3. **Rear Reserve Sector + Powered-Down Reserve Parking + Spawner Overflow Cap (Alternatives 2 & 3)** (`crates/sim/src/territory.rs`, `crates/sim/src/power.rs`, `crates/sim/src/enemy_ai/spawner.rs`).
4. **Optional Buildable Reserve Hangar (Alternative 1)** if garrisoned forward reserve storage is desired for Full Economy.
