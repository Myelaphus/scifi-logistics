use bevy::prelude::*;
use std::collections::{HashMap, VecDeque};

use crate::config::GameConfig;
use crate::core::{MatchResetWorld, SimSet};
use crate::map::world_to_build_grid;
use crate::perf::{PerfCollector, PerfScope, perf_begin, perf_end};
use crate::types::*;
use crate::water::update_water_pipes_and_power_plants;

/// Summary resource for UI HUD display (power supply vs demand per faction).
#[derive(Resource, Default)]
pub struct PowerSummary {
    pub blue_supply: f32,
    pub blue_demand: f32,
    pub red_supply: f32,
    pub red_demand: f32,
}

pub struct PowerPlugin;

impl Plugin for PowerPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PowerSummary>()
            .init_resource::<PowerWireGraph>()
            .add_observer(on_match_reset_power)
            .add_systems(
                FixedUpdate,
                (
                    perf_begin(PerfScope::SimPower),
                    update_water_pipes_and_power_plants,
                    update_building_power_network,
                    run_transport_line_recharging,
                    perf_end(PerfScope::SimPower),
                )
                    .chain()
                    .in_set(SimSet::PowerNetwork),
            )
            .add_systems(FixedUpdate, drain_drone_power.in_set(SimSet::Cleanup));
    }
}

fn on_match_reset_power(
    _trigger: On<MatchResetWorld>,
    mut summary: ResMut<PowerSummary>,
    mut wires: ResMut<PowerWireGraph>,
) {
    *summary = PowerSummary::default();
    wires.segments.clear();
    wires.version = wires.version.wrapping_add(1);
}

type PowerBuildingQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static Health,
        &'static mut PowerStatus,
        Option<&'static TransportLineTile>,
        Option<&'static PowerPlantState>,
        Option<&'static mut PowerPoleNode>,
        Option<&'static DroneCenterState>,
    ),
>;

pub fn update_building_power_network(
    cfg: Res<GameConfig>,
    mut summary: ResMut<PowerSummary>,
    mut wire_graph: ResMut<PowerWireGraph>,
    mut bldgs_q: PowerBuildingQuery,
) {
    struct PlantNode {
        faction: Faction,
        pos: Vec2,
        output: f32,
    }
    struct PoleInfo {
        entity: Entity,
        faction: Faction,
        pos: Vec2,
        cell: (i32, i32),
        linked_cells: Vec<(i32, i32)>,
    }

    let mut plants: Vec<PlantNode> = Vec::new();
    let mut poles: Vec<PoleInfo> = Vec::new();
    let mut consumers: Vec<(Entity, Faction, Vec2, f32, Option<u64>)> = Vec::new();

    summary.blue_supply = 0.0;
    summary.blue_demand = 0.0;
    summary.red_supply = 0.0;
    summary.red_demand = 0.0;

    for (
        entity,
        faction,
        building,
        tf,
        health,
        mut status,
        line_tile,
        plant_state,
        pole_node,
        dc_state,
    ) in bldgs_q.iter_mut()
    {
        if health.is_destroyed() {
            status.efficiency = 0.0;
            continue;
        }
        let stats = building.kind.stats(&cfg);
        let effective_draw = if building.kind == BuildingKind::DroneCenter {
            dc_state
                .map(|dc| dc.total_power_draw(&cfg))
                .unwrap_or(stats.power_draw)
        } else {
            stats.power_draw
        };
        if building.kind == BuildingKind::PowerPlant {
            let out = plant_state
                .map(|ps| {
                    if ps.generating {
                        ps.current_output
                    } else {
                        0.0
                    }
                })
                .unwrap_or(0.0);
            match faction {
                Faction::Blue => summary.blue_supply += out,
                Faction::Red => summary.red_supply += out,
            }
            plants.push(PlantNode {
                faction: *faction,
                pos: tf.translation.truncate(),
                output: out,
            });
            status.efficiency = if out > 0.01 { 1.0 } else { 0.0 };
        } else if building.kind == BuildingKind::PowerPole {
            let pos = tf.translation.truncate();
            let (cell, linked) = if let Some(pn) = pole_node {
                (pn.cell, pn.linked_cells.clone())
            } else {
                (world_to_build_grid(pos, &cfg), Vec::new())
            };
            poles.push(PoleInfo {
                entity,
                faction: *faction,
                pos,
                cell,
                linked_cells: linked,
            });
            status.efficiency = 1.0;
        } else if !building.kind.requires_power() || effective_draw <= 0.0 {
            status.efficiency = 1.0;
        } else {
            match faction {
                Faction::Blue => summary.blue_demand += effective_draw,
                Faction::Red => summary.red_demand += effective_draw,
            }
            consumers.push((
                entity,
                *faction,
                tf.translation.truncate(),
                effective_draw,
                line_tile.map(|t| t.line_id),
            ));
        }
    }

    // Build wire adjacency graph over nodes: `0..n_plants` are PowerPlants, `n_plants..` are PowerPoles.
    // Wires connect:
    //   1) PowerPlant <-> same-faction PowerPole within `wire_max_distance`
    //   2) PowerPole <-> same-faction PowerPole explicitly linked via `linked_cells` within `wire_max_distance`
    let wire_max = cfg.buildings.power_pole.wire_max_distance.max(40.0);
    let pole_cover_r = cfg.buildings.power_pole.service_radius.max(0.0);
    let n_plants = plants.len();
    let n_poles = poles.len();
    let n_nodes = n_plants + n_poles;
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n_nodes];
    let mut raw_wires: Vec<(Faction, usize, usize, Vec2, Vec2)> = Vec::new();

    for (pi, plant) in plants.iter().enumerate() {
        for (ki, pole) in poles.iter().enumerate() {
            if plant.faction == pole.faction && plant.pos.distance(pole.pos) <= wire_max + 1.0 {
                let u = pi;
                let v = n_plants + ki;
                adj[u].push(v);
                adj[v].push(u);
                raw_wires.push((plant.faction, u, v, plant.pos, pole.pos));
            }
        }
    }

    let mut pole_by_cell: HashMap<(Faction, (i32, i32)), usize> = HashMap::with_capacity(n_poles);
    for (ki, pole) in poles.iter().enumerate() {
        pole_by_cell.insert((pole.faction, pole.cell), ki);
    }

    for (ki, pole) in poles.iter().enumerate() {
        for &target_cell in &pole.linked_cells {
            if let Some(&kj) = pole_by_cell.get(&(pole.faction, target_cell))
                && ki < kj
                && pole.pos.distance(poles[kj].pos) <= wire_max + 1.0
            {
                let u = n_plants + ki;
                let v = n_plants + kj;
                adj[u].push(v);
                adj[v].push(u);
                raw_wires.push((pole.faction, u, v, pole.pos, poles[kj].pos));
            }
        }
    }
    // Also capture asymmetric one-way links (e.g. when a newly built pole linked to an existing one)
    for (ki, pole) in poles.iter().enumerate() {
        for &target_cell in &pole.linked_cells {
            if let Some(&kj) = pole_by_cell.get(&(pole.faction, target_cell))
                && ki > kj
                && !poles[kj].linked_cells.contains(&pole.cell)
                && pole.pos.distance(poles[kj].pos) <= wire_max + 1.0
            {
                let u = n_plants + kj;
                let v = n_plants + ki;
                adj[u].push(v);
                adj[v].push(u);
                raw_wires.push((pole.faction, u, v, poles[kj].pos, pole.pos));
            }
        }
    }

    // Connected components = independent electrical grids
    struct GridComp {
        faction: Faction,
        output: f32,
        demand: f32,
        pole_positions: Vec<Vec2>,
    }

    let mut comp_of: Vec<Option<usize>> = vec![None; n_nodes];
    let mut grids: Vec<GridComp> = Vec::new();
    let mut queue = VecDeque::new();

    for start in 0..n_nodes {
        if comp_of[start].is_some() {
            continue;
        }
        let cid = grids.len();
        let faction = if start < n_plants {
            plants[start].faction
        } else {
            poles[start - n_plants].faction
        };
        let mut output = 0.0_f32;
        let mut pole_positions = Vec::new();
        comp_of[start] = Some(cid);
        queue.push_back(start);
        while let Some(u) = queue.pop_front() {
            if u < n_plants {
                output += plants[u].output;
            } else {
                pole_positions.push(poles[u - n_plants].pos);
            }
            for &v in &adj[u] {
                if comp_of[v].is_none() {
                    comp_of[v] = Some(cid);
                    queue.push_back(v);
                }
            }
        }
        grids.push(GridComp {
            faction,
            output,
            demand: 0.0,
            pole_positions,
        });
    }

    // Update each PowerPoleNode's `energized` flag & publish visual wire segments
    for (ki, pole) in poles.iter().enumerate() {
        let energized = comp_of[n_plants + ki].is_some_and(|cid| grids[cid].output > 0.01);
        if let Ok((_, _, _, _, _, _, _, _, Some(mut pn), _)) = bldgs_q.get_mut(pole.entity) {
            pn.energized = energized;
        }
    }

    let new_segments: Vec<PowerWireSegment> = raw_wires
        .into_iter()
        .map(|(faction, u, _, a, b)| {
            let energized = comp_of[u].is_some_and(|cid| grids[cid].output > 0.01);
            PowerWireSegment {
                faction,
                a,
                b,
                energized,
            }
        })
        .collect();
    let wires_changed = wire_graph.segments.len() != new_segments.len()
        || wire_graph
            .segments
            .iter()
            .zip(new_segments.iter())
            .any(|(o, n)| {
                o.faction != n.faction
                    || o.energized != n.energized
                    || o.a.distance_squared(n.a) > 0.25
                    || o.b.distance_squared(n.b) > 0.25
            });
    if wires_changed {
        wire_graph.segments = new_segments;
        wire_graph.version = wire_graph.version.wrapping_add(1);
    }

    // Electrified Transport Lines conduct power across all connected tiles of the same `line_id`
    // whenever any tile of that line lies inside a friendly Power Pole's coverage radius.
    let mut line_covering_grids: HashMap<(Faction, u64), Vec<usize>> = HashMap::new();
    for &(_, faction, pos, _, line_id_opt) in &consumers {
        let Some(line_id) = line_id_opt else {
            continue;
        };
        let entry = line_covering_grids.entry((faction, line_id)).or_default();
        for (idx, g) in grids.iter().enumerate() {
            if g.faction == faction
                && g.output > 0.001
                && g.pole_positions
                    .iter()
                    .any(|&pp| pp.distance(pos) <= pole_cover_r)
                && !entry.contains(&idx)
            {
                entry.push(idx);
            }
        }
    }

    // Map each consumer to covering Power Pole grid(s) and load-balance across overlapping grids.
    struct ConsumerAlloc {
        entity: Entity,
        draw: f32,
        shares: Vec<(usize, f32)>,
    }

    let mut allocs: Vec<ConsumerAlloc> = Vec::with_capacity(consumers.len());
    for (entity, faction, pos, draw, line_id_opt) in &consumers {
        let indices: Vec<usize> = if let Some(line_id) = line_id_opt {
            line_covering_grids
                .get(&(*faction, *line_id))
                .cloned()
                .unwrap_or_default()
        } else {
            let mut v = Vec::new();
            for (idx, g) in grids.iter().enumerate() {
                if g.faction == *faction
                    && g.output > 0.001
                    && g.pole_positions
                        .iter()
                        .any(|&pp| pp.distance(*pos) <= pole_cover_r)
                {
                    v.push(idx);
                }
            }
            v
        };
        let shares = if indices.is_empty() {
            Vec::new()
        } else {
            let w = 1.0 / indices.len() as f32;
            indices.into_iter().map(|i| (i, w)).collect()
        };
        allocs.push(ConsumerAlloc {
            entity: *entity,
            draw: *draw,
            shares,
        });
    }

    for _pass in 0..4 {
        for g in &mut grids {
            g.demand = 0.0;
        }
        for a in &allocs {
            for &(idx, w) in &a.shares {
                grids[idx].demand += a.draw * w;
            }
        }
        for a in &mut allocs {
            if a.shares.len() <= 1 || a.draw <= 0.001 {
                continue;
            }
            let any_overloaded = a
                .shares
                .iter()
                .any(|&(idx, _)| grids[idx].demand > grids[idx].output + 0.01);
            let any_spare = a
                .shares
                .iter()
                .any(|&(idx, _)| grids[idx].demand < grids[idx].output - 0.01);
            if !any_overloaded || !any_spare {
                continue;
            }

            let mut headrooms: Vec<(usize, f32)> = Vec::with_capacity(a.shares.len());
            let mut total_headroom = 0.0_f32;
            for &(idx, w) in &a.shares {
                let other_demand = (grids[idx].demand - a.draw * w).max(0.0);
                let hr = (grids[idx].output - other_demand).max(0.0);
                headrooms.push((idx, hr));
                total_headroom += hr;
            }

            for &(idx, w) in &a.shares {
                grids[idx].demand = (grids[idx].demand - a.draw * w).max(0.0);
            }

            if total_headroom >= a.draw - 0.01 {
                for (slot, &(idx, hr)) in a.shares.iter_mut().zip(headrooms.iter()) {
                    let nw = hr / total_headroom.max(0.0001);
                    *slot = (idx, nw);
                    grids[idx].demand += a.draw * nw;
                }
            } else {
                let mut weights: Vec<f32> = Vec::with_capacity(a.shares.len());
                let mut w_sum = 0.0_f32;
                for &(idx, hr) in &headrooms {
                    let wt = hr + grids[idx].output * 0.15;
                    weights.push(wt);
                    w_sum += wt;
                }
                for (slot, &wt) in a.shares.iter_mut().zip(weights.iter()) {
                    let nw = wt / w_sum.max(0.0001);
                    let idx = slot.0;
                    *slot = (idx, nw);
                    grids[idx].demand += a.draw * nw;
                }
            }
        }
    }

    for g in &mut grids {
        g.demand = 0.0;
    }
    for a in &allocs {
        for &(idx, w) in &a.shares {
            grids[idx].demand += a.draw * w;
        }
    }

    let grid_ratios: Vec<f32> = grids
        .iter()
        .map(|g| {
            if g.demand <= 0.001 {
                1.0
            } else {
                (g.output / g.demand).clamp(0.0, 1.0)
            }
        })
        .collect();

    let mut eff_map: HashMap<Entity, f32> = HashMap::with_capacity(allocs.len());
    for a in &allocs {
        if a.shares.is_empty() {
            eff_map.insert(a.entity, 0.0);
        } else {
            let eff: f32 = a
                .shares
                .iter()
                .map(|&(idx, w)| w * grid_ratios[idx])
                .fold(0.0_f32, |acc, v| acc + v)
                .clamp(0.0, 1.0);
            eff_map.insert(a.entity, eff);
        }
    }

    // Assign efficiency to every power-requiring building
    for (entity, _, building, _, _, mut status, _, _, _, _) in bldgs_q.iter_mut() {
        if !building.kind.requires_power() || building.kind.stats(&cfg).power_draw <= 0.0 {
            if building.kind != BuildingKind::PowerPlant {
                status.efficiency = 1.0;
            }
            continue;
        }
        status.efficiency = eff_map.get(&entity).copied().unwrap_or(0.0);
    }
}

type TransportLinePowerQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static PowerStatus,
        Option<&'static TransportLineTile>,
    ),
>;

type RailChargeDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static mut Power,
        Option<&'static TransportAssignment>,
    ),
>;

fn run_transport_line_recharging(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    lines_q: TransportLinePowerQuery,
    mut drones_q: RailChargeDroneQuery,
) {
    let rail_rate = cfg.buildings.transport_line.recharge_rate.max(0.0);
    if rail_rate <= 0.0 {
        return;
    }
    let dt = time.delta_secs();

    // Collect electrified Transport Lines: (faction, line_id) -> (max_efficiency, tile_positions)
    let mut electrified_lines: HashMap<(Faction, u64), (f32, Vec<Vec2>)> = HashMap::new();
    for (faction, bldg, tf, pstatus, line_tile) in lines_q.iter() {
        if bldg.kind == BuildingKind::TransportLine
            && let Some(tile) = line_tile
            && pstatus.efficiency > 0.05
        {
            let entry = electrified_lines
                .entry((*faction, tile.line_id))
                .or_insert_with(|| (0.0, Vec::new()));
            entry.0 = entry.0.max(pstatus.efficiency);
            entry.1.push(tf.translation.truncate());
        }
    }

    // Electrified Transport Lines continuously keep their snapped Transport Drone charged
    if !electrified_lines.is_empty() {
        let snap_dist = cfg.map.build_grid_size * 0.85;
        for (faction, drone, tf, mut power, assign) in drones_q.iter_mut() {
            if drone.kind != DroneKind::Transport {
                continue;
            }
            let Some(asgn) = assign else {
                continue;
            };
            let Some((eff, tile_pts)) = electrified_lines.get(&(*faction, asgn.line_id)) else {
                continue;
            };
            let dpos = tf.translation.truncate();
            if tile_pts.iter().any(|&tp| tp.distance(dpos) <= snap_dist) {
                power.current = (power.current + rail_rate * *eff * dt).min(power.max);
            }
        }
    }
}

type DrainDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Drone,
        Option<&'static mut Power>,
        Option<&'static mut Fuel>,
        &'static mut MovementFlag,
        Option<&'static HubState>,
        Option<&'static WorkerTask>,
        Option<&'static AerialFlight>,
        Option<&'static CarriedBy>,
        (
            Has<UnlimitedSupplies>,
            Has<UnlimitedPower>,
            Has<OverCapDisabled>,
            Has<EmbarkedIn>,
        ),
    ),
>;

fn drain_drone_power(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    mut drones_q: DrainDroneQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimCleanup));
    let dt = time.delta_secs();

    for (
        drone,
        power_opt,
        fuel_opt,
        mut moved_flag,
        hub_state,
        worker_task,
        aerial_flight,
        carried,
        (unlimited_supplies, unlimited_power, over_cap, embarked),
    ) in drones_q.iter_mut()
    {
        let was_moving = moved_flag.moved;
        moved_flag.last_moved = was_moving;
        moved_flag.moved = false;

        if unlimited_supplies || unlimited_power {
            if let Some(mut p) = power_opt {
                p.current = p.max;
            }
            if let Some(mut f) = fuel_opt {
                f.current = f.max;
            }
            continue;
        }

        if carried.is_some() || embarked || over_cap {
            continue;
        }

        // Deployed Hub in building mode is stationary and does not generate or drain power
        if let Some(h) = hub_state
            && h.mode == HubMode::Building
        {
            continue;
        }

        // Parked worker/support drones power down (design.txt L70)
        if let Some(wt) = worker_task
            && matches!(wt.state, WorkerBehavior::Parked(_))
        {
            continue;
        }

        // Aerial drones parked on a Launch Station pad consume zero power;
        // idling on bare ground consumes `idle_power_drain`, and flying consumes `move_power_drain`.
        if let Some(af) = aerial_flight {
            if !af.is_airborne() && af.parked_on_pad {
                continue;
            }
            let stats = drone.kind.stats(&cfg);
            let drain = if af.is_airborne() {
                stats.move_power_drain
            } else {
                stats.idle_power_drain
            };
            if let Some(mut p) = power_opt {
                p.current = (p.current - drain * dt).max(0.0);
            }
            if let Some(mut f) = fuel_opt {
                f.current = (f.current - drain * dt).max(0.0);
            }
            continue;
        }

        let stats = drone.kind.stats(&cfg);
        let drain = if was_moving {
            stats.move_power_drain
        } else {
            stats.idle_power_drain
        };
        if let Some(mut p) = power_opt {
            p.current = (p.current - drain * dt).max(0.0);
        }
        if let Some(mut f) = fuel_opt {
            f.current = (f.current - drain * dt).max(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_power_plants_load_balance_instead_of_starving_shared_buildings() {
        let cfg = GameConfig::load_from_disk();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(cfg.clone())
            .init_resource::<PowerSummary>()
            .init_resource::<PowerWireGraph>()
            .add_systems(Update, update_building_power_network);

        // Two independent Power Grids (110 output each = 220 total) distributed via Power Poles.
        // Grid A (Plant A -> Pole A1 at -120,0 -> Pole A2 at 80,0) covers all 6 buildings (180 > 110!).
        // Grid B (Plant B -> Pole B1 at 200,0) overlaps the right 4 buildings (120 demand).
        // Load balancing shifts the shared 4 buildings onto Grid B so ALL 6 run at 100%!
        let spawn_b = |app: &mut App, kind: BuildingKind, pos: Vec2| -> Entity {
            let mut cmd = app.world_mut().spawn((
                Faction::Red,
                Building { kind },
                Transform::from_translation(pos.extend(0.0)),
                Health::new(kind.stats(&cfg).max_health),
                PowerStatus { efficiency: 0.0 },
            ));
            if kind == BuildingKind::PowerPlant {
                cmd.insert(PowerPlantState {
                    water_connected: true,
                    generating: true,
                    current_output: cfg.buildings.power_plant.power_output,
                    water_flow: cfg.buildings.power_plant.water_consumption_rate,
                    fuel_flow: cfg.buildings.power_plant.fuel_consumption_rate,
                    ..Default::default()
                });
            }
            cmd.id()
        };

        // Grid A: Plant A at (-320, 0) -> Pole A1 at (-160, 0) -> Pole A2 at (60, 0)
        spawn_b(&mut app, BuildingKind::PowerPlant, Vec2::new(-320.0, 0.0));
        let pa1_cell = world_to_build_grid(Vec2::new(-160.0, 0.0), &cfg);
        let pa2_cell = world_to_build_grid(Vec2::new(60.0, 0.0), &cfg);
        let pa1 = spawn_b(&mut app, BuildingKind::PowerPole, Vec2::new(-160.0, 0.0));
        let pa2 = spawn_b(&mut app, BuildingKind::PowerPole, Vec2::new(60.0, 0.0));
        app.world_mut()
            .entity_mut(pa1)
            .insert(PowerPoleNode::new(pa1_cell, vec![pa2_cell]));
        app.world_mut()
            .entity_mut(pa2)
            .insert(PowerPoleNode::new(pa2_cell, vec![pa1_cell]));

        // Grid B: Plant B at (420, 0) -> Pole B1 at (200, 0) (separate grid, > wire_max_distance from A2? No, not linked!)
        spawn_b(&mut app, BuildingKind::PowerPlant, Vec2::new(420.0, 0.0));
        let pb1_cell = world_to_build_grid(Vec2::new(200.0, 0.0), &cfg);
        let pb1 = spawn_b(&mut app, BuildingKind::PowerPole, Vec2::new(200.0, 0.0));
        app.world_mut()
            .entity_mut(pb1)
            .insert(PowerPoleNode::new(pb1_cell, Vec::new()));

        // 2 exclusive to Grid A (covered by Pole A1 at -160,0; 2 * 30 = 60 demand)
        let e1 = spawn_b(
            &mut app,
            BuildingKind::RepairStation,
            Vec2::new(-220.0, 0.0),
        );
        let e2 = spawn_b(
            &mut app,
            BuildingKind::RepairStation,
            Vec2::new(-200.0, 80.0),
        );

        // 4 covered by BOTH Grid A (Pole A2 at 60,0) and Grid B (Pole B1 at 200,0) (115 demand)
        let s1 = spawn_b(&mut app, BuildingKind::Factory, Vec2::new(140.0, 60.0));
        let s2 = spawn_b(&mut app, BuildingKind::Factory, Vec2::new(140.0, -60.0));
        let s3 = spawn_b(&mut app, BuildingKind::Factory, Vec2::new(160.0, 90.0));
        let s4 = spawn_b(&mut app, BuildingKind::Smelter, Vec2::new(160.0, -90.0));

        app.update();

        for (name, e) in [
            ("e1", e1),
            ("e2", e2),
            ("s1", s1),
            ("s2", s2),
            ("s3", s3),
            ("s4", s4),
        ] {
            let eff = app.world().get::<PowerStatus>(e).unwrap().efficiency;
            assert!(
                eff >= 0.99,
                "Building {} should be at 100% power efficiency via overlapping grid load balancing, got {:.3}",
                name,
                eff
            );
        }
    }
}
