pub mod dispatch;
pub mod exec;
pub mod lines;
pub mod snapshot;
pub mod transport;

#[cfg(test)]
mod tests;

use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

use crate::battle_groups::{BattleGroupsState, sector_cell_center};
use crate::buildings::production::pick_decommission_bay_target;
use crate::config::{DroneStats, GameConfig};
use crate::core::SimSet;
use crate::fog::FogOfWar;
use crate::logistics::dispatch::{
    pick_apc_job, pick_battery_source, pick_constructor_job, pick_fueling_station_bay,
    pick_harvester_job, pick_hauler_job, pick_miner_job, pick_repair_job,
    pick_self_removal_delivery, pick_supply_job, pick_tanker_job, pick_worker_job,
};
use crate::logistics::exec::{
    AerialLogisticsQuery, BuildingQuery, CombatQuery, ForestQuery, HubQuery, OreQuery, PileQuery,
    ScrapQuery, SiteQuery, WorkerExecCtx, WorkerQuery, apply_deferred_effects,
    execute_worker_behavior, in_source_reach, is_in_enemy_territory, move_toward, take_from_source,
};
use crate::logistics::lines::{
    apply_transporter_service_masks, build_transport_line_snaps, pick_line_transport_job,
    project_onto_line,
};
use crate::logistics::snapshot::{
    BuildingSnap, ClaimSets, DeferredEffect, ForestSnap, HubSnap, NodePatchKind, OreSnap, PileSnap,
    ScrapSnap, SiteSnap, UnitSnap, WorldSnapshot, apply_in_flight_reservations,
    build_building_snap,
};
use crate::nav::{
    AvoidanceQuery, FactionNavGrids, NavGrid, NavPath, compute_unit_avoidance,
    step_ground_kinematics,
};
use crate::perf::{PerfCollector, PerfScope};
use crate::spatial::SpatialIndex;
use crate::territory::TerritoryState;
use crate::types::*;

pub struct LogisticsPlugin;

impl Plugin for LogisticsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(FixedUpdate, run_worker_logistics.in_set(SimSet::Logistics))
            .add_systems(FixedUpdate, sync_carried_units.in_set(SimSet::Physics));
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct LogisticsResources<'w> {
    time: Res<'w, Time>,
    cfg: Res<'w, GameConfig>,
    perf: Option<Res<'w, PerfCollector>>,
    fog: Res<'w, FogOfWar>,
    nav: Res<'w, NavGrid>,
    faction_nav: Option<Res<'w, FactionNavGrids>>,
    territory: Res<'w, TerritoryState>,
    bgs: Res<'w, BattleGroupsState>,
    spatial: Option<Res<'w, SpatialIndex>>,
}

type CarriedDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut Transform,
        &'static Health,
        Option<&'static WorkerTask>,
        Option<&'static CarriedBy>,
    ),
    With<Drone>,
>;

fn sync_carried_units(mut commands: Commands, mut drones_q: CarriedDroneQuery) {
    let mut active_haulers: HashMap<Entity, (Vec2, Entity)> = HashMap::new();
    for (entity, tf, health, task_opt, _) in drones_q.iter() {
        if let Some(task) = task_opt
            && !health.is_destroyed()
            && let Some(carried) = task.carrying_unit
        {
            active_haulers.insert(entity, (tf.translation.truncate(), carried));
        }
    }

    for (unit_entity, mut utf, uhealth, _, carried_opt) in drones_q.iter_mut() {
        if let Some(carried_by) = carried_opt {
            if uhealth.is_destroyed() {
                continue;
            }
            match active_haulers.get(&carried_by.0) {
                Some(&(hpos, carried)) if carried == unit_entity => {
                    utf.translation.x = hpos.x;
                    utf.translation.y = hpos.y;
                }
                _ => {
                    commands.entity(unit_entity).try_remove::<CarriedBy>();
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_worker_logistics(
    mut commands: Commands,
    res: LogisticsResources,
    mut ore_q: OreQuery,
    mut scrap_q: ScrapQuery,
    mut forest_q: ForestQuery,
    mut piles_q: PileQuery,
    mut sites_q: SiteQuery,
    mut bldgs_q: BuildingQuery,
    mut hubs_q: HubQuery,
    mut combat_q: CombatQuery,
    mut workers_q: WorkerQuery,
    mut aerial_q: AerialLogisticsQuery,
) {
    let LogisticsResources {
        time,
        cfg,
        perf,
        fog,
        nav: global_nav,
        faction_nav,
        territory,
        bgs,
        spatial,
    } = res;
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimLogistics));
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    let xfer_budget = (cfg.logistics.transfer_rate * dt).max(0.0);

    // 1. Build compact zero-HashMap snapshot of world state & in-flight reservations
    let mut snap = capture_world_snapshot(
        &cfg,
        &bgs,
        &ore_q,
        &scrap_q,
        &forest_q,
        &piles_q,
        &sites_q,
        &mut bldgs_q,
        &hubs_q,
        &combat_q,
        &workers_q,
        &aerial_q,
    );

    let mut effects: Vec<DeferredEffect> = Vec::new();
    let mut picked_up_this_tick: HashSet<Entity> = HashSet::new();
    let mut claimed_lines: HashSet<(Faction, u64)> = HashSet::new();

    // Identify worker-type drones that must halt while a Worker or Supply Drone resupplies them
    // with a Battery Pack or removes manually marked cargo from a Transport Drone.
    let mut halted_for_service: HashSet<Entity> = HashSet::new();
    let w_stats = &cfg.drones.worker;
    let bat_halt_rad = (w_stats.service_radius * 0.95).max(w_stats.body_radius + 32.0);
    let rem_halt_rad = w_stats.body_radius + 36.0;
    let supply_halt_rad = cfg.drones.supply.service_radius * 0.95;
    for (_, _, d, tf, h, (p, fl), sinv, wt, _, _, carried, _, (_, _, over_cap, _, _)) in
        workers_q.iter()
    {
        if carried.is_some()
            || over_cap
            || h.is_disabled(&cfg.health)
            || h.is_destroyed()
            || drone_is_offline(p, fl)
        {
            continue;
        }
        let wpos = tf.translation.truncate();
        if d.kind == DroneKind::Worker {
            match wt.state {
                WorkerBehavior::DeliveringBatteryToWorker(tgt) => {
                    if let Some(u) = snap.units.iter().find(|u| u.entity == tgt)
                        && u.kind == DroneKind::Transport
                        && wpos.distance(u.pos) <= bat_halt_rad
                    {
                        halted_for_service.insert(tgt);
                    }
                }
                WorkerBehavior::PickupFromDrone { source_drone, .. } => {
                    if let Some(u) = snap.units.iter().find(|u| u.entity == source_drone)
                        && u.kind == DroneKind::Transport
                        && wpos.distance(u.pos) <= rem_halt_rad
                    {
                        halted_for_service.insert(source_drone);
                    }
                }
                _ => {}
            }
        } else if d.kind == DroneKind::Supply
            && let WorkerBehavior::ResupplyingUnit(tgt) = wt.state
            && sinv.amount(ResourceKind::BatteryPack) >= 1.0
            && let Some(u) = snap.units.iter().find(|u| u.entity == tgt)
            && u.kind.category() == Some(DroneCategory::Worker)
            && u.power_frac < 0.65
            && wpos.distance(u.pos) <= supply_halt_rad
        {
            halted_for_service.insert(tgt);
        }
    }

    // 2. Step each worker drone
    for (
        w_entity,
        faction,
        drone,
        mut tf,
        health,
        (mut power, mut fuel),
        mut inv,
        mut task,
        mut moved,
        mut nav_path,
        carried,
        (
            transport_assign,
            miner_assign,
            recycling_assign,
            worker_focus,
            mut fluid_inv,
            mut troop_carrier,
            mut mounted_weapon,
            embarked,
            mut kin_opt,
        ),
        (has_rail_snapped, marked_decomm, over_cap, has_unlimited_supplies, has_unlimited_power),
    ) in workers_q.iter_mut()
    {
        let nav: &NavGrid = faction_nav
            .as_deref()
            .map_or(&*global_nav, |fnv| fnv.for_faction(*faction));
        if carried.is_some()
            || over_cap
            || health.is_disabled(&cfg.health)
            || health.is_destroyed()
            || drone_is_offline(power.as_deref(), fuel.as_deref())
        {
            // Keep an assigned offline Transport Drone snapped on its line so a Worker can
            // bring it a Battery Pack without knocking it off the rail.
            let keep_rail = drone.kind == DroneKind::Transport
                && transport_assign.is_some()
                && carried.is_none()
                && !health.is_disabled(&cfg.health)
                && !health.is_destroyed();
            if has_rail_snapped && !keep_rail {
                commands.entity(w_entity).try_remove::<RailSnapped>();
            }
            if let Some(st) = task.parked_at.take() {
                effects.push(DeferredEffect::UnparkFrom {
                    station: st,
                    worker: w_entity,
                });
            }
            if let Some(kin) = kin_opt.as_deref_mut() {
                let st = drone.kind.stats(&cfg);
                kin.decelerate_to_stop(st.speed, st.accel_time, dt);
            }
            continue;
        }

        // Clear stale carried unit handle if destroyed in transit
        if let Some(carried_u) = task.carrying_unit
            && !snap.units.iter().any(|u| u.entity == carried_u)
        {
            task.carrying_unit = None;
            if matches!(task.state, WorkerBehavior::DeliveringDisabledUnit { .. }) {
                task.state = WorkerBehavior::Idle;
            }
        }

        let faction = *faction;
        let kind = drone.kind;
        let stats = kind.stats(&cfg);
        let mut pos = tf.translation.truncate();
        let start_pos = pos;
        let base_speed = stats.speed
            * health.mobility_multiplier(&cfg.health)
            * if task.carrying_unit.is_some() {
                stats.carry_speed_mult.max(0.5)
            } else {
                1.0
            };
        let terrain_speed_mult = if kind.is_ground_unit() {
            global_nav.ground_speed_multiplier_at(pos, &cfg)
        } else {
            1.0
        };

        // Self-driving decommissioning: marked worker/support drones drop all assignments and
        // drive directly to an open Recycling Plant decommissioning bay (or queue outside if busy).
        if marked_decomm {
            if has_rail_snapped {
                commands.entity(w_entity).try_remove::<RailSnapped>();
            }
            if transport_assign.is_some() {
                commands
                    .entity(w_entity)
                    .try_remove::<TransportAssignment>();
            }
            if let Some(st) = task.parked_at.take() {
                effects.push(DeferredEffect::UnparkFrom {
                    station: st,
                    worker: w_entity,
                });
            }
            if let Some(carried_u) = task.carrying_unit.take() {
                effects.push(DeferredEffect::DropCarry {
                    unit: carried_u,
                    pos,
                });
            }
            task.state = WorkerBehavior::Idle;
            task.servicing_bg = None;
            task.last_resupply_pos = None;
            let friendly_rps: Vec<(Entity, Vec2, bool)> = snap
                .bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction && !b.has_demo && b.kind == BuildingKind::RecyclingPlant
                })
                .map(|b| (b.entity, b.pos, b.recycling_decommission_busy))
                .collect();
            if let Some((target, bay_open)) =
                pick_decommission_bay_target(w_entity, pos, &friendly_rps, &cfg)
            {
                let stop_dist = if bay_open { 8.0 } else { 18.0 };
                if pos.distance(target) > stop_dist {
                    pos = move_toward(
                        faction,
                        &territory,
                        nav,
                        &mut nav_path,
                        pos,
                        target,
                        base_speed * terrain_speed_mult,
                        dt,
                        &cfg,
                        stats.body_radius,
                    );
                    moved.moved = true;
                }
            }
            commit_worker_kinematics(
                w_entity,
                faction,
                kind,
                stats,
                start_pos,
                pos,
                false,
                base_speed * terrain_speed_mult,
                dt,
                nav,
                &territory,
                spatial.as_deref(),
                &cfg,
                &task.state,
                &mut nav_path,
                &mut moved,
                kin_opt.as_deref_mut(),
                &mut tf,
            );
            continue;
        }

        // Validate Transport Line assignment (max 1 transporter per line; clear if line is completely gone)
        let mut active_line_id: Option<u64> = None;
        let mut waiting_for_line_build = false;
        if kind == DroneKind::Transport
            && let Some(asgn) = transport_assign
        {
            let key = (faction, asgn.line_id);
            let line_exists = snap.lines.contains_key(&key);
            let line_pending = snap.pending_line_ids.contains(&key);
            if (!line_exists && !line_pending) || !claimed_lines.insert(key) {
                commands
                    .entity(w_entity)
                    .try_remove::<TransportAssignment>();
            } else if line_exists {
                active_line_id = Some(asgn.line_id);
            } else {
                waiting_for_line_build = true;
            }
        }

        // Handle rail-bound Transport Drone snapping & electrified-rail charging suppression
        let mut snapped_to_line = false;
        let mut on_powered_line = false;
        if let Some(lid) = active_line_id
            && let Some(line) = snap.lines.get(&(faction, lid))
        {
            let (proj_pt, _, dist) = project_onto_line(&line.tiles, pos, cfg.map.build_grid_size);
            if dist <= 14.0 {
                pos = proj_pt;
                snapped_to_line = true;
                on_powered_line =
                    cfg.buildings.transport_line.recharge_rate > 0.0 && line.power_eff > 0.05;
                // Assigned Transport Drones cannot leave their line to seek recharge
                if matches!(task.state, WorkerBehavior::SeekingRecharge(_)) {
                    task.state = WorkerBehavior::Idle;
                }
            }
        }
        if snapped_to_line && !has_rail_snapped {
            commands.entity(w_entity).try_insert(RailSnapped);
        } else if !snapped_to_line && has_rail_snapped {
            commands.entity(w_entity).try_remove::<RailSnapped>();
        }
        let speed = if snapped_to_line {
            base_speed
        } else {
            base_speed * terrain_speed_mult
        };
        let nominal_return_speed = if snapped_to_line || !kind.is_ground_unit() {
            base_speed
        } else {
            base_speed * cfg.terrain_speed.default_mult
        };

        // Worker-type drones must halt briefly while a Worker or Supply Drone services them in range
        if halted_for_service.contains(&w_entity) {
            if let Some(kin) = kin_opt.as_deref_mut() {
                kin.decelerate_to_stop(stats.speed, stats.accel_time, dt);
            }
            tf.translation.x = pos.x;
            tf.translation.y = pos.y;
            continue;
        }

        // Dynamic return-to-base power / fuel threshold.
        // - Worker-class drones use Battery Packs (and line-assigned Transport Drones cannot leave their line).
        // - Support drones (Repair, Supply, Hauler, Tanker) use Diesel and refuel at a FuelingStation bay.
        let base_thresh = if kind.uses_diesel() {
            cfg.power
                .worker_recharge_threshold
                .max(cfg.power.support_return_reserve_fraction)
        } else {
            cfg.power.worker_recharge_threshold
        };
        let preferred_fuel_bay = if kind.uses_diesel() {
            pick_fueling_station_bay(faction, pos, &snap.bldgs, &snap.claims, &cfg)
        } else {
            None
        };
        // Fallback for Tanker drones when no FuelingStation has Diesel (e.g. spawner mode):
        // refuel own Fuel tank directly from a friendly Diesel StorageTank.
        let fallback_diesel_tank = if kind == DroneKind::Tanker && preferred_fuel_bay.is_none() {
            snap.bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && b.kind == BuildingKind::StorageTank
                        && !b.has_demo
                        && b.fluid_amount_of(FluidKind::Diesel) >= 0.1
                })
                .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                .map(|b| (b.entity, b.pos))
        } else {
            None
        };
        let preferred_charger = if kind.uses_battery_packs() {
            pick_battery_source(faction, pos, &snap.bldgs, &snap.hubs, &cfg)
        } else {
            None
        };
        let refuel_dest_pos = preferred_fuel_bay
            .map(|(_, _, p)| p)
            .or_else(|| fallback_diesel_tank.map(|(_, p)| p))
            .or_else(|| preferred_charger.map(|(_, p, _)| p));
        let return_cost = refuel_dest_pos
            .map(|cp| {
                (pos.distance(cp) / nominal_return_speed.max(1.0))
                    * stats.move_power_drain
                    * cfg.power.return_power_safety_margin
            })
            .unwrap_or(0.0);
        let (energy_current, energy_max) = drone_energy(power.as_deref(), fuel.as_deref());
        // Cap dynamic return-cost threshold below the 0.95 "full" exit threshold used by
        // `SeekingRecharge` / `SeekingFuel` so a drone operating far from any battery/fuel source
        // on large maps cannot thrash `SeekingRecharge -> Idle -> Job` every tick at 100% charge.
        let effective_return_cost = return_cost.min(energy_max * 0.85);
        let bound_to_line = kind == DroneKind::Transport && active_line_id.is_some();
        let unlimited_energy = has_unlimited_supplies || has_unlimited_power;
        let needs_recharge = !unlimited_energy
            && !on_powered_line
            && !bound_to_line
            && energy_current <= (energy_max * base_thresh).max(effective_return_cost);

        let embarked_len = embarked.map_or(0, |e| e.len());
        if needs_recharge
            && !matches!(
                task.state,
                WorkerBehavior::SeekingRecharge(_)
                    | WorkerBehavior::SeekingFuel { .. }
                    | WorkerBehavior::Parked(_)
            )
            && task.carrying_unit.is_none()
            && embarked_len == 0
        {
            if let Some(st) = task.parked_at.take() {
                effects.push(DeferredEffect::UnparkFrom {
                    station: st,
                    worker: w_entity,
                });
            }
            if let Some((station, bay, _)) = preferred_fuel_bay {
                snap.claims.claim_fuel_bay(station, bay, w_entity);
                task.servicing_bg = None;
                task.last_resupply_pos = None;
                task.state = WorkerBehavior::SeekingFuel { station, bay };
            } else if let Some((tank_e, _)) = fallback_diesel_tank {
                task.servicing_bg = None;
                task.last_resupply_pos = None;
                task.state = WorkerBehavior::SeekingFuel {
                    station: tank_e,
                    bay: 0,
                };
            } else if let Some((ch, _, _)) = preferred_charger {
                task.servicing_bg = None;
                task.last_resupply_pos = None;
                task.state = WorkerBehavior::SeekingRecharge(ch);
            }
        }

        // Active Diesel refueling at a FuelingStation bay (or fallback Diesel StorageTank for Tankers)
        if let WorkerBehavior::SeekingFuel { station, bay } = task.state {
            if !kind.uses_diesel() || fuel.as_deref().is_none_or(|f| f.fraction() >= 0.95) {
                task.state = WorkerBehavior::Idle;
            } else if let Some(b) = snap.bldgs.iter().find(|b| {
                b.entity == station
                    && !b.has_demo
                    && b.fluid_amount_of(FluidKind::Diesel) >= 0.1
                    && (b.kind == BuildingKind::FuelingStation
                        || (kind == DroneKind::Tanker && b.kind == BuildingKind::StorageTank))
            }) {
                if b.kind == BuildingKind::FuelingStation {
                    let bay_idx = bay.min(BuildingKind::FUELING_BAY_COUNT - 1);
                    let bay_pos = BuildingKind::fueling_bay_slots(b.pos, &cfg)[bay_idx];
                    if pos.distance(bay_pos) > 8.0 {
                        pos = move_toward(
                            faction,
                            &territory,
                            nav,
                            &mut nav_path,
                            pos,
                            bay_pos,
                            speed,
                            dt,
                            &cfg,
                            stats.body_radius,
                        );
                        moved.moved = true;
                    }
                } else {
                    let shalf = b.kind.half_extents(&cfg);
                    if box_signed_distance(pos, b.pos, shalf) > stats.body_radius + 18.0 {
                        pos = move_toward(
                            faction,
                            &territory,
                            nav,
                            &mut nav_path,
                            pos,
                            b.pos,
                            speed,
                            dt,
                            &cfg,
                            stats.body_radius,
                        );
                        moved.moved = true;
                    } else if let Some(ref mut own_fuel) = fuel
                        && let Ok((
                            _,
                            _,
                            sbldg,
                            _,
                            _,
                            _,
                            _,
                            _,
                            demo,
                            ..,
                            (Some(mut sfluid), _, _, _, _, _),
                        )) = bldgs_q.get_mut(station)
                        && sbldg.kind == BuildingKind::StorageTank
                        && demo.is_none()
                    {
                        let rate = stats.service_rate.max(cfg.logistics.transfer_rate);
                        let need = (own_fuel.max - own_fuel.current).max(0.0);
                        let step = need.min(rate * dt);
                        let taken = sfluid.take(FluidKind::Diesel, step);
                        if taken > 0.0 {
                            own_fuel.current = (own_fuel.current + taken).min(own_fuel.max);
                        } else {
                            task.state = WorkerBehavior::Idle;
                        }
                    }
                }
                commit_worker_kinematics(
                    w_entity,
                    faction,
                    kind,
                    stats,
                    start_pos,
                    pos,
                    snapped_to_line,
                    speed,
                    dt,
                    nav,
                    &territory,
                    spatial.as_deref(),
                    &cfg,
                    &task.state,
                    &mut nav_path,
                    &mut moved,
                    kin_opt.as_deref_mut(),
                    &mut tf,
                );
                continue;
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }

        // Active battery-pack swap handling for Worker-class drones
        if let WorkerBehavior::SeekingRecharge(target) = task.state {
            if kind.uses_battery_packs()
                && let Some(ref mut p) = power
            {
                if p.fraction() >= 0.95 {
                    task.state = WorkerBehavior::Idle;
                } else if let Some((spos, shalf, is_box)) = snap.source_pos_and_shape(target) {
                    if !in_source_reach(pos, spos, shalf, is_box, stats.body_radius) {
                        pos = move_toward(
                            faction,
                            &territory,
                            nav,
                            &mut nav_path,
                            pos,
                            spos,
                            speed,
                            dt,
                            &cfg,
                            stats.body_radius,
                        );
                        moved.moved = true;
                    } else {
                        let taken = take_from_source(
                            target,
                            ResourceKind::BatteryPack,
                            1.0,
                            &mut bldgs_q,
                            &mut hubs_q,
                        );
                        if taken >= 0.99 {
                            p.current = p.max;
                        }
                        task.state = WorkerBehavior::Idle;
                    }
                    commit_worker_kinematics(
                        w_entity,
                        faction,
                        kind,
                        stats,
                        start_pos,
                        pos,
                        snapped_to_line,
                        speed,
                        dt,
                        nav,
                        &territory,
                        spatial.as_deref(),
                        &cfg,
                        &task.state,
                        &mut nav_path,
                        &mut moved,
                        kin_opt.as_deref_mut(),
                        &mut tf,
                    );
                    continue;
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }

        // Wait calmly if assigned to a Transport Line whose tiles are still under construction
        if waiting_for_line_build {
            if !matches!(task.state, WorkerBehavior::Idle) {
                task.state = WorkerBehavior::Idle;
            }
            if let Some(kin) = kin_opt.as_deref_mut() {
                kin.decelerate_to_stop(stats.speed, stats.accel_time, dt);
            }
            tf.translation.x = pos.x;
            tf.translation.y = pos.y;
            continue;
        }

        // Approach & snap to assigned Transport Line before taking/executing rail deliveries
        if let Some(lid) = active_line_id
            && !snapped_to_line
            && let Some(line) = snap.lines.get(&(faction, lid))
        {
            if let Some(st) = task.parked_at.take() {
                effects.push(DeferredEffect::UnparkFrom {
                    station: st,
                    worker: w_entity,
                });
            }
            if !matches!(task.state, WorkerBehavior::Idle) {
                task.state = WorkerBehavior::Idle;
            }
            let (proj_pt, _, _) = project_onto_line(&line.tiles, pos, cfg.map.build_grid_size);
            pos = move_toward(
                faction,
                &territory,
                nav,
                &mut nav_path,
                pos,
                proj_pt,
                speed,
                dt,
                &cfg,
                stats.body_radius,
            );
            moved.moved = true;
            commit_worker_kinematics(
                w_entity,
                faction,
                kind,
                stats,
                start_pos,
                pos,
                false,
                speed,
                dt,
                nav,
                &territory,
                spatial.as_deref(),
                &cfg,
                &task.state,
                &mut nav_path,
                &mut moved,
                kin_opt.as_deref_mut(),
                &mut tf,
            );
            if tf.translation.truncate().distance(proj_pt) <= 14.0 {
                tf.translation.x = proj_pt.x;
                tf.translation.y = proj_pt.y;
                if !has_rail_snapped {
                    commands.entity(w_entity).try_insert(RailSnapped);
                }
            }
            continue;
        }

        // Immediately interrupt a busy free-roaming worker-type drone when the player marks
        // cargo in its inventory for removal so it promptly drops off or jettisons the marked item.
        if matches!(
            kind,
            DroneKind::Worker | DroneKind::Constructor | DroneKind::Harvester | DroneKind::Miner
        ) && inv.has_any_removal_mark()
        {
            let has_marked_cargo = ResourceKind::ALL
                .iter()
                .any(|&rk| inv.is_marked_for_removal(rk) && inv.amount(rk) > 0.05);
            let already_clearing = match task.state {
                WorkerBehavior::TransportDeliver { resource, .. }
                | WorkerBehavior::JettisoningCargo { resource, .. } => {
                    inv.is_marked_for_removal(resource)
                }
                WorkerBehavior::Idle
                | WorkerBehavior::SeekingRecharge(_)
                | WorkerBehavior::SeekingFuel { .. } => true,
                _ => false,
            };
            if has_marked_cargo && !already_clearing {
                task.state = WorkerBehavior::Idle;
            }
        }

        // Job dispatch for idle / parked / returning-home workers
        if matches!(
            task.state,
            WorkerBehavior::Idle
                | WorkerBehavior::Parked(_)
                | WorkerBehavior::MovingToPark(_)
                | WorkerBehavior::ApcReturningToHub
        ) {
            let new_job = if let Some(lid) = active_line_id {
                snap.lines
                    .get(&(faction, lid))
                    .and_then(|line| pick_line_transport_job(faction, pos, &inv, line, &snap, &cfg))
            } else {
                dispatch_job_for_worker(
                    &mut commands,
                    w_entity,
                    faction,
                    kind,
                    pos,
                    speed,
                    stats.move_power_drain,
                    fuel.as_deref(),
                    &inv,
                    fluid_inv.as_deref(),
                    troop_carrier.as_deref(),
                    embarked_len,
                    mounted_weapon.as_deref(),
                    miner_assign.copied(),
                    recycling_assign.copied(),
                    worker_focus.copied().unwrap_or_default(),
                    task.servicing_bg,
                    task.last_resupply_pos,
                    &cfg,
                    &fog,
                    nav,
                    &territory,
                    &mut snap,
                )
            };
            if let Some(job) = new_job {
                if let Some(st) = task.parked_at.take() {
                    effects.push(DeferredEffect::UnparkFrom {
                        station: st,
                        worker: w_entity,
                    });
                }
                match &job {
                    WorkerBehavior::ResupplyingUnit(tgt) => {
                        if let Some(u) = snap.units.iter().find(|u| u.entity == *tgt) {
                            task.servicing_bg = u.battle_group;
                            task.last_resupply_pos = Some(u.pos);
                        }
                    }
                    _ => {
                        task.servicing_bg = None;
                        task.last_resupply_pos = None;
                    }
                }
                snap.record_new_booking(&job, &inv, fluid_inv.as_deref());
                task.state = job;
            } else if active_line_id.is_some() {
                // Stay snapped on the Transport Line when idle (never wander off to park)
                if let Some(kin) = kin_opt.as_deref_mut() {
                    kin.decelerate_to_stop(stats.speed, stats.accel_time, dt);
                }
                tf.translation.x = pos.x;
                tf.translation.y = pos.y;
                continue;
            } else if matches!(task.state, WorkerBehavior::ApcReturningToHub) {
                // Continue returning to the Hub's general staging area unless a new job preempted us
                task.servicing_bg = None;
                task.last_resupply_pos = None;
            } else {
                task.servicing_bg = None;
                task.last_resupply_pos = None;
                step_idle_parking(
                    w_entity,
                    faction,
                    kind,
                    stats.body_radius,
                    speed,
                    dt,
                    &cfg,
                    nav,
                    &territory,
                    &snap,
                    &mut pos,
                    &mut task,
                    &mut moved,
                    &mut nav_path,
                    &mut effects,
                );
                commit_worker_kinematics(
                    w_entity,
                    faction,
                    kind,
                    stats,
                    start_pos,
                    pos,
                    snapped_to_line,
                    speed,
                    dt,
                    nav,
                    &territory,
                    spatial.as_deref(),
                    &cfg,
                    &task.state,
                    &mut nav_path,
                    &mut moved,
                    kin_opt.as_deref_mut(),
                    &mut tf,
                );
                continue;
            }
        }

        // Execute active behavior
        let assigned_line = active_line_id.and_then(|lid| snap.lines.get(&(faction, lid)));
        let ctx = WorkerExecCtx {
            entity: w_entity,
            faction,
            kind,
            stats,
            speed,
            dt,
            xfer_budget,
            cfg: &cfg,
            nav,
            territory: &territory,
            snap: &snap,
            assigned_line,
            assigned_recycling: recycling_assign.map(|r| r.plant),
        };
        execute_worker_behavior(
            &ctx,
            &mut pos,
            &health,
            power.as_deref_mut(),
            fuel.as_deref_mut(),
            &mut inv,
            fluid_inv.as_deref_mut(),
            troop_carrier.as_deref_mut(),
            mounted_weapon.as_deref_mut(),
            embarked,
            &mut task,
            &mut moved,
            &mut nav_path,
            &mut ore_q,
            &mut scrap_q,
            &mut forest_q,
            &mut piles_q,
            &mut sites_q,
            &mut bldgs_q,
            &mut hubs_q,
            &mut effects,
            &mut picked_up_this_tick,
        );

        commit_worker_kinematics(
            w_entity,
            faction,
            kind,
            stats,
            start_pos,
            pos,
            snapped_to_line,
            speed,
            dt,
            nav,
            &territory,
            spatial.as_deref(),
            &cfg,
            &task.state,
            &mut nav_path,
            &mut moved,
            kin_opt.as_deref_mut(),
            &mut tf,
        );
    }

    // 3. Apply deferred cross-entity effects cleanly
    apply_deferred_effects(
        effects,
        &cfg,
        &mut commands,
        &mut bldgs_q,
        &mut combat_q,
        &mut workers_q,
        &mut aerial_q,
        &mut piles_q,
        &forest_q,
    );
}

#[allow(clippy::too_many_arguments)]
fn commit_worker_kinematics(
    entity: Entity,
    faction: Faction,
    kind: DroneKind,
    stats: &DroneStats,
    start_pos: Vec2,
    desired_pos: Vec2,
    snapped_to_line: bool,
    max_speed: f32,
    dt: f32,
    nav: &NavGrid,
    territory: &TerritoryState,
    spatial: Option<&SpatialIndex>,
    cfg: &GameConfig,
    behavior: &WorkerBehavior,
    nav_path: &mut NavPath,
    moved: &mut MovementFlag,
    kin_opt: Option<&mut UnitKinematics>,
    tf: &mut Transform,
) {
    if snapped_to_line {
        tf.translation.x = desired_pos.x;
        tf.translation.y = desired_pos.y;
        if let Some(kin) = kin_opt {
            let delta = desired_pos - start_pos;
            if delta.length_squared() > 0.0001 && dt > 0.0 {
                let vel = delta / dt;
                kin.velocity = vel;
                kin.forward_speed = vel.length();
                kin.facing = vel.y.atan2(vel.x);
                tf.rotation = Quat::from_rotation_z(kin.facing);
            } else {
                kin.decelerate_to_stop(stats.speed, stats.accel_time, dt);
            }
        }
        return;
    }

    let delta = desired_pos - start_pos;
    if !moved.moved || delta.length_squared() <= 0.0001 {
        if let Some(kin) = kin_opt {
            kin.decelerate_to_stop(stats.speed, stats.accel_time, dt);
        }
        tf.translation.x = desired_pos.x;
        tf.translation.y = desired_pos.y;
        return;
    }

    let Some(kin) = kin_opt else {
        tf.translation.x = desired_pos.x;
        tf.translation.y = desired_pos.y;
        return;
    };
    let Some(prop) = kind.propulsion() else {
        tf.translation.x = desired_pos.x;
        tf.translation.y = desired_pos.y;
        return;
    };

    let desired_dir = delta.normalize_or_zero();
    let goal = nav_path.goal.unwrap_or(desired_pos);
    let dist_to_goal = start_pos.distance(goal);
    let dist_stop = if nav_path.waypoints.len() <= 1 && nav_path.macro_portals.is_empty() {
        dist_to_goal.max(delta.length())
    } else {
        9999.0
    };
    let ignore_entity = match behavior {
        WorkerBehavior::FetchingDisabledUnit(u)
        | WorkerBehavior::RepairingTarget(u)
        | WorkerBehavior::ResupplyingUnit(u)
        | WorkerBehavior::RefuelingUnit(u)
        | WorkerBehavior::DeliveringBatteryToWorker(u)
        | WorkerBehavior::PickupFromDrone {
            source_drone: u, ..
        } => Some(*u),
        _ => None,
    };
    let already_in_enemy = is_in_enemy_territory(faction, start_pos, territory);
    let is_forb = |p: Vec2| !already_in_enemy && is_in_enemy_territory(faction, p, territory);

    let (avoid_dir, avoid_scale) = if let Some(sp) = spatial {
        compute_unit_avoidance(
            &AvoidanceQuery {
                self_entity: entity,
                pos: start_pos,
                body_radius: stats.body_radius,
                mass: stats.mass,
                desired_dir,
                desired_speed: max_speed,
                goal,
                ignore_entity,
                ignore_same_bg: None,
                nav,
                spatial: sp,
            },
            &is_forb,
        )
    } else {
        (desired_dir, 1.0)
    };

    if desired_dir.length_squared() > 0.001
        && (avoid_dir.dot(desired_dir) < 0.98 || avoid_scale < 0.99)
    {
        nav_path.sidestep_timer = 0.0;
    }

    let (next, is_pivoting) = step_ground_kinematics(
        prop,
        kin,
        start_pos,
        avoid_dir,
        max_speed * avoid_scale,
        dist_stop,
        stats,
        dt,
        nav,
        &is_forb,
        cfg,
    );
    if is_pivoting || next.distance_squared(start_pos) > 0.0001 {
        nav_path.stuck_timer = 0.0;
    }
    tf.translation.x = next.x;
    tf.translation.y = next.y;
    tf.rotation = Quat::from_rotation_z(kin.facing);
    moved.moved = next.distance_squared(start_pos) > 0.0001 || is_pivoting;
}

#[allow(clippy::too_many_arguments)]
fn capture_world_snapshot(
    cfg: &GameConfig,
    bgs: &BattleGroupsState,
    ore_q: &OreQuery,
    scrap_q: &ScrapQuery,
    forest_q: &ForestQuery,
    piles_q: &PileQuery,
    sites_q: &SiteQuery,
    bldgs_q: &mut BuildingQuery,
    hubs_q: &HubQuery,
    combat_q: &CombatQuery,
    workers_q: &WorkerQuery,
    aerial_q: &AerialLogisticsQuery,
) -> WorldSnapshot {
    let mut bldgs: Vec<BuildingSnap> = Vec::new();
    let mut raw_line_tiles: Vec<(Faction, u64, usize, Vec2, f32)> = Vec::new();
    for (
        e,
        f,
        b,
        tf,
        br,
        h,
        ps,
        inv,
        demo,
        park,
        paused,
        factory_state,
        line_tile,
        (
            fluid_storage,
            tank_state,
            refinery_state,
            chemical_state,
            recycling_state,
            drone_center_state,
        ),
    ) in bldgs_q.iter_mut()
    {
        if h.is_destroyed() {
            continue;
        }
        if b.kind == BuildingKind::TransportLine
            && let Some(tile) = line_tile
        {
            raw_line_tiles.push((
                *f,
                tile.line_id,
                tile.order,
                tf.translation.truncate(),
                ps.efficiency,
            ));
        }
        let stats = b.kind.stats(cfg);
        let (parking_free, parking_allowed) = if let Some(mut p) = park {
            p.parked.retain(|pe| workers_q.get(*pe).is_ok());
            (p.parked.len() < stats.parking_capacity, p.allowed.clone())
        } else {
            (false, None)
        };
        bldgs.push(build_building_snap(
            e,
            *f,
            b.kind,
            tf.translation.truncate(),
            br.0,
            &h,
            ps,
            &inv,
            demo.as_deref(),
            paused.is_some_and(|p| p.0),
            factory_state,
            chemical_state.as_deref(),
            fluid_storage.as_deref(),
            tank_state,
            refinery_state.as_deref(),
            recycling_state,
            drone_center_state,
            parking_free,
            parking_allowed,
            cfg,
        ));
    }

    let mut hubs: Vec<HubSnap> = Vec::new();
    for (e, f, tf, hstate, hpaused, inv) in hubs_q.iter() {
        if hstate.mode == HubMode::Building {
            let queued_metal_needed: f32 = hstate
                .build_queue
                .iter()
                .map(|k| k.stats(cfg).metal_cost)
                .fold(0.0_f32, |a, b| a + b);
            let queued_battery_needed: f32 = hstate
                .build_queue
                .iter()
                .map(|k| k.stats(cfg).battery_pack_cost)
                .fold(0.0_f32, |a, b| a + b);
            let mut rejected_resources = Vec::new();
            for &rk in &ResourceKind::ALL {
                if inv.is_marked_for_removal(rk) {
                    let amt = inv.amount(rk);
                    if amt > 0.05 {
                        rejected_resources.push((rk, amt));
                    }
                }
            }
            let hub_half = hub_half_extents(cfg);
            hubs.push(HubSnap {
                entity: e,
                faction: *f,
                pos: tf.translation.truncate(),
                radius: hub_half.x.max(hub_half.y),
                half_extents: hub_half,
                metal: inv.amount(ResourceKind::Metal),
                metal_incoming: 0.0,
                metal_outgoing: 0.0,
                free_space: inv.general_free_space(),
                battery_free_space: inv.free_space_for(ResourceKind::BatteryPack),
                queued_metal_needed,
                queued_battery_needed,
                battery_incoming: 0.0,
                battery_outgoing: 0.0,
                removal_marks: inv.removal_marks,
                transporter_serviced_out: ResourceMask::EMPTY,
                transporter_serviced_in: ResourceMask::EMPTY,
                rejected_resources,
                is_paused: hpaused.0,
                amounts: inv.amounts_array(),
            });
        }
    }

    let mut pending_line_ids: HashSet<(Faction, u64)> = HashSet::new();
    let mut sites: Vec<SiteSnap> = sites_q
        .iter()
        .map(|(e, f, tf, _br, site, half_opt, line_tile, _)| {
            if !site.cancelled
                && site.kind == BuildingKind::TransportLine
                && let Some(tile) = line_tile
            {
                pending_line_ids.insert((*f, tile.line_id));
            }
            SiteSnap {
                entity: e,
                faction: *f,
                kind: site.kind,
                pos: tf.translation.truncate(),
                half_extents: half_opt
                    .map(|h| h.0)
                    .unwrap_or_else(|| site.kind.half_extents(cfg)),
                queue_order: site.queue_order,
                cancelled: site.cancelled,
                metal_delivered: site.metal_delivered,
                metal_outgoing: 0.0,
                metal_needed: if site.cancelled {
                    0.0
                } else {
                    (site.metal_required - site.metal_delivered).max(0.0)
                },
                metal_incoming: 0.0,
                copper_wire_delivered: site.copper_wire_delivered,
                copper_wire_outgoing: 0.0,
                copper_wire_needed: if site.cancelled {
                    0.0
                } else {
                    (site.copper_wire_required - site.copper_wire_delivered).max(0.0)
                },
                copper_wire_incoming: 0.0,
            }
        })
        .collect();
    sites.sort_by_key(|s| s.queue_order);

    let mut node_patches: HashMap<Entity, (NodePatchKind, u32)> = HashMap::new();
    let mut ores: Vec<OreSnap> = Vec::new();
    for (e, tf, o) in ore_q.iter() {
        node_patches.insert(e, (NodePatchKind::Ore, o.patch_id));
        if o.remaining > 0.05 {
            ores.push(OreSnap {
                entity: e,
                pos: tf.translation.truncate(),
                remaining: o.remaining,
                patch_id: o.patch_id,
            });
        }
    }

    let mut scraps: Vec<ScrapSnap> = Vec::new();
    for (e, tf, s) in scrap_q.iter() {
        node_patches.insert(e, (NodePatchKind::Scrap, s.patch_id));
        if s.remaining > 0.05 {
            scraps.push(ScrapSnap {
                entity: e,
                pos: tf.translation.truncate(),
                remaining: s.remaining,
                patch_id: s.patch_id,
            });
        }
    }

    let mut forests: Vec<ForestSnap> = Vec::new();
    for (e, tf, f) in forest_q.iter() {
        node_patches.insert(e, (NodePatchKind::Forest, f.patch_id));
        if f.remaining > 0.05 {
            forests.push(ForestSnap {
                entity: e,
                pos: tf.translation.truncate(),
                remaining: f.remaining,
                patch_id: f.patch_id,
            });
        }
    }

    let mut piles: Vec<PileSnap> = Vec::new();
    for (e, tf, br, p) in piles_q.iter() {
        if p.amount > 0.05 {
            piles.push(PileSnap {
                entity: e,
                amounts: p.amounts,
                pos: tf.translation.truncate(),
                radius: br.0,
                cell: p.cell,
            });
        }
    }

    let mut units: Vec<UnitSnap> = Vec::new();
    let mut commander_positions: HashMap<Entity, Vec2> = HashMap::new();
    for (
        e,
        f,
        d,
        tf,
        h,
        (p, fl),
        c,
        moved,
        carried,
        (marked_decomm, over_cap, bg_mem, is_embarked),
    ) in combat_q.iter()
    {
        if !h.is_destroyed() {
            let upos = tf.translation.truncate();
            if d.kind == DroneKind::Commander {
                commander_positions.insert(e, upos);
            }
            if is_embarked {
                continue;
            }
            let (cur, max) = drone_energy(p, fl);
            units.push(UnitSnap {
                entity: e,
                faction: *f,
                kind: d.kind,
                pos: upos,
                health_frac: h.fraction(),
                health_tier: h.tier(&cfg.health),
                power_frac: drone_energy_fraction(p, fl),
                power_current: cur,
                power_max: max,
                is_carried: carried.is_some(),
                is_moving: moved.is_moving(),
                is_rail_snapped: false,
                is_airborne: false,
                marked_for_decommission: marked_decomm,
                is_offline: drone_is_offline(p, fl) || over_cap,
                over_cap_disabled: over_cap,
                marked_removal_cargo: Vec::new(),
                ammo_kind: Some(c.ammo_kind),
                ammo_frac: c.ammo_fraction(),
                ammo_current: c.ammo,
                ammo_max: c.max_ammo,
                ready_to_deploy: c.ready_to_deploy,
                battle_group: bg_mem.map(|m| m.group_id),
                awaiting_apc_pickup: c.awaiting_apc_pickup,
            });
        }
    }
    let mut bg_delivery_anchors: HashMap<(Faction, u32), Vec2> = HashMap::new();
    let mut bg_hold_cells: HashMap<(Faction, u32), Vec<(usize, usize)>> = HashMap::new();
    for faction in [Faction::Blue, Faction::Red] {
        for g in bgs.groups(faction) {
            let active_cells: &[(usize, usize)] = match g.stance {
                MovementStance::Hold => &g.hold_sector_line,
                MovementStance::Retreat => &g.retreat_sector_line,
            };
            if !active_cells.is_empty() {
                bg_hold_cells.insert((faction, g.id), active_cells.to_vec());
            }
            let anchor = g
                .commander_entity
                .and_then(|ce| commander_positions.get(&ce).copied())
                .or(g.commander_pos)
                .or_else(|| {
                    if !active_cells.is_empty() {
                        let sum = active_cells
                            .iter()
                            .fold(Vec2::ZERO, |acc, &cell| acc + sector_cell_center(cell, cfg));
                        Some(sum / active_cells.len() as f32)
                    } else {
                        None
                    }
                });
            if let Some(pos) = anchor {
                bg_delivery_anchors.insert((faction, g.id), pos);
            }
        }
    }
    let mut assigned_line_drones: Vec<(Faction, u64, Vec2, ResourceMask)> = Vec::new();
    for (
        e,
        f,
        d,
        tf,
        h,
        (p, fl),
        winv,
        _,
        moved,
        _,
        carried,
        (t_asgn, _, _, _, _, _, mw_opt, _, _),
        (has_rail, marked_decomm, over_cap, _, _),
    ) in workers_q.iter()
    {
        if !h.is_destroyed() {
            if d.kind == DroneKind::Transport
                && let Some(a) = t_asgn
            {
                assigned_line_drones.push((
                    *f,
                    a.line_id,
                    tf.translation.truncate(),
                    winv.effective_allowed_mask(),
                ));
            }
            let mut marked_removal_cargo = Vec::new();
            if d.kind == DroneKind::Transport && winv.has_any_removal_mark() {
                for &rk in &ResourceKind::ALL {
                    if winv.is_marked_for_removal(rk) {
                        let amt = winv.amount(rk);
                        if amt > 0.05 {
                            marked_removal_cargo.push((rk, amt));
                        }
                    }
                }
            }
            let (cur, max) = drone_energy(p, fl);
            units.push(UnitSnap {
                entity: e,
                faction: *f,
                kind: d.kind,
                pos: tf.translation.truncate(),
                health_frac: h.fraction(),
                health_tier: h.tier(&cfg.health),
                power_frac: drone_energy_fraction(p, fl),
                power_current: cur,
                power_max: max,
                is_carried: carried.is_some(),
                is_moving: moved.is_moving(),
                is_rail_snapped: has_rail,
                is_airborne: false,
                marked_for_decommission: marked_decomm,
                is_offline: drone_is_offline(p, fl) || over_cap,
                over_cap_disabled: over_cap,
                marked_removal_cargo,
                ammo_kind: mw_opt.map(|mw| mw.ammo_kind),
                ammo_frac: mw_opt.map_or(1.0, |mw| mw.ammo_fraction()),
                ammo_current: mw_opt.map_or(0.0, |mw| mw.ammo),
                ammo_max: mw_opt.map_or(0.0, |mw| mw.max_ammo),
                ready_to_deploy: true,
                battle_group: None,
                awaiting_apc_pickup: false,
            });
        }
    }
    for (e, f, d, tf, h, p, af, moved, carried, (marked_decomm, over_cap)) in aerial_q.iter() {
        if !h.is_destroyed() {
            let (cur, max) = drone_energy(p, None);
            units.push(UnitSnap {
                entity: e,
                faction: *f,
                kind: d.kind,
                pos: tf.translation.truncate(),
                health_frac: h.fraction(),
                health_tier: h.tier(&cfg.health),
                power_frac: drone_energy_fraction(p, None),
                power_current: cur,
                power_max: max,
                is_carried: carried.is_some(),
                is_moving: moved.is_moving(),
                is_rail_snapped: false,
                is_airborne: af.is_airborne(),
                marked_for_decommission: marked_decomm,
                is_offline: drone_is_offline(p, None) || over_cap,
                over_cap_disabled: over_cap,
                marked_removal_cargo: Vec::new(),
                ammo_kind: None,
                ammo_frac: 1.0,
                ammo_current: 0.0,
                ammo_max: 0.0,
                ready_to_deploy: true,
                battle_group: None,
                awaiting_apc_pickup: false,
            });
        }
    }

    let mut claims = ClaimSets::default();
    let mut decomm_deliver_targets: HashSet<Entity> = HashSet::new();
    let mut in_flight_to_dest: HashMap<(Entity, ResourceKind), f32> = HashMap::new();
    let mut in_flight_from_src: HashMap<(Entity, ResourceKind), f32> = HashMap::new();
    let mut in_flight_fluid_to_dest: HashMap<(Entity, FluidKind), f32> = HashMap::new();
    let mut in_flight_fluid_from_src: HashMap<(Entity, FluidKind), f32> = HashMap::new();
    for (
        we,
        f,
        _,
        _,
        wh,
        (wp, wfl),
        winv,
        wt,
        _,
        _,
        carried,
        (_, _, _, _, wfluid, wcarrier, _, wembarked, _),
        (_, _, w_over, _, _),
    ) in workers_q.iter()
    {
        match wt.state {
            WorkerBehavior::SortingScrap { plant, slot } => {
                if carried.is_none()
                    && !w_over
                    && !wh.is_destroyed()
                    && !wh.is_disabled(&cfg.health)
                    && !drone_is_offline(wp, wfl)
                {
                    claims.claim_recycling_slot(plant, slot, we);
                }
            }
            WorkerBehavior::HarvestingScrap(_)
            | WorkerBehavior::Mining(_)
            | WorkerBehavior::DepositingScrap(_)
            | WorkerBehavior::DepositingOre(_) => {
                *claims.harvest_workers.entry(*f).or_insert(0) += 1;
            }
            WorkerBehavior::HarvestingWood(_) | WorkerBehavior::DepositingWood(_) => {
                *claims.harvest_workers.entry(*f).or_insert(0) += 1;
                *claims.wood_workers.entry(*f).or_insert(0) += 1;
            }
            WorkerBehavior::Demolishing(_) => {
                *claims.build_workers.entry(*f).or_insert(0) += 1;
            }
            WorkerBehavior::FetchingDisabledUnit(u) => {
                claims.haul.insert(u);
            }
            WorkerBehavior::DeliveringDisabledUnit { unit: u, station } => {
                claims.haul.insert(u);
                decomm_deliver_targets.insert(station);
            }
            WorkerBehavior::SeekingFuel { station, bay } => {
                if carried.is_none()
                    && !wh.is_destroyed()
                    && !wh.is_disabled(&cfg.health)
                    && !drone_is_offline(wp, wfl)
                {
                    claims.claim_fuel_bay(station, bay, we);
                }
            }
            WorkerBehavior::TankerLoadFieldDiesel { source, target } => {
                claims.refuel.insert(target);
                let free = wfluid
                    .map(|fl| fl.free_space_for(FluidKind::Diesel))
                    .unwrap_or(0.0);
                if free > 0.01 {
                    *in_flight_fluid_from_src
                        .entry((source, FluidKind::Diesel))
                        .or_insert(0.0) += free;
                }
            }
            WorkerBehavior::RefuelingUnit(u) => {
                claims.refuel.insert(u);
            }
            WorkerBehavior::RepairingTarget(u) => {
                claims.repair.insert(u);
            }
            WorkerBehavior::ResupplyingUnit(u) => {
                claims.supply.insert(u);
                claims.worker_battery.insert(u);
            }
            WorkerBehavior::FetchingBatteryForWorker { source, target } => {
                claims.worker_battery.insert(target);
                claims.supply.insert(target);
                *in_flight_from_src
                    .entry((source, ResourceKind::BatteryPack))
                    .or_insert(0.0) += 1.0;
            }
            WorkerBehavior::DeliveringBatteryToWorker(u) => {
                claims.worker_battery.insert(u);
                claims.supply.insert(u);
            }
            WorkerBehavior::PickupFromDrone {
                source_drone,
                dest,
                resource,
                amount,
            } => {
                claims.drone_removal.insert(source_drone);
                *in_flight_to_dest.entry((dest, resource)).or_insert(0.0) +=
                    amount + winv.amount(resource);
            }
            WorkerBehavior::FetchingMetalForBuild { source, site } => {
                *claims.build_workers.entry(*f).or_insert(0) += 1;
                let site_snap = sites.iter().find(|s| s.entity == site);
                let site_w_need = site_snap.map(|s| s.copper_wire_needed).unwrap_or(0.0);
                let site_m_need = site_snap.map(|s| s.metal_needed).unwrap_or(0.0);
                let src_wire = bldgs
                    .iter()
                    .find(|b| b.entity == source)
                    .map(|b| b.amount(ResourceKind::CopperWire))
                    .or_else(|| {
                        hubs.iter()
                            .find(|h| h.entity == source)
                            .map(|h| h.amount(ResourceKind::CopperWire))
                    })
                    .unwrap_or(0.0);
                let free = winv.free_space();
                let m_take = if site_w_need > 0.01 {
                    free.min((site_m_need - winv.amount(ResourceKind::Metal)).max(0.0))
                } else {
                    free
                };
                *in_flight_to_dest
                    .entry((site, ResourceKind::Metal))
                    .or_insert(0.0) += winv.amount(ResourceKind::Metal) + m_take;
                *in_flight_from_src
                    .entry((source, ResourceKind::Metal))
                    .or_insert(0.0) += m_take;
                let rem_free = (free - m_take).max(0.0);
                if site_w_need > 0.01 && src_wire >= 0.5 && rem_free > 0.1 {
                    let w_take = rem_free
                        .min((site_w_need - winv.amount(ResourceKind::CopperWire)).max(0.0))
                        .min(src_wire);
                    *in_flight_to_dest
                        .entry((site, ResourceKind::CopperWire))
                        .or_insert(0.0) += winv.amount(ResourceKind::CopperWire) + w_take;
                    *in_flight_from_src
                        .entry((source, ResourceKind::CopperWire))
                        .or_insert(0.0) += w_take;
                }
            }
            WorkerBehavior::FetchingCopperWireForBuild { source, site } => {
                *claims.build_workers.entry(*f).or_insert(0) += 1;
                let expected = winv.amount(ResourceKind::CopperWire) + winv.free_space();
                *in_flight_to_dest
                    .entry((site, ResourceKind::CopperWire))
                    .or_insert(0.0) += expected;
                *in_flight_from_src
                    .entry((source, ResourceKind::CopperWire))
                    .or_insert(0.0) += winv.free_space();
            }
            WorkerBehavior::BuildingSite(site) => {
                *claims.build_workers.entry(*f).or_insert(0) += 1;
                let carry_m = winv.amount(ResourceKind::Metal);
                if carry_m > 0.01 {
                    *in_flight_to_dest
                        .entry((site, ResourceKind::Metal))
                        .or_insert(0.0) += carry_m;
                }
                let carry_w = winv.amount(ResourceKind::CopperWire);
                if carry_w > 0.01 {
                    *in_flight_to_dest
                        .entry((site, ResourceKind::CopperWire))
                        .or_insert(0.0) += carry_w;
                }
            }
            WorkerBehavior::TransportPickup {
                source,
                dest,
                resource,
                amount,
            } => {
                let already_loaded = winv.amount(resource);
                *in_flight_to_dest.entry((dest, resource)).or_insert(0.0) +=
                    amount + already_loaded;
                *in_flight_from_src.entry((source, resource)).or_insert(0.0) += amount;
            }
            WorkerBehavior::TransportDeliver { dest, resource } => {
                *in_flight_to_dest.entry((dest, resource)).or_insert(0.0) += winv.amount(resource);
            }
            WorkerBehavior::TankerPickup {
                source,
                dest,
                fluid,
                amount,
            } => {
                let already = wfluid.map(|fl| fl.amount_of(fluid)).unwrap_or(0.0);
                *in_flight_fluid_to_dest.entry((dest, fluid)).or_insert(0.0) += amount + already;
                *in_flight_fluid_from_src
                    .entry((source, fluid))
                    .or_insert(0.0) += amount;
            }
            WorkerBehavior::TankerDeliver { dest, fluid } => {
                let carried_fl = wfluid.map(|fl| fl.amount_of(fluid)).unwrap_or(0.0);
                if carried_fl > 0.01 {
                    *in_flight_fluid_to_dest.entry((dest, fluid)).or_insert(0.0) += carried_fl;
                }
            }
            WorkerBehavior::ApcLoading { bg_id, .. }
                if carried.is_none()
                    && !w_over
                    && !wh.is_destroyed()
                    && !wh.is_disabled(&cfg.health)
                    && !drone_is_offline(wp, wfl) =>
            {
                let cap = wcarrier
                    .map(|tc| tc.capacity)
                    .unwrap_or(cfg.drones.apc.troop_capacity);
                let used = wembarked.map_or(0, |e| e.len());
                *claims.apc_loading_capacity.entry((*f, bg_id)).or_insert(0) +=
                    cap.saturating_sub(used);
            }
            _ => {}
        }
    }

    // Mark RecyclingPlants that need at least 1 active Worker/Harvester for decommissioning:
    // either actively dismantling, having a Hauler delivering to them, or having a marked friendly
    // / disabled enemy drone waiting inside or right outside their 2x2 decommissioning bay.
    let decomm_watch_r = cfg.map.build_grid_size.max(8.0) * 2.5;
    for b in &mut bldgs {
        if b.kind != BuildingKind::RecyclingPlant || b.has_demo {
            continue;
        }
        if b.recycling_decommission_busy || decomm_deliver_targets.contains(&b.entity) {
            b.recycling_decommission_needed = true;
            continue;
        }
        let (bay_center, _) = BuildingKind::recycling_decommission_bay(b.pos, cfg);
        let waiting = units.iter().any(|u| {
            !u.is_carried
                && u.kind != DroneKind::Hub
                && ((u.faction == b.faction && u.marked_for_decommission)
                    || (u.faction != b.faction && u.health_tier == DamageTier::Heavy))
                && u.pos.distance(bay_center) <= decomm_watch_r
        });
        if waiting {
            b.recycling_decommission_needed = true;
        }
    }

    apply_in_flight_reservations(
        &mut bldgs,
        &mut hubs,
        &mut sites,
        &mut piles,
        &in_flight_to_dest,
        &in_flight_from_src,
        &in_flight_fluid_to_dest,
        &in_flight_fluid_from_src,
    );

    let lines = build_transport_line_snaps(&raw_line_tiles, &bldgs, &hubs, &sites, cfg);

    // Mark per-resource directional masks on every building & Hub connected to a Transport Line
    // that has an assigned Transport Drone, so generalist Workers stay off (entity, resource, dir)
    // flows actually served by the line while remaining free to move unserviced resources.
    apply_transporter_service_masks(
        &lines,
        &assigned_line_drones,
        &mut bldgs,
        &mut hubs,
        &sites,
        cfg,
    );

    // If a line-assigned Transport Drone can drop a marked resource off at a connected building
    // on its own line, let it handle delivery itself instead of summoning a Worker.
    let transport_lines_by_drone: HashMap<Entity, (Faction, u64)> = workers_q
        .iter()
        .filter_map(
            |(e, f, d, _, _, _, _, _, _, _, _, (t_asgn, _, _, _, _, _, _, _, _), _)| {
                if d.kind == DroneKind::Transport {
                    t_asgn.map(|a| (e, (*f, a.line_id)))
                } else {
                    None
                }
            },
        )
        .collect();
    for u in &mut units {
        if u.kind != DroneKind::Transport || u.marked_removal_cargo.is_empty() {
            continue;
        }
        let Some(key) = transport_lines_by_drone.get(&u.entity) else {
            continue;
        };
        let Some(line) = lines.get(key) else {
            continue;
        };
        u.marked_removal_cargo.retain(|&(res, _)| {
            let line_can_receive = line.connections.keys().any(|&ce| {
                bldgs
                    .iter()
                    .find(|b| b.entity == ce)
                    .is_some_and(|b| b.accepts_as_input(res, 0.5))
                    || hubs.iter().find(|h| h.entity == ce).is_some_and(|h| {
                        matches!(res, ResourceKind::Metal | ResourceKind::BatteryPack)
                            && h.free_space_for(res) >= 0.5
                    })
            });
            !line_can_receive
        });
    }

    WorldSnapshot {
        bldgs,
        hubs,
        sites,
        lines,
        pending_line_ids,
        ores,
        scraps,
        forests,
        piles,
        node_patches,
        units,
        bg_delivery_anchors,
        bg_hold_cells,
        claims,
    }
}

#[allow(clippy::too_many_arguments)]
fn dispatch_job_for_worker(
    commands: &mut Commands,
    w_entity: Entity,
    faction: Faction,
    kind: DroneKind,
    pos: Vec2,
    _speed: f32,
    _move_power_drain: f32,
    fuel: Option<&Fuel>,
    inv: &Inventory,
    fluid_inv: Option<&FluidStorage>,
    troop_carrier: Option<&TroopCarrier>,
    embarked_len: usize,
    mounted_weapon: Option<&MountedWeapon>,
    miner_assign: Option<MinerAssignment>,
    recycling_assign: Option<RecyclingAssignment>,
    worker_focus: WorkerFocus,
    servicing_bg: Option<u32>,
    last_resupply_pos: Option<Vec2>,
    cfg: &GameConfig,
    fog: &FogOfWar,
    nav: &NavGrid,
    territory: &TerritoryState,
    snap: &mut WorldSnapshot,
) -> Option<WorkerBehavior> {
    // Free-roaming drones self-drop (or jettison onto an unoccupied adjacent tile) any items
    // in their own inventory manually marked for removal.
    if matches!(
        kind,
        DroneKind::Worker | DroneKind::Constructor | DroneKind::Harvester | DroneKind::Miner
    ) && let Some(job) = pick_self_removal_delivery(
        faction,
        pos,
        inv,
        &snap.bldgs,
        &snap.hubs,
        &snap.sites,
        &snap.ores,
        &snap.scraps,
        &snap.forests,
        &snap.piles,
        nav,
        cfg,
    ) {
        return Some(job);
    }

    // Validate manual Recycling Plant assignment (clear if plant was destroyed or queued for demolition)
    let valid_recycling = recycling_assign.and_then(|r| {
        let valid = snap.bldgs.iter().any(|b| {
            b.entity == r.plant
                && b.faction == faction
                && b.kind == BuildingKind::RecyclingPlant
                && !b.has_demo
        });
        if valid {
            Some(r.plant)
        } else {
            commands
                .entity(w_entity)
                .try_remove::<RecyclingAssignment>();
            None
        }
    });

    match kind {
        DroneKind::Worker => pick_worker_job(
            w_entity,
            faction,
            pos,
            inv,
            worker_focus,
            valid_recycling,
            &snap.bldgs,
            &snap.hubs,
            &snap.sites,
            &snap.ores,
            &snap.scraps,
            &snap.forests,
            &snap.piles,
            &snap.units,
            &mut snap.claims,
            fog,
            territory,
            cfg,
        ),
        DroneKind::Constructor => pick_constructor_job(
            faction,
            pos,
            inv,
            &snap.bldgs,
            &snap.hubs,
            &snap.sites,
            &snap.piles,
            fog,
            territory,
            &mut snap.claims.repair,
        ),
        DroneKind::Harvester => {
            let valid_assign = miner_assign.and_then(|a| {
                let exists = snap.scraps.iter().any(|s| s.entity == a.ore_deposit)
                    || snap.ores.iter().any(|o| o.entity == a.ore_deposit)
                    || snap.forests.iter().any(|f| f.entity == a.ore_deposit);
                if exists {
                    Some(a.ore_deposit)
                } else {
                    // Auto-advance assignment to the nearest remaining tile in the same patch
                    let next_in_patch =
                        snap.node_patches
                            .get(&a.ore_deposit)
                            .and_then(|&(pkind, pid)| {
                                if pid == 0 {
                                    return None;
                                }
                                match pkind {
                                    NodePatchKind::Scrap => snap
                                        .scraps
                                        .iter()
                                        .filter(|s| s.patch_id == pid)
                                        .min_by(|x, y| {
                                            pos.distance(x.pos).total_cmp(&pos.distance(y.pos))
                                        })
                                        .map(|s| s.entity),
                                    NodePatchKind::Ore => snap
                                        .ores
                                        .iter()
                                        .filter(|o| o.patch_id == pid)
                                        .min_by(|x, y| {
                                            pos.distance(x.pos).total_cmp(&pos.distance(y.pos))
                                        })
                                        .map(|o| o.entity),
                                    NodePatchKind::Forest => snap
                                        .forests
                                        .iter()
                                        .filter(|f| f.patch_id == pid)
                                        .min_by(|x, y| {
                                            pos.distance(x.pos).total_cmp(&pos.distance(y.pos))
                                        })
                                        .map(|f| f.entity),
                                }
                            });
                    if let Some(next_e) = next_in_patch {
                        commands.entity(w_entity).try_insert(MinerAssignment {
                            ore_deposit: next_e,
                        });
                        Some(next_e)
                    } else {
                        commands.entity(w_entity).try_remove::<MinerAssignment>();
                        None
                    }
                }
            });
            let job = pick_harvester_job(
                faction,
                pos,
                inv,
                &snap.bldgs,
                &snap.hubs,
                &snap.sites,
                &snap.scraps,
                &snap.ores,
                &snap.forests,
                &snap.piles,
                fog,
                territory,
                valid_assign,
                valid_recycling,
                false,
                &snap.claims,
                cfg,
            );
            if matches!(
                job,
                Some(WorkerBehavior::HarvestingWood(_) | WorkerBehavior::DepositingWood(_))
            ) {
                *snap.claims.wood_workers.entry(faction).or_insert(0) += 1;
            }
            job
        }
        DroneKind::Miner => {
            let valid_assign = miner_assign.and_then(|a| {
                if snap.ores.iter().any(|o| o.entity == a.ore_deposit) {
                    Some(a.ore_deposit)
                } else {
                    let next_in_patch =
                        snap.node_patches
                            .get(&a.ore_deposit)
                            .and_then(|&(pkind, pid)| {
                                if pkind != NodePatchKind::Ore || pid == 0 {
                                    return None;
                                }
                                snap.ores
                                    .iter()
                                    .filter(|o| o.patch_id == pid)
                                    .min_by(|x, y| {
                                        pos.distance(x.pos).total_cmp(&pos.distance(y.pos))
                                    })
                                    .map(|o| o.entity)
                            });
                    if let Some(next_e) = next_in_patch {
                        commands.entity(w_entity).try_insert(MinerAssignment {
                            ore_deposit: next_e,
                        });
                        Some(next_e)
                    } else {
                        commands.entity(w_entity).try_remove::<MinerAssignment>();
                        None
                    }
                }
            });
            pick_miner_job(
                faction,
                pos,
                inv,
                &snap.bldgs,
                &snap.hubs,
                &snap.sites,
                &snap.ores,
                &snap.piles,
                fog,
                territory,
                valid_assign,
            )
        }
        DroneKind::Transport => {
            // Transport Drones can only operate on assigned Transport Lines;
            // legacy off-line hauling belongs to generalist Worker Drones.
            None
        }
        DroneKind::Repair => pick_repair_job(
            faction,
            pos,
            inv,
            &snap.bldgs,
            &snap.hubs,
            &snap.units,
            territory,
            &mut snap.claims.repair,
        ),
        DroneKind::Supply => pick_supply_job(
            faction,
            pos,
            inv,
            &snap.bldgs,
            &snap.hubs,
            &snap.units,
            territory,
            servicing_bg,
            last_resupply_pos,
            &mut snap.claims.supply,
        ),
        DroneKind::Hauler => pick_hauler_job(
            faction,
            pos,
            &snap.bldgs,
            &snap.units,
            territory,
            fog,
            cfg,
            &mut snap.claims.haul,
        ),
        DroneKind::Tanker => fluid_inv.zip(fuel).and_then(|(finv, fl)| {
            pick_tanker_job(
                w_entity,
                faction,
                pos,
                fl,
                finv,
                &snap.bldgs,
                &snap.units,
                territory,
                &mut snap.claims,
                cfg,
            )
        }),
        DroneKind::Apc => pick_apc_job(
            faction,
            pos,
            troop_carrier,
            embarked_len,
            mounted_weapon,
            &snap.bldgs,
            &snap.hubs,
            &snap.units,
            territory,
            &mut snap.claims,
            cfg,
        ),
        DroneKind::Hub
        | DroneKind::LightCombat
        | DroneKind::Ifv
        | DroneKind::HeavyCombat
        | DroneKind::Artillery
        | DroneKind::Commander
        | DroneKind::Surveillance => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn step_idle_parking(
    w_entity: Entity,
    faction: Faction,
    kind: DroneKind,
    body_radius: f32,
    speed: f32,
    dt: f32,
    cfg: &GameConfig,
    nav: &NavGrid,
    territory: &TerritoryState,
    snap: &WorldSnapshot,
    pos: &mut Vec2,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut crate::nav::NavPath,
    effects: &mut Vec<DeferredEffect>,
) {
    // If an idle worker/support drone finds itself inside known enemy territory (e.g. enemy
    // territory expanded over it), evacuate immediately toward its friendly Hub!
    if !matches!(task.state, WorkerBehavior::Parked(_))
        && is_in_enemy_territory(faction, *pos, territory)
        && let Some(hub_pos) = territory.front(faction).hub_pos
    {
        *pos = move_toward(
            faction,
            territory,
            nav,
            nav_path,
            *pos,
            hub_pos,
            speed,
            dt,
            cfg,
            body_radius,
        );
        moved.moved = true;
        return;
    }

    match task.state {
        WorkerBehavior::Parked(st) => {
            if !snap.bldgs.iter().any(|b| b.entity == st) {
                task.state = WorkerBehavior::Idle;
                task.parked_at = None;
            }
        }
        WorkerBehavior::MovingToPark(st) => {
            if let Some(b) = snap.bldgs.iter().find(|b| b.entity == st) {
                let park_dist = (b.radius + body_radius + 14.0).min(b.service_radius * 0.95);
                if pos.distance(b.pos) <= park_dist {
                    task.state = WorkerBehavior::Parked(st);
                    task.parked_at = Some(st);
                    effects.push(DeferredEffect::ParkAt {
                        station: st,
                        worker: w_entity,
                    });
                } else {
                    *pos = move_toward(
                        faction,
                        territory,
                        nav,
                        nav_path,
                        *pos,
                        b.pos,
                        speed,
                        dt,
                        cfg,
                        body_radius,
                    );
                    moved.moved = true;
                }
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }
        _ => {
            if let Some(st) = snap
                .bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && b.kind == BuildingKind::ParkingStation
                        && b.parking_free
                        && b.parking_allowed
                            .as_ref()
                            .is_none_or(|set| set.contains(&kind))
                })
                .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            {
                task.state = WorkerBehavior::MovingToPark(st.entity);
            } else if kind == DroneKind::Apc
                && let Some(hub_pos) = territory.front(faction).hub_pos.or_else(|| {
                    snap.hubs
                        .iter()
                        .find(|h| h.faction == faction)
                        .map(|h| h.pos)
                })
            {
                let hub_r = cfg.drones.hub.body_radius;
                let max_idle_dist = (hub_r + body_radius + 175.0).max(260.0);
                if pos.distance(hub_pos) > max_idle_dist {
                    task.state = WorkerBehavior::ApcReturningToHub;
                }
            }
        }
    }
}
