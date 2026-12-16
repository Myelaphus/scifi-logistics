use bevy::prelude::*;
use rand::RngExt;
use std::collections::{HashMap, HashSet, VecDeque};

use crate::config::GameConfig;
use crate::core::{MatchResetWorld, SimSet};
use crate::map::{MatchEntity, build_grid_to_world, world_to_build_grid};
use crate::nav::{NavGrid, NavGridSet};
use crate::perf::{PerfCollector, PerfScope};
use crate::types::{
    BodyHalfExtents, BodyRadius, Building, BuildingKind, DamageTier, DemolitionOrder, Faction,
    FluidKind, FluidStorage, Health, Inventory, PipeNetworkState, PipeTile, PowerPlantState,
    ProductionPaused, PumpjackState, ResourceKind, WATER_DRY_EPS, WaterBodies, WaterPumpState,
    WaterTile, compute_water_basin_profile_with_crossings,
};

pub struct WaterPlugin;

impl Plugin for WaterPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<WaterBodies>()
            .init_resource::<PipeNetworkState>()
            .add_observer(on_match_reset_water)
            .add_systems(
                FixedUpdate,
                sync_water_bodies.in_set(SimSet::Spatial).before(NavGridSet),
            );
    }
}

fn on_match_reset_water(_trigger: On<MatchResetWorld>, mut pipe_net: ResMut<PipeNetworkState>) {
    pipe_net.pressurized_cells.clear();
}

/// Valid 1x2 shoreline placement `(land_cell, water_cell, body_id)` for a `WaterPump`.
pub type WaterPumpPlacement = ((i32, i32), (i32, i32), u32);

/// Resolves a valid 1x2 shoreline placement `(land_cell, water_cell, body_id)` for a `WaterPump`
/// near `cursor_world`.
///
/// The pump must straddle a lake edge: exactly one tile on unobstructed dry land and one
/// orthogonally adjacent tile on active water (`water_cells`). Automatically picks the cardinal
/// neighbor closest to `cursor_world` for effortless N/S/E/W shoreline orientation.
pub fn resolve_water_pump_placement(
    cursor_world: Vec2,
    water_cells: &HashMap<(i32, i32), u32>,
    is_land_blocked: impl Fn((i32, i32)) -> bool,
    is_water_blocked: impl Fn((i32, i32)) -> bool,
    cfg: &GameConfig,
) -> Option<WaterPumpPlacement> {
    const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    let base = world_to_build_grid(cursor_world, cfg);

    let mut neighbors: Vec<((i32, i32), f32)> = DIRS
        .iter()
        .map(|&(dx, dy)| {
            let nb = (base.0 + dx, base.1 + dy);
            let d = build_grid_to_world(nb.0, nb.1, cfg).distance_squared(cursor_world);
            (nb, d)
        })
        .collect();
    neighbors.sort_by(|a, b| a.1.total_cmp(&b.1));

    if let Some(&body_id) = water_cells.get(&base) {
        if is_water_blocked(base) {
            return None;
        }
        for (nb, _) in neighbors {
            if !water_cells.contains_key(&nb) && !is_land_blocked(nb) {
                return Some((nb, base, body_id));
            }
        }
    } else {
        if is_land_blocked(base) {
            return None;
        }
        for (nb, _) in neighbors {
            if let Some(&body_id) = water_cells.get(&nb)
                && !is_water_blocked(nb)
            {
                return Some((base, nb, body_id));
            }
        }
    }
    None
}

/// Enumerates all build-grid cells covered by an axis-aligned building footprint centered at `pos`
/// with half-extents `half`.
pub fn footprint_grid_cells(pos: Vec2, half: Vec2, cfg: &GameConfig) -> Vec<(i32, i32)> {
    let g = cfg.map.build_grid_size.max(8.0);
    let min_gx = ((pos.x - half.x + 1.0) / g).floor() as i32;
    let max_gx = ((pos.x + half.x - 1.0) / g).floor() as i32;
    let min_gy = ((pos.y - half.y + 1.0) / g).floor() as i32;
    let max_gy = ((pos.y + half.y - 1.0) / g).floor() as i32;
    let mut out = Vec::new();
    for gx in min_gx..=max_gx {
        for gy in min_gy..=max_gy {
            out.push((gx, gy));
        }
    }
    out
}

type FluidBuildingQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static Health,
        &'static mut Inventory,
        Option<&'static BodyHalfExtents>,
        Option<&'static DemolitionOrder>,
        Option<&'static ProductionPaused>,
        Option<&'static PipeTile>,
        Option<&'static mut WaterPumpState>,
        Option<&'static mut PowerPlantState>,
        Option<&'static PumpjackState>,
        Option<&'static FluidStorage>,
    ),
>;

/// Solves 4-connected Pipe fluid networks, supplies Water from active shoreline `WaterPump`s
/// to connected `PowerPlant`s, consumes Wood fuel + Water while generating, and drains the
/// connected `WaterBody` so lakes recede toward their center over time.
pub fn update_water_pipes_and_power_plants(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    mut water_bodies: ResMut<WaterBodies>,
    mut pipe_net: ResMut<PipeNetworkState>,
    water_tiles_q: Query<&WaterTile>,
    mut bldgs_q: FluidBuildingQuery,
) {
    const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    let dt = time.delta_secs();

    // 1. Index currently active submerged water cells `(gx, gy) -> body_id`
    let mut active_water_cells: HashMap<(i32, i32), u32> = HashMap::new();
    for wt in water_tiles_q.iter() {
        if wt.remaining > WATER_DRY_EPS {
            active_water_cells.insert(wt.cell, wt.body_id);
        }
    }

    // 2. Collect completed, non-demolishing Pipes and build 4-connected pipe network IDs per faction
    let mut pipe_cells: HashMap<(Faction, (i32, i32)), usize> = HashMap::new();
    let mut all_pipes: Vec<(Faction, (i32, i32))> = Vec::new();
    let mut non_water_cells: Vec<(Faction, Vec<(i32, i32)>)> = Vec::new();
    for (_, faction, bldg, tf, health, _, half_opt, demo, _, pipe_tile, _, _, pj_opt, fluid_opt) in
        bldgs_q.iter()
    {
        if health.is_destroyed() || demo.is_some() {
            continue;
        }
        if bldg.kind == BuildingKind::Pipe {
            let cell = pipe_tile
                .map(|p| p.cell)
                .unwrap_or_else(|| world_to_build_grid(tf.translation.truncate(), &cfg));
            all_pipes.push((*faction, cell));
        } else if bldg.kind == BuildingKind::Pumpjack {
            let cell = pj_opt
                .map(|p| p.cell)
                .unwrap_or_else(|| world_to_build_grid(tf.translation.truncate(), &cfg));
            non_water_cells.push((*faction, vec![cell]));
        } else if bldg.kind == BuildingKind::StorageTank
            && let Some(fs) = fluid_opt
            && fs.bound_fluid().is_some_and(|f| f != FluidKind::Water)
        {
            let half = half_opt
                .map(|h| h.0)
                .unwrap_or_else(|| bldg.kind.half_extents(&cfg));
            non_water_cells.push((
                *faction,
                footprint_grid_cells(tf.translation.truncate(), half, &cfg),
            ));
        }
    }
    let pipe_set: HashSet<(Faction, (i32, i32))> = all_pipes.iter().copied().collect();
    let mut next_net_id = 1usize;
    for &(faction, start_cell) in &all_pipes {
        if pipe_cells.contains_key(&(faction, start_cell)) {
            continue;
        }
        let nid = next_net_id;
        next_net_id += 1;
        let mut q = VecDeque::new();
        q.push_back(start_cell);
        pipe_cells.insert((faction, start_cell), nid);
        while let Some(c) = q.pop_front() {
            for (dx, dy) in DIRS {
                let nb = (c.0 + dx, c.1 + dy);
                if pipe_set.contains(&(faction, nb)) && !pipe_cells.contains_key(&(faction, nb)) {
                    pipe_cells.insert((faction, nb), nid);
                    q.push_back(nb);
                }
            }
        }
    }
    // Any pipe network touching a non-water fluid source/storage (e.g. Pumpjack or CrudeOil tank)
    // cannot carry Water (single fluid type per pipe network).
    let mut non_water_nets: HashSet<(Faction, usize)> = HashSet::new();
    for (faction, cells) in &non_water_cells {
        for &(cx, cy) in cells {
            for (dx, dy) in DIRS {
                if let Some(&nid) = pipe_cells.get(&(*faction, (cx + dx, cy + dy))) {
                    non_water_nets.insert((*faction, nid));
                }
            }
        }
    }

    // 3. Evaluate all completed WaterPumps: verify water under water_cell & map to pipe networks
    struct ActivePump {
        entity: Entity,
        faction: Faction,
        body_id: u32,
        cells: [(i32, i32); 2],
        networks: Vec<usize>,
        remaining_cap: f32,
        pumped_this_tick: f32,
    }
    let mut active_pumps: Vec<ActivePump> = Vec::new();
    let mut net_to_pumps: HashMap<(Faction, usize), Vec<usize>> = HashMap::new();
    let mut pressurized_nets: HashSet<(Faction, usize)> = HashSet::new();

    for (entity, faction, bldg, _, health, _, _, demo, _, _, pump_opt, _, _, _) in
        bldgs_q.iter_mut()
    {
        if bldg.kind != BuildingKind::WaterPump {
            continue;
        }
        let Some(mut pump) = pump_opt else {
            continue;
        };
        pump.last_pumped_rate = 0.0;
        if health.is_destroyed() || demo.is_some() {
            pump.has_water = false;
            continue;
        }
        let tile_wet = active_water_cells.get(&pump.water_cell).copied();
        if let Some(bid) = tile_wet {
            pump.body_id = bid;
        }
        let body_rem = water_bodies
            .get(pump.body_id)
            .map(|b| b.remaining)
            .unwrap_or(0.0);
        pump.has_water = tile_wet.is_some() && body_rem > WATER_DRY_EPS;
        if !pump.has_water {
            continue;
        }

        let dmg_mult = if health.tier(&cfg.health) == DamageTier::Heavy {
            cfg.health.building_heavy_damage_prod_mult
        } else {
            1.0
        };
        let pump_rate = cfg.buildings.water_pump.pump_rate * dmg_mult;
        let cap = if dt > 0.0 {
            (pump_rate * dt).min(body_rem)
        } else {
            pump_rate.min(body_rem)
        };

        let mut nets = Vec::new();
        for c in [pump.land_cell, pump.water_cell] {
            for (dx, dy) in DIRS {
                let nb = (c.0 + dx, c.1 + dy);
                if let Some(&nid) = pipe_cells.get(&(*faction, nb))
                    && !non_water_nets.contains(&(*faction, nid))
                    && !nets.contains(&nid)
                {
                    nets.push(nid);
                }
            }
        }
        let pidx = active_pumps.len();
        for &nid in &nets {
            net_to_pumps.entry((*faction, nid)).or_default().push(pidx);
            pressurized_nets.insert((*faction, nid));
        }
        active_pumps.push(ActivePump {
            entity,
            faction: *faction,
            body_id: pump.body_id,
            cells: [pump.land_cell, pump.water_cell],
            networks: nets,
            remaining_cap: cap,
            pumped_this_tick: 0.0,
        });
    }

    // Record pressurized pipe cells for crisp flowing-water rendering
    pipe_net.pressurized_cells.clear();
    pipe_net.cell_fluids.clear();
    pipe_net.conflicted_cells.clear();
    for (&(faction, cell), &nid) in &pipe_cells {
        if pressurized_nets.contains(&(faction, nid)) {
            pipe_net.pressurized_cells.insert(cell);
            pipe_net.cell_fluids.insert(cell, FluidKind::Water);
        }
    }

    // 4. Evaluate all completed PowerPlants: check pipe water supply + Wood fuel, consume & generate
    let pp_stats = &cfg.buildings.power_plant;
    for (_, faction, bldg, tf, health, mut inv, half_opt, demo, paused, _, _, plant_opt, _, _) in
        bldgs_q.iter_mut()
    {
        if bldg.kind != BuildingKind::PowerPlant {
            continue;
        }
        let Some(mut plant) = plant_opt else {
            continue;
        };
        plant.water_connected = false;
        plant.generating = false;
        plant.current_output = 0.0;
        plant.water_flow = 0.0;
        plant.fuel_flow = 0.0;
        plant.brine_flow = 0.0;
        plant.brine_cap = pp_stats.fluid_capacity.max(10.0);

        if health.is_destroyed() || demo.is_some() {
            continue;
        }

        let pos = tf.translation.truncate();
        let half = half_opt
            .map(|h| h.0)
            .unwrap_or_else(|| bldg.kind.half_extents(&cfg));
        let plant_cells = footprint_grid_cells(pos, half, &cfg);

        // Find all reachable active WaterPumps via adjacent Pipe networks or direct adjacency
        let mut reachable_pumps: Vec<usize> = Vec::new();
        for &pc in &plant_cells {
            for (dx, dy) in DIRS {
                let nb = (pc.0 + dx, pc.1 + dy);
                if let Some(&nid) = pipe_cells.get(&(*faction, nb))
                    && let Some(pumps) = net_to_pumps.get(&(*faction, nid))
                {
                    for &pidx in pumps {
                        if !reachable_pumps.contains(&pidx) {
                            reachable_pumps.push(pidx);
                        }
                    }
                }
                for (pidx, p) in active_pumps.iter().enumerate() {
                    if p.faction == *faction
                        && p.cells.contains(&nb)
                        && !reachable_pumps.contains(&pidx)
                    {
                        reachable_pumps.push(pidx);
                    }
                }
            }
        }

        plant.water_connected = !reachable_pumps.is_empty();
        if !plant.water_connected || paused.is_some_and(|p| p.0) {
            continue;
        }

        let dmg_mult = if health.tier(&cfg.health) == DamageTier::Heavy {
            cfg.health.building_heavy_damage_prod_mult
        } else {
            1.0
        };
        let wood_avail = inv.amount(ResourceKind::Wood);
        if wood_avail <= 0.0001 {
            continue;
        }

        if dt <= 0.0 {
            let total_cap: f32 = reachable_pumps
                .iter()
                .map(|&i| active_pumps[i].remaining_cap)
                .sum();
            if total_cap > 0.0001 {
                plant.generating = true;
                plant.current_output = pp_stats.power_output * dmg_mult;
                plant.water_flow = pp_stats.water_consumption_rate;
                plant.fuel_flow = pp_stats.fuel_consumption_rate;
                plant.brine_flow = pp_stats.brine_output_rate.max(0.0);
            }
            continue;
        }

        let fuel_need = (pp_stats.fuel_consumption_rate * dt).max(0.0);
        let water_need = (pp_stats.water_consumption_rate * dt).max(0.0);
        let total_water_cap: f32 = reachable_pumps
            .iter()
            .map(|&i| {
                let body_rem = water_bodies
                    .get(active_pumps[i].body_id)
                    .map(|b| b.remaining)
                    .unwrap_or(0.0);
                active_pumps[i].remaining_cap.min(body_rem)
            })
            .sum();

        let fuel_ratio = if fuel_need > 0.0 {
            (wood_avail / fuel_need).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let water_ratio = if water_need > 0.0 {
            (total_water_cap / water_need).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let run_frac = fuel_ratio.min(water_ratio);
        if run_frac <= 0.001 {
            continue;
        }

        let fuel_taken = inv.take(ResourceKind::Wood, fuel_need * run_frac);
        let mut water_to_draw = water_need * run_frac;
        let mut water_drawn = 0.0_f32;
        for &pidx in &reachable_pumps {
            if water_to_draw <= 0.0001 {
                break;
            }
            let avail_cap = active_pumps[pidx].remaining_cap;
            if avail_cap <= 0.0001 {
                continue;
            }
            let want = water_to_draw.min(avail_cap);
            let got = water_bodies.drain(active_pumps[pidx].body_id, want);
            active_pumps[pidx].remaining_cap = (active_pumps[pidx].remaining_cap - got).max(0.0);
            active_pumps[pidx].pumped_this_tick += got;
            water_to_draw = (water_to_draw - got).max(0.0);
            water_drawn += got;
        }

        let actual_water_ratio = if water_need > 0.0 {
            (water_drawn / water_need).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let actual_fuel_ratio = if fuel_need > 0.0 {
            (fuel_taken / fuel_need).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let eff_frac = actual_water_ratio.min(actual_fuel_ratio);
        if eff_frac > 0.001 {
            plant.generating = true;
            plant.current_output = pp_stats.power_output * dmg_mult * eff_frac;
            plant.water_flow = water_drawn / dt;
            plant.fuel_flow = fuel_taken / dt;
            let brine_prod = pp_stats.brine_output_rate.max(0.0) * dt * eff_frac;
            if brine_prod > 0.0 {
                plant.brine_out = (plant.brine_out + brine_prod).min(plant.brine_cap);
                plant.brine_flow = brine_prod / dt;
            }
        }
    }

    // 5. Write back pumped rates onto WaterPumpState for UI inspection
    if dt > 0.0 {
        for p in active_pumps {
            let _ = &p.networks;
            if let Ok((_, _, _, _, _, _, _, _, _, _, Some(mut wp), _, _, _)) =
                bldgs_q.get_mut(p.entity)
            {
                wp.last_pumped_rate = p.pumped_this_tick / dt;
            }
        }
    }
}

/// Generates a deterministic, organic, 4-connected body of water anchored at `anchor_cell`.
///
/// Uses higher neighbor-cohesion weighting than resource patches and fills enclosed 1-tile
/// dry pinholes so lakes form natural continuous basins that recede cleanly toward their center.
pub fn generate_water_body_cells(
    anchor_cell: (i32, i32),
    target_tiles: usize,
    occupied_cells: &HashSet<(i32, i32)>,
    keep_clear: &[(Vec2, f32)],
    cfg: &GameConfig,
    rng: &mut impl rand::Rng,
) -> Vec<(i32, i32)> {
    let target = target_tiles.max(1);
    // Keep wide navigable land corridors around map edges so lakes never seal off the map
    let margin = 240.0_f32.min(cfg.map.width * 0.2).min(cfg.map.height * 0.2);
    let hw = (cfg.map.width * 0.5 - margin).max(cfg.map.build_grid_size);
    let hh = (cfg.map.height * 0.5 - margin).max(cfg.map.build_grid_size);

    let is_valid = |cell: (i32, i32), selected: &HashSet<(i32, i32)>| -> bool {
        if occupied_cells.contains(&cell) || selected.contains(&cell) {
            return false;
        }
        let wpos = build_grid_to_world(cell.0, cell.1, cfg);
        if wpos.x.abs() > hw || wpos.y.abs() > hh {
            return false;
        }
        keep_clear.iter().all(|&(cp, cr)| wpos.distance(cp) >= cr)
    };

    let mut cells: Vec<(i32, i32)> = Vec::with_capacity(target + 8);
    let mut selected: HashSet<(i32, i32)> = HashSet::with_capacity(target + 8);
    if !is_valid(anchor_cell, &selected) {
        return cells;
    }
    cells.push(anchor_cell);
    selected.insert(anchor_cell);

    const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    while cells.len() < target {
        let mut candidates: Vec<(i32, i32)> = Vec::new();
        let mut seen_frontier: HashSet<(i32, i32)> = HashSet::new();
        for &(cx, cy) in &cells {
            for (dx, dy) in DIRS {
                let nb = (cx + dx, cy + dy);
                if !seen_frontier.insert(nb) || !is_valid(nb, &selected) {
                    continue;
                }
                let adj_count = DIRS
                    .iter()
                    .filter(|&&(ox, oy)| selected.contains(&(nb.0 + ox, nb.1 + oy)))
                    .count();
                let weight = match adj_count {
                    4 => 16,
                    3 => 10,
                    2 => 5,
                    _ => 1,
                };
                for _ in 0..weight {
                    candidates.push(nb);
                }
            }
        }
        if candidates.is_empty() {
            break;
        }
        let pick = candidates[rng.random_range(0..candidates.len())];
        cells.push(pick);
        selected.insert(pick);
    }

    // Fill any 1-tile enclosed land pinholes (all 4 cardinal neighbors are water)
    let mut holes: Vec<(i32, i32)> = Vec::new();
    let mut checked: HashSet<(i32, i32)> = HashSet::new();
    for &(cx, cy) in &cells {
        for (dx, dy) in DIRS {
            let nb = (cx + dx, cy + dy);
            if !checked.insert(nb) || !is_valid(nb, &selected) {
                continue;
            }
            let surrounded = DIRS
                .iter()
                .all(|&(ox, oy)| selected.contains(&(nb.0 + ox, nb.1 + oy)));
            if surrounded {
                holes.push(nb);
            }
        }
    }
    for hole in holes {
        if selected.insert(hole) {
            cells.push(hole);
        }
    }

    cells
}

/// Spawns a complete body of water from grid `cells`, registers its aggregate `WaterBody` in
/// `water_bodies`, and spawns each submerged `WaterTile` entity on the build grid.
/// Returns the allocated `body_id` (`0` if `cells` is empty).
pub fn spawn_water_body(
    commands: &mut Commands,
    cfg: &GameConfig,
    water_bodies: &mut WaterBodies,
    cells: &[(i32, i32)],
    water_per_tile: f32,
) -> u32 {
    let no_crossings = HashSet::new();
    spawn_water_body_with_crossings(
        commands,
        cfg,
        water_bodies,
        cells,
        &no_crossings,
        water_per_tile,
    )
}

/// Spawns a body of water (lake, river, or seamlessly merged lake+river system) where any cell in
/// `shallow_crossings` is marked `WaterTile::is_shallow_crossing = true` (visually shallow ford
/// water, blocks building placement, and remains passable to ground units in `NavGrid`).
pub fn spawn_water_body_with_crossings(
    commands: &mut Commands,
    cfg: &GameConfig,
    water_bodies: &mut WaterBodies,
    cells: &[(i32, i32)],
    shallow_crossings: &HashSet<(i32, i32)>,
    water_per_tile: f32,
) -> u32 {
    if cells.is_empty() {
        return 0;
    }
    let body_id = water_bodies.allocate_id();
    let profile = compute_water_basin_profile_with_crossings(
        body_id,
        cells,
        shallow_crossings,
        water_per_tile,
        cfg,
    );
    let g = cfg.map.build_grid_size.max(8.0);
    let half = Vec2::splat(g * 0.5);

    water_bodies.register(profile.body);

    for tile in profile.tiles {
        let is_shallow_crossing = shallow_crossings.contains(&tile.cell);
        commands.spawn((
            MatchEntity,
            WaterTile {
                body_id,
                cell: tile.cell,
                bed_elevation: tile.bed_elevation,
                remaining: tile.remaining,
                max_water: tile.remaining,
                depth_fraction: tile.depth_fraction,
                is_shallow_crossing,
            },
            BodyRadius(half.x),
            BodyHalfExtents(half),
            // Full 1x1 flush tile (Rectangle::new(2.0, 2.0) * half = exact build_grid_size)
            Transform::from_xyz(tile.pos.x, tile.pos.y, 0.25)
                .with_scale(Vec3::new(half.x, half.y, 1.0)),
        ));
    }

    body_id
}

/// Synchronizes `WaterTile` entities whenever any `WaterBody` is drained:
/// updates each tile's remaining volume and depth fraction from the body's water surface level,
/// despawns outer shoreline tiles that have dried out, and triggers an immediate `NavGrid` refresh
/// so newly exposed dry land becomes passable on the same tick.
pub fn sync_water_bodies(
    mut commands: Commands,
    perf: Option<Res<PerfCollector>>,
    mut water_bodies: ResMut<WaterBodies>,
    mut nav: ResMut<NavGrid>,
    mut tiles_q: Query<(Entity, &mut WaterTile)>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimWater));
    let dirty_ids: HashSet<u32> = water_bodies
        .bodies
        .values()
        .filter(|b| b.dirty)
        .map(|b| b.id)
        .collect();
    if dirty_ids.is_empty() {
        return;
    }

    let mut active_counts: std::collections::HashMap<u32, usize> =
        dirty_ids.iter().map(|&id| (id, 0)).collect();
    let mut any_dried = false;

    for (entity, mut tile) in tiles_q.iter_mut() {
        if !dirty_ids.contains(&tile.body_id) {
            continue;
        }
        let Some(body) = water_bodies.bodies.get(&tile.body_id) else {
            continue;
        };
        let (rem, depth_frac) = body.tile_water_at(tile.bed_elevation);
        if rem <= WATER_DRY_EPS {
            tile.remaining = 0.0;
            tile.depth_fraction = 0.0;
            commands.entity(entity).try_despawn();
            any_dried = true;
        } else {
            tile.remaining = rem;
            tile.depth_fraction = depth_frac;
            *active_counts.entry(tile.body_id).or_insert(0) += 1;
        }
    }

    for id in dirty_ids {
        if let Some(body) = water_bodies.bodies.get_mut(&id) {
            body.active_tiles = active_counts.get(&id).copied().unwrap_or(0);
            if body.active_tiles == 0 {
                body.remaining = 0.0;
                body.surface_level = 0.0;
            }
            body.dirty = false;
        }
    }

    if any_dried {
        nav.refresh_timer = 999.0;
    }
}
