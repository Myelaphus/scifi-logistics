# Architecture Overview — `scifi-logistics`

## Workspace Crate Graph
- **`crates/sim` (`sim`)**: Headless Bevy ECS simulation library. Depends only on minimal Bevy (`bevy_state`, `bevy_log`, `multi_threaded`), `rand`, `serde`, `serde_json`, and `toml`. Exposes `SimPlugins` and the `sim_runner` CLI binary.
- **`crates/app` (`scifi-logistics`)**: Full Bevy 2D desktop client. Depends on `sim` + `bevy` (default plugins). Exposes `AppPlugins` (visual observers, camera, gizmo overlays, HUD/UI).

## Simulation Pipeline (`FixedUpdate`)
All gameplay simulation systems run inside `FixedUpdate` (20 Hz default) gated by `in_state(MatchState::Playing)` and ordered explicitly through `SimSet`:

1. `SimSet::Spatial` — Rebuild `SpatialIndex` and `NavGrid`.
2. `SimSet::Environment` — Update `FogOfWar` grids and `TerritoryState` frontlines / combat slot assignments.
3. `SimSet::PowerNetwork` — Solve overlapping power-plant load balancing and station/hub recharging.
4. `SimSet::Production` — Hub vehicle/queue production, Smelters, Recycling Plants, Unified Factories, Depot/Hub ammo & battery supply, Repair Stations, Construction completion.
5. `SimSet::Ai` — `EnemyAiPlugin` strategic build order, worker quotas, factory section assignment.
6. `SimSet::Logistics` — Supply/demand board construction, worker dispatch, and role execution (Constructor, Gatherer, Transport, Support, Hauler).
7. `SimSet::Combat` — Combat unit movement, target acquisition, firing, projectiles, and explosions.
8. `SimSet::Physics` — Collision resolution and carried-unit position sync.
9. `SimSet::Cleanup` — Drone power drain, destroyed building/drone despawn, and victory detection.

## Presentation Layer (`crates/app`)
- **Reactive Visuals (`visuals.rs`)**: `On<Add<Drone>>`, `On<Add<Building>>`, `On<Add<ConstructionSite>>`, `On<Add<OreDeposit>>`, and `On<Add<ScrapHeap>>` observers attach 2D meshes, materials, and `Visibility` automatically whenever `sim` spawns logical entities.
- **Fog Overlay (`visuals.rs`)**: Reads `FogOfWar.version` to refresh the GPU fog texture and updates `Visibility` / shrouded materials for Blue's viewport.
- **Event-Driven Match Restart**: Setting `MatchRestartRequest` reloads config/despawns match entities in `CoreSimPlugin` and triggers `MatchResetWorld`, letting each simulation and app plugin reset its own resources independently without cross-crate coupling.
