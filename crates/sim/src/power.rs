use bevy::prelude::*;
use std::collections::HashMap;

use crate::config::GameConfig;
use crate::core::{MatchResetWorld, SimSet};
use crate::types::*;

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
            .add_observer(on_match_reset_power)
            .add_systems(
                FixedUpdate,
                (
                    update_building_power_network,
                    run_station_and_hub_recharging,
                )
                    .chain()
                    .in_set(SimSet::PowerNetwork),
            )
            .add_systems(FixedUpdate, drain_drone_power.in_set(SimSet::Cleanup));
    }
}

fn on_match_reset_power(_trigger: On<MatchResetWorld>, mut summary: ResMut<PowerSummary>) {
    *summary = PowerSummary::default();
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
    ),
>;

fn update_building_power_network(
    cfg: Res<GameConfig>,
    mut summary: ResMut<PowerSummary>,
    mut bldgs_q: PowerBuildingQuery,
) {
    // Collect power plants per faction
    struct PlantInfo {
        faction: Faction,
        pos: Vec2,
        radius: f32,
        output: f32,
        demand: f32,
    }

    let mut plants: Vec<PlantInfo> = Vec::new();
    let mut consumers: Vec<(Entity, Faction, Vec2, f32, Option<u64>)> = Vec::new();

    summary.blue_supply = 0.0;
    summary.blue_demand = 0.0;
    summary.red_supply = 0.0;
    summary.red_demand = 0.0;

    for (entity, faction, building, tf, health, mut status, line_tile) in bldgs_q.iter_mut() {
        let stats = building.kind.stats(&cfg);
        if building.kind == BuildingKind::PowerPlant {
            let dmg_mult = if health.tier(&cfg.health) == DamageTier::Heavy {
                cfg.health.building_heavy_damage_prod_mult
            } else {
                1.0
            };
            let out = stats.power_output * dmg_mult;
            match faction {
                Faction::Blue => summary.blue_supply += out,
                Faction::Red => summary.red_supply += out,
            }
            plants.push(PlantInfo {
                faction: *faction,
                pos: tf.translation.truncate(),
                radius: stats.service_radius,
                output: out,
                demand: 0.0,
            });
            status.efficiency = 1.0;
        } else if !building.kind.requires_power() || stats.power_draw <= 0.0 {
            status.efficiency = 1.0;
        } else {
            match faction {
                Faction::Blue => summary.blue_demand += stats.power_draw,
                Faction::Red => summary.red_demand += stats.power_draw,
            }
            consumers.push((
                entity,
                *faction,
                tf.translation.truncate(),
                stats.power_draw,
                line_tile.map(|t| t.line_id),
            ));
        }
    }

    // Electrified Transport Lines conduct power across all connected tiles of the same `line_id`
    // whenever any tile of that line lies inside a friendly Power Plant's coverage radius.
    let mut line_covering_plants: HashMap<(Faction, u64), Vec<usize>> = HashMap::new();
    for &(_, faction, pos, _, line_id_opt) in &consumers {
        let Some(line_id) = line_id_opt else {
            continue;
        };
        let entry = line_covering_plants.entry((faction, line_id)).or_default();
        for (idx, p) in plants.iter().enumerate() {
            if p.faction == faction && p.pos.distance(pos) <= p.radius && !entry.contains(&idx) {
                entry.push(idx);
            }
        }
    }

    // Map each consumer to covering plants and iteratively load-balance demand across
    // overlapping plants so spare capacity in one plant relieves an overloaded neighbor.
    struct ConsumerAlloc {
        entity: Entity,
        draw: f32,
        shares: Vec<(usize, f32)>,
    }

    let mut allocs: Vec<ConsumerAlloc> = Vec::with_capacity(consumers.len());
    for (entity, faction, pos, draw, line_id_opt) in &consumers {
        let indices: Vec<usize> = if let Some(line_id) = line_id_opt {
            line_covering_plants
                .get(&(*faction, *line_id))
                .cloned()
                .unwrap_or_default()
        } else {
            let mut v = Vec::new();
            for (idx, p) in plants.iter().enumerate() {
                if p.faction == *faction && p.pos.distance(*pos) <= p.radius {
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
        for p in &mut plants {
            p.demand = 0.0;
        }
        for a in &allocs {
            for &(idx, w) in &a.shares {
                plants[idx].demand += a.draw * w;
            }
        }
        // Re-balance consumers covered by 2+ plants away from overloaded plants toward slack ones
        for a in &mut allocs {
            if a.shares.len() <= 1 || a.draw <= 0.001 {
                continue;
            }
            let any_overloaded = a
                .shares
                .iter()
                .any(|&(idx, _)| plants[idx].demand > plants[idx].output + 0.01);
            let any_spare = a
                .shares
                .iter()
                .any(|&(idx, _)| plants[idx].demand < plants[idx].output - 0.01);
            if !any_overloaded || !any_spare {
                continue;
            }

            // Compute each covering plant's headroom excluding this consumer's current share
            let mut headrooms: Vec<(usize, f32)> = Vec::with_capacity(a.shares.len());
            let mut total_headroom = 0.0_f32;
            for &(idx, w) in &a.shares {
                let other_demand = (plants[idx].demand - a.draw * w).max(0.0);
                let hr = (plants[idx].output - other_demand).max(0.0);
                headrooms.push((idx, hr));
                total_headroom += hr;
            }

            // Subtract old shares from plant demands before applying updated shares
            for &(idx, w) in &a.shares {
                plants[idx].demand = (plants[idx].demand - a.draw * w).max(0.0);
            }

            if total_headroom >= a.draw - 0.01 {
                for (slot, &(idx, hr)) in a.shares.iter_mut().zip(headrooms.iter()) {
                    let nw = hr / total_headroom.max(0.0001);
                    *slot = (idx, nw);
                    plants[idx].demand += a.draw * nw;
                }
            } else {
                // Blend available headroom with base capacity so all covering plants contribute
                let mut weights: Vec<f32> = Vec::with_capacity(a.shares.len());
                let mut w_sum = 0.0_f32;
                for &(idx, hr) in &headrooms {
                    let wt = hr + plants[idx].output * 0.15;
                    weights.push(wt);
                    w_sum += wt;
                }
                for (slot, &wt) in a.shares.iter_mut().zip(weights.iter()) {
                    let nw = wt / w_sum.max(0.0001);
                    let idx = slot.0;
                    *slot = (idx, nw);
                    plants[idx].demand += a.draw * nw;
                }
            }
        }
    }

    // Final plant demand & fulfillment ratio
    for p in &mut plants {
        p.demand = 0.0;
    }
    for a in &allocs {
        for &(idx, w) in &a.shares {
            plants[idx].demand += a.draw * w;
        }
    }

    let plant_ratios: Vec<f32> = plants
        .iter()
        .map(|p| {
            if p.demand <= 0.001 {
                1.0
            } else {
                (p.output / p.demand).clamp(0.0, 1.0)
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
                .map(|&(idx, w)| w * plant_ratios[idx])
                .fold(0.0_f32, |acc, v| acc + v)
                .clamp(0.0, 1.0);
            eff_map.insert(a.entity, eff);
        }
    }

    // Assign efficiency to every power-requiring building
    for (entity, _, building, _, _, mut status, _) in bldgs_q.iter_mut() {
        if !building.kind.requires_power() || building.kind.stats(&cfg).power_draw <= 0.0 {
            status.efficiency = 1.0;
            continue;
        }
        status.efficiency = eff_map.get(&entity).copied().unwrap_or(0.0);
    }
}

type RechargeStationQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static PowerStatus,
        &'static Health,
        Option<&'static TransportLineTile>,
    ),
>;

type RechargeDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static mut Power,
        &'static MovementFlag,
        Option<&'static HubState>,
        Option<&'static TransportAssignment>,
    ),
>;

fn run_station_and_hub_recharging(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    stations_q: RechargeStationQuery,
    mut drones_q: RechargeDroneQuery,
) {
    let dt = time.delta_secs();

    // Collect active recharge sources: (faction, pos, radius, rate, max_targets)
    let mut sources: Vec<(Faction, Vec2, f32, f32, usize)> = Vec::new();
    // Collect electrified Transport Lines: (faction, line_id) -> (max_efficiency, tile_positions)
    let mut electrified_lines: HashMap<(Faction, u64), (f32, Vec<Vec2>)> = HashMap::new();

    for (faction, bldg, tf, pstatus, health, line_tile) in stations_q.iter() {
        if bldg.kind == BuildingKind::RechargeStation && pstatus.efficiency > 0.0 {
            let stats = bldg.kind.stats(&cfg);
            let dmg_mult = if health.tier(&cfg.health) == DamageTier::Heavy {
                cfg.health.building_heavy_damage_prod_mult
            } else {
                1.0
            };
            sources.push((
                *faction,
                tf.translation.truncate(),
                stats.service_radius,
                stats.recharge_rate * pstatus.efficiency * dmg_mult,
                stats.max_simultaneous_drones.max(1),
            ));
        } else if bldg.kind == BuildingKind::TransportLine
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

    // Deployed Hubs also recharge 1 unit in radius (design.txt L54)
    for (_, faction, drone, tf, _, _, hub, _) in drones_q.iter() {
        if drone.kind == DroneKind::Hub
            && let Some(h) = hub
            && h.mode == HubMode::Building
        {
            sources.push((
                *faction,
                tf.translation.truncate(),
                cfg.power.hub_service_radius,
                cfg.power.hub_recharge_rate,
                1,
            ));
        }
    }

    // For each source, find lowest-power non-hub drones in radius and charge them
    for (src_faction, src_pos, radius, rate, max_targets) in sources {
        let mut candidates: Vec<(Entity, f32)> = Vec::new();
        for (entity, faction, drone, tf, power, moved, _, _) in drones_q.iter() {
            if *faction != src_faction
                || drone.kind == DroneKind::Hub
                || drone.kind.uses_battery_packs()
                || (drone.kind.is_combat() && moved.is_moving())
            {
                continue;
            }
            if power.current >= power.max - 0.1 {
                continue;
            }
            if tf.translation.truncate().distance(src_pos) <= radius {
                candidates.push((entity, power.fraction()));
            }
        }
        candidates.sort_by(|a, b| a.1.total_cmp(&b.1));
        for (target, _) in candidates.into_iter().take(max_targets) {
            if let Ok((_, _, _, _, mut power, _, _, _)) = drones_q.get_mut(target) {
                power.current = (power.current + rate * dt).min(power.max);
            }
        }
    }

    // Electrified Transport Lines continuously keep their snapped Transport Drone charged
    let rail_rate = cfg.buildings.transport_line.recharge_rate.max(0.0);
    if !electrified_lines.is_empty() && rail_rate > 0.0 {
        let snap_dist = cfg.map.build_grid_size * 0.85;
        for (_, faction, drone, tf, mut power, _, _, assign) in drones_q.iter_mut() {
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
        &'static mut Power,
        &'static mut MovementFlag,
        Option<&'static HubState>,
        Option<&'static WorkerTask>,
        Option<&'static CarriedBy>,
    ),
>;

fn drain_drone_power(time: Res<Time>, cfg: Res<GameConfig>, mut drones_q: DrainDroneQuery) {
    let dt = time.delta_secs();

    for (drone, mut power, mut moved_flag, hub_state, worker_task, carried) in drones_q.iter_mut() {
        let was_moving = moved_flag.moved;
        moved_flag.last_moved = was_moving;
        moved_flag.moved = false;

        if carried.is_some() {
            continue;
        }

        // Hub in building mode generates its own small power
        if let Some(h) = hub_state
            && h.mode == HubMode::Building
        {
            power.current = (power.current + 15.0 * dt).min(power.max);
            continue;
        }

        // Parked worker drones power down (design.txt L70)
        if let Some(wt) = worker_task
            && matches!(wt.state, WorkerBehavior::Parked(_))
        {
            continue;
        }

        let stats = drone.kind.stats(&cfg);
        let drain = if was_moving {
            stats.move_power_drain
        } else {
            stats.idle_power_drain
        };
        power.current = (power.current - drain * dt).max(0.0);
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
            .add_systems(Update, update_building_power_network);

        // Two Power Plants (110 output each = 220 total).
        // Plant A at (0, 0) covers all 6 buildings (total demand 180 > 110!).
        // Plant B at (260, 0) covers 4 of those buildings (120 demand), while 2 buildings (60 demand)
        // are exclusively in Plant A's left half.
        // Without load balancing, even-split puts 60 + 120/2 = 120 > 110 on Plant A -> yellow rings!
        // With load balancing, Plant B absorbs more of the shared 4 buildings -> ALL 6 run at 100%!
        let spawn_b = |app: &mut App, kind: BuildingKind, pos: Vec2| -> Entity {
            app.world_mut()
                .spawn((
                    Faction::Red,
                    Building { kind },
                    Transform::from_translation(pos.extend(0.0)),
                    Health::new(kind.stats(&cfg).max_health),
                    PowerStatus { efficiency: 0.0 },
                ))
                .id()
        };

        spawn_b(&mut app, BuildingKind::PowerPlant, Vec2::new(0.0, 0.0));
        spawn_b(&mut app, BuildingKind::PowerPlant, Vec2::new(260.0, 0.0));

        // 2 exclusive to Plant A (2 * 30 = 60 demand)
        let e1 = spawn_b(
            &mut app,
            BuildingKind::RechargeStation,
            Vec2::new(-220.0, 0.0),
        );
        let e2 = spawn_b(
            &mut app,
            BuildingKind::RepairStation,
            Vec2::new(-200.0, 80.0),
        );

        // 4 covered by BOTH Plant A and Plant B (2*35 + 2*25 = 120 demand)
        let s1 = spawn_b(&mut app, BuildingKind::Factory, Vec2::new(140.0, 60.0));
        let s2 = spawn_b(&mut app, BuildingKind::Factory, Vec2::new(140.0, -60.0));
        let s3 = spawn_b(&mut app, BuildingKind::Factory, Vec2::new(180.0, 120.0));
        let s4 = spawn_b(&mut app, BuildingKind::Smelter, Vec2::new(180.0, -120.0));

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
                "Building {} should be at 100% power efficiency via overlapping plant load balancing, got {:.3}",
                name,
                eff
            );
        }
    }
}
