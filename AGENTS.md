# AGENTS.md — Repository Guide for AI Coding Agents

## Workspace Layout
This is a 2-crate Rust / Bevy 0.20.1 workspace:
- `crates/sim` (`sim` library + headless tests + `sim_runner` CLI): **Pure headless ECS simulation.** Must NEVER import rendering, GPU assets, windowing, UI, or `PlayerControl`.
- `crates/app` (`scifi-logistics` binary + library): **Client presentation & interaction** (camera, 2D mesh observers, gizmo overlays, HUD/UI, `PlayerControl`).
- `config.toml`: All tunable simulation, economy, combat, logistics, and AI parameters.
- `docs/`: Living specifications (`spec.md`, `architecture.md`, `roadmap.md`). Note: `design.txt` is the original prototype brainstorm and is superseded by `docs/spec.md`; `phase2.txt` is future roadmap backlog — do NOT implement `phase2.txt` features unless explicitly requested.

## Verification Contract
### Test-First Workflow for Reported Problems (Mandatory)
Whenever fixing a reported bug or behavioral issue:
1. **Write failing test(s) first** reproducing the reported problem before implementing any production fix.
2. **Run only those new test(s)** to verify that they actually fail against the current code.
3. **Implement the fix** cleanly in the codebase.
4. **Re-run those targeted test(s)** to confirm the solution fixes the issue.
5. Run the full verification contract below before finishing.

### Full Workspace Verification
Before finishing any code change, run:
```bash
./scripts/verify.sh
```
This runs:
1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test --workspace`

For quick iteration during simulation work:
```bash
cargo test -p sim
cargo run -p sim --bin sim_runner -- --seed 42 --seconds 180
```

## Core Architecture Rules
1. **Strict `sim` vs. `app` boundary:** `crates/sim` must compile with Bevy headless features only. Visual meshes/materials/visibility are attached reactively in `crates/app/src/visuals.rs` via Bevy Observers (`On<Add<T>>`).
2. **Deterministic simulation:**
   - All simulation systems run in `FixedUpdate` ordered via `SimSet` (see `docs/architecture.md`) and gated by `in_state(MatchState::Playing)`.
   - Never call global `rand::rng()` in `crates/sim`; always use `ResMut<SimRng>`.
   - Pause and speed scaling use Bevy `Time<Virtual>` (`SimSpeed` syncs to `Time<Virtual>`).
3. **Exhaustive matching:** Avoid `_ =>` catch-alls on `ResourceKind`, `BuildingKind`, and `DroneKind` so adding new variants produces compile-time checklists everywhere decisions are needed.
4. **File size discipline:** Keep modules focused and under ~600 LOC. Prefer small submodules under domain folders over growing monolithic files.
5. **No panic-prone commands:** Always use `commands.entity(e).try_despawn()`, `try_insert()`, and `try_remove()` in simulation systems where an entity may already be despawned in the same tick.

## Key Gameplay Invariants
- Combat drones spawn with `0` ammo and must load from an Ammo Depot, Supply Cache, Hub, or Supply Drone before `ready_to_deploy` becomes `true`.
- Light Combat drones replenish power via `BatteryPack`s, NOT electric recharging.
- Passive buildings (`Warehouse`, `SupplyCache`, `AmmoDepot`, `ParkingStation`, `PowerPlant`, `Trench`) do not require power and maintain `efficiency == 1.0`.
- Buildings and deployed Hubs cannot overlap Ore Deposits, Scrap Heaps, or other buildings; grid-adjacent flush placement is allowed.
- Victory triggers when an opponent's Hub reaches `DamageTier::Heavy` (disabled) or greater.

## Playbook: Adding a New Resource / Building / Drone
1. **Enum & Domain:** Add variant to `ResourceKind` / `BuildingKind` / `DroneKind` in `crates/sim/src/domain/` and update `ALL` / `COUNT` / index mappings.
2. **Config:** Add entry in `config.toml` and corresponding typed field in `crates/sim/src/config.rs`, plus invariant assertions in `config` tests.
3. **Simulation:** Wire production recipes (`crates/sim/src/buildings/`) and logistics offers/requests (`crates/sim/src/logistics/`).
4. **Visuals & UI:** Add mesh/material mapping in `crates/app/src/visuals.rs`, emblem in `crates/app/src/render.rs`, and toolbar/panel entry in `crates/app/src/ui/`.
5. **Tests:** Add focused headless tests in `crates/sim/tests/` and run `./scripts/verify.sh`.
