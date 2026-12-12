# Living Game Specification — `scifi-logistics`

> Authoritative summary of currently implemented mechanics (superseding the original brainstorm in `design.txt`).

## Core Loop
- 2D top-down RTS prototype: **Blue (player)** vs. **Red (AI)**.
- Both sides start with a **Hub** already deployed in `Building` mode on the build grid (`2×2` tile footprint, matching other structures), carrying starting `Metal` and `LightAmmo`, plus a guaranteed nearby multi-tile **Scrap Heap** patch inside initial vision, and mirrored random multi-tile **Ore Deposit** and extra **Scrap Heap** patches across the map (each tile has its own resource pool).
- The deployed Hub claims initial territory, provides emergency power/recharging/ammo, connects flush to adjacent structures and `TransportLine`s, and unlocks FIFO worker production (`Constructor`, `Harvester`, `Miner`, `Transport`).
- **Victory:** Opponent's Hub reaches `DamageTier::Heavy` (disabled) or is destroyed.

## Resources
- Raw: `Ore`, `Scrap`
- Intermediate / Component: `ScrapMetal`, `Metal`, `ArmorPlate`, `BatteryPack`
- Ammunition: `LightAmmo`, `HeavyAmmo`, `LightShell`, `HeavyShell`, `ExplodingShell` (active weapons currently use `LightAmmo`, `LightShell`, `ExplodingShell`).

## Buildings
- **Passive (no power required):** `Warehouse` (filterable), `SupplyCache` (small footprint, ammo + battery packs), `AmmoDepot` (hardened ammo storage/emitter), `ParkingStation` (filterable worker parking/power-down), `PowerPlant` (power producer with radius + load balancing across overlapping plants), `Trench` (direct/indirect cover for Light Combat drones; grid line-drawable).
- **Powered:** `Smelter` (`Ore`/`ScrapMetal` -> `Metal`), `RecyclingPlant` (`Scrap` -> probabilistic `ScrapMetal` + `BatteryPack`), `Factory` (unified 3-section producer: `Drones`, `Ammo`, `Metals`/`ArmorPlate`, with smaller same-section and larger cross-section retooling downtime), `RechargeStation` (multi-target electric recharge), `RepairStation` (repairs disabled/damaged drones using `Metal`), `TransportLine` (1×1 tile multi-waypoint directed `Start -> End` electrified rail track; conducts power along its length, moves valid/requested resources strictly downstream including Warehouse -> Warehouse transfers, holds at most one snapped, unpushable Transport Drone and keeps it charged).
- All buildings snap to the build grid with per-building `(grid_w, grid_h)` footprints; flush adjacent placement is allowed, overlapping resource nodes/buildings/deployed Hubs is blocked.

## Drones
- **Hub:** Vehicle -> Building mode, FIFO worker build queue.
- **Workers:** `Constructor` (builds FIFO queued sites + demolishes with partial metal refund), `Harvester` (fast scrap harvesting, slow fallback ore mining), `Miner` (fast ore mining; optional manual ore assignment), `Transport` (streams resources between buildings/hubs/sites; optional exclusive assignment to a `TransportLine`, snapping onto the rail and moving valid resources strictly from start to end), `Recharge` (docks at Power Plant, charges multiple targets in radius while preserving return power), `Repair` (field repair of Minor/Moderate damage using Metal + Power, also repairs buildings), `Supply` (carries filterable ammo plus dedicated Battery Pack storage to frontline combat units), `Hauler` (recovers disabled Small/Medium units to Repair Stations).
- **Combat:** `LightCombat` (fast, uses `LightAmmo`, recharges power via `BatteryPack`s, occupies trenches, exerts territory), `HeavyCombat` (requires `ArmorPlate` to build, uses `LightShell`, can target structures), `Artillery` (long-range `ExplodingShell` with friendly-fire blast, sector fire + manual continuous fire toggle).

## Frontline & Territory
- **Army Formation** (shape) is independent of **Movement Stance**:
  - Formations: `Circle` (360° ring), `Arc` (default; 180° enemy-facing front), `Line` (straight line perpendicular to the axis of movement).
  - Movement Stances: `Hold` (default; hold position), `Slow Advance` (cautious advance with local retreat under heavy pressure), `Rapid Advance` (aggressive push), `Retreat` (pull back toward Hub).
- Light Combat drones hold frontline slots, auto-occupy nearby trenches, and exert territory control. Heavy and Artillery drones form echelons behind the frontline.
- Army controls (Formation & Stance) and the full-name Building menu are accessed from the bottom taskbar as right-side popup panels.
