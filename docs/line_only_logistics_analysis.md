# Line-Only Transport Analysis: Softlocks & Edge Cases

Tracking document for playtesting `allow_offline_transport = false` in `config.toml` (`[logistics]`). Items are grouped by severity so we can resolve or explicitly accept them piecemeal.

---

## Hard Softlocks

### [ ] 1. Enemy AI (Red) economy stalls completely
- **Cause:** `crates/sim/src/enemy_ai/` never places `BuildingKind::TransportLine` or assigns `TransportAssignment`.
- **Effect:** With `allow_offline_transport = false`, Red can harvest Scrap/Ore and construct buildings (Constructors still fetch Metal from Hub/Smelter), but cannot haul Scrap Metal to Smelters, Metal/Battery Packs/Armor Plates to Factories, or Ammo to Depots.
- **Potential directions:**
  - Short-term playtest option: scope `allow_offline_transport` to player-only (or add an AI override) so Red remains a live opponent while testing Blue line-only play.
  - Long-term: teach Enemy AI to lay simple grid-routed Transport Lines and assign transporters.

### [ ] 2. Scrap-only early-game Metal softlock
- **Cause:** Harvesters deliver raw `Scrap` to a Recycling Plant off-line and Constructors can pull `Metal` from Hub/Warehouse/Smelter off-line, but *only* a Transport Drone can move `ScrapMetal` from a Recycling Plant to a Smelter.
- **Effect:** On maps/starts relying on Scrap rather than Ore, spending all starting Metal (`360`) before connecting `RecyclingPlant -> Smelter` (or losing the last Transport Drone with `< 25` Metal and no Metal line back to the Hub) prevents producing new Metal or a replacement Transport Drone.
- **Potential directions:**
  - Allow Constructors to haul emergency bootstrap resources, allow direct flush building-to-building handoff, or provide a minimum emergency fallback / clearer early-game affordance.

### [ ] 3. Leftover cargo wedging a Transport Drone
- **Cause:** If a Transport Drone is unassigned (or its line is demolished) while holding cargo—especially `45/45` full—it can no longer fly off-line to dump cargo at a Warehouse/Hub.
- **Effect:** Reassigning it to a line whose downstream stops do not accept that resource leaves its cargo permanently trapped (or completely deadlocks the drone if `free_space < 1.0`).
- **Potential directions:**
  - Allow unassigned transporters carrying cargo to make a single off-line unload trip to a Warehouse/Hub (deliver-only, no off-line pickups).
  - Or add a manual "Drop / Return Cargo" command or have Constructors unload stranded transporters.

---

## Problematic Edge Cases & Friction Points

### [ ] 4. Stranded rejected resources after Factory recipe switch or Warehouse whitelist change
- **Cause:** `evacuate_rejected_storage` previously relied on autonomous off-line transports to pull obsolete Factory inputs or newly excluded Warehouse items elsewhere.
- **Effect:** In line-only mode, rejected resources remain trapped unless an **outbound** Transport Line touches the building and leads downstream to an accepting receiver. (Buildings queued for demolition are still evacuated off-line by Constructors.)
- **Potential directions:**
  - Let Constructors evacuate rejected resources (matching demolition evacuation), or allow a dedicated "evacuation" exception, or require outbound purge lines as an intentional logistics puzzle.

### [ ] 5. Dual-output Recycling Plant backpressure
- **Cause:** `RecyclingPlant` stores both `ScrapMetal` and `BatteryPack` in one shared `80`-unit output buffer (`config.toml`), and `ProductionRecipe::can_run()` pauses production once fewer than 2 output slots remain.
- **Effect:** A single `RecyclingPlant -> Smelter` line inevitably jams at `79/80` Battery Packs and halts Scrap Metal production unless a second line (or a downstream Warehouse/Supply Cache on the same line) drains Battery Packs.
- **Potential directions:**
  - Keep as intentional byproduct-management gameplay (already partially aided by Transport Drone whitelists).
  - Or give `ScrapMetal` and `BatteryPack` separate per-output caps so one output backing up doesn't stall the other.

### [ ] 6. Planar routing & accidental mid-line coupling
- **Cause:** Transport Lines have no bridges/tunnels, and *any* building orthogonally touching any tile of a line automatically connects as a stop on that line (`crates/sim/src/logistics/lines.rs`).
- **Effect:** Routing 2+ inputs into multi-input Factories (`LightCombat`: Metal + BatteryPack; `HeavyCombat`: Metal + ArmorPlate) plus outbound lines to Ammo Depots/Warehouses can cause planar deadlocks or unintended pickups/dropoffs from adjacent buildings unless 1-tile spacing and whitelists are carefully managed.
- **Potential directions:**
  - Add a crossing/bridge/tunnel tile or explicit endpoint-only connection mode (only Start/End tiles dock unless marked as a stop).

### [ ] 7. Broken middle tile splits a Transport Line permanently
- **Cause:** `contiguous_tile_range` in `crates/sim/src/logistics/lines.rs` restricts a line transporter to its contiguous tile segment, while the 1-transporter-per-`line_id` rule prevents assigning a second transporter to the disconnected half.
- **Effect:** Losing one middle tile to enemy fire or demolition orphans the other segment until rebuilt or fully demolished.
- **Potential directions:**
  - Auto-split disconnected components into separate `line_id`s on tile destruction/demolition, or allow repairing/rebuilding broken tiles into the existing `line_id`.

### [ ] 8. Forward Repair Stations & Supply Caches require long powered lines
- **Cause:** Repair Stations need `Metal` and Supply Caches/Ammo Depots need `Ammo` / `BatteryPack`s.
- **Effect:** Placing them near the front without a long powered Transport Line leaves them empty. If a long forward line is unpowered, the snapped transporter detaches at 30% power to find a Recharge Station/Hub and can struggle to exit tight flush-built pockets.
- **Potential directions:**
  - Decide whether forward supply should rely on long powered lines, mobile Supply/Transport exceptions, or dedicated relay/courier mechanics.

### [ ] 9. Asymmetric off-line workers
- **Cause:** Only `DroneKind::Transport` is restricted to lines; Constructors (build/repair metal fetch + demolition/cancellation evacuation), Miners/Harvesters (raw dropoff to Smelters/Recyclers/Warehouses), Supply Drones, Repair Drones, Recharge Drones, and Haulers still move freely off-line.
- **Effect:** May feel right (rails for bulk inter-building logistics, free-roaming specialists for construction/mining/field support) or inconsistent depending on the intended design identity.
- **Potential directions:**
  - Clarify and document the intended boundary between rail-bound bulk logistics and free-roaming field drones.
