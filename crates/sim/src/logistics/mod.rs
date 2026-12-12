pub mod dispatch;
pub mod exec;
pub mod lines;
pub mod snapshot;
pub mod transport;

#[cfg(test)]
mod tests;

use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

use crate::config::GameConfig;
use crate::core::SimSet;
use crate::fog::FogOfWar;
use crate::logistics::dispatch::{
    pick_constructor_job, pick_harvester_job, pick_hauler_job, pick_miner_job,
    pick_preferred_charger, pick_recharge_job, pick_repair_job, pick_supply_job,
};
use crate::logistics::exec::{
    BuildingQuery, CombatQuery, HubQuery, OreQuery, ScrapQuery, SiteQuery, WorkerExecCtx,
    WorkerQuery, apply_deferred_effects, execute_worker_behavior, move_toward,
};
use crate::logistics::lines::{
    build_transport_line_snaps, pick_line_transport_job, project_onto_line,
};
use crate::logistics::snapshot::{
    BuildingSnap, ClaimSets, DeferredEffect, HubSnap, OreSnap, ScrapSnap, SiteSnap, UnitSnap,
    WorldSnapshot, apply_in_flight_reservations, build_building_snap,
};
use crate::logistics::transport::pick_transport_job;
use crate::nav::NavGrid;
use crate::types::*;

pub struct LogisticsPlugin;

impl Plugin for LogisticsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(FixedUpdate, run_worker_logistics.in_set(SimSet::Logistics))
            .add_systems(FixedUpdate, sync_carried_units.in_set(SimSet::Physics));
    }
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
    time: Res<Time>,
    cfg: Res<GameConfig>,
    fog: Res<FogOfWar>,
    nav: Res<NavGrid>,
    mut ore_q: OreQuery,
    mut scrap_q: ScrapQuery,
    mut sites_q: SiteQuery,
    mut bldgs_q: BuildingQuery,
    mut hubs_q: HubQuery,
    mut combat_q: CombatQuery,
    mut workers_q: WorkerQuery,
) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    let xfer_budget = (cfg.logistics.transfer_rate * dt).max(0.0);

    // 1. Build compact zero-HashMap snapshot of world state & in-flight reservations
    let mut snap = capture_world_snapshot(
        &cfg,
        &ore_q,
        &scrap_q,
        &sites_q,
        &mut bldgs_q,
        &hubs_q,
        &combat_q,
        &workers_q,
    );

    let mut effects: Vec<DeferredEffect> = Vec::new();
    let mut picked_up_this_tick: HashSet<Entity> = HashSet::new();
    let mut claimed_lines: HashSet<(Faction, u64)> = HashSet::new();

    // 2. Step each worker drone
    for (
        w_entity,
        faction,
        drone,
        mut tf,
        health,
        mut power,
        mut inv,
        mut task,
        mut moved,
        mut nav_path,
        carried,
        transport_assign,
        miner_assign,
        has_rail_snapped,
    ) in workers_q.iter_mut()
    {
        if carried.is_some()
            || health.is_disabled(&cfg.health)
            || health.is_destroyed()
            || power.is_offline()
        {
            if has_rail_snapped {
                commands.entity(w_entity).try_remove::<RailSnapped>();
            }
            if let Some(st) = task.parked_at.take() {
                effects.push(DeferredEffect::UnparkFrom {
                    station: st,
                    worker: w_entity,
                });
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
        let speed = stats.speed
            * health.mobility_multiplier(&cfg.health)
            * if task.carrying_unit.is_some() {
                stats.carry_speed_mult.max(0.5)
            } else {
                1.0
            };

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
                on_powered_line = line.power_eff > 0.05;
                if matches!(task.state, WorkerBehavior::SeekingRecharge(_)) && on_powered_line {
                    task.state = WorkerBehavior::Idle;
                }
            }
        }
        if snapped_to_line && !has_rail_snapped {
            commands.entity(w_entity).try_insert(RailSnapped);
        } else if !snapped_to_line && has_rail_snapped {
            commands.entity(w_entity).try_remove::<RailSnapped>();
        }

        // Dynamic return-to-base power threshold (suppressed while snapped to an electrified rail)
        let base_thresh = if matches!(kind, DroneKind::Recharge | DroneKind::Repair) {
            cfg.power
                .worker_recharge_threshold
                .max(cfg.power.support_return_reserve_fraction)
        } else {
            cfg.power.worker_recharge_threshold
        };
        let preferred_charger = pick_preferred_charger(
            faction,
            pos,
            power.current,
            speed,
            stats.move_power_drain,
            &snap.bldgs,
            &snap.hubs,
            &cfg,
        );
        let return_cost = preferred_charger
            .map(|(_, cp, _)| {
                (pos.distance(cp) / speed.max(1.0))
                    * stats.move_power_drain
                    * cfg.power.return_power_safety_margin
            })
            .unwrap_or(0.0);
        let needs_recharge =
            !on_powered_line && power.current <= (power.max * base_thresh).max(return_cost);

        if needs_recharge
            && !matches!(
                task.state,
                WorkerBehavior::SeekingRecharge(_) | WorkerBehavior::Parked(_)
            )
            && task.carrying_unit.is_none()
        {
            if let Some(st) = task.parked_at.take() {
                effects.push(DeferredEffect::UnparkFrom {
                    station: st,
                    worker: w_entity,
                });
            }
            if let Some((ch, _, _)) = preferred_charger {
                task.state = WorkerBehavior::SeekingRecharge(ch);
            }
        }

        // Active recharge handling
        if let WorkerBehavior::SeekingRecharge(mut target) = task.state {
            let targeting_station = snap.bldgs.iter().any(|b| {
                b.entity == target && b.kind == BuildingKind::RechargeStation && b.power_eff > 0.05
            });
            if !targeting_station
                && let Some((pref_e, _, _)) = preferred_charger
                && pref_e != target
            {
                target = pref_e;
                task.state = WorkerBehavior::SeekingRecharge(target);
            }
            let target_info = snap
                .bldgs
                .iter()
                .find(|b| {
                    b.entity == target
                        && b.kind == BuildingKind::RechargeStation
                        && b.power_eff > 0.05
                })
                .map(|b| (b.pos, b.service_radius))
                .or_else(|| {
                    snap.hubs
                        .iter()
                        .find(|h| h.entity == target)
                        .map(|h| (h.pos, cfg.power.hub_service_radius))
                });
            if power.fraction() >= 0.95 {
                task.state = WorkerBehavior::Idle;
            } else if let Some((tpos, srad)) = target_info {
                if pos.distance(tpos) > srad * 0.72 {
                    pos = move_toward(
                        &nav,
                        &mut nav_path,
                        pos,
                        tpos,
                        speed,
                        dt,
                        &cfg,
                        stats.body_radius,
                    );
                    moved.moved = true;
                }
                tf.translation.x = pos.x;
                tf.translation.y = pos.y;
                continue;
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }

        // Wait calmly if assigned to a Transport Line whose tiles are still under construction
        if waiting_for_line_build {
            if !matches!(task.state, WorkerBehavior::Idle) {
                task.state = WorkerBehavior::Idle;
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
                &nav,
                &mut nav_path,
                pos,
                proj_pt,
                speed,
                dt,
                &cfg,
                stats.body_radius,
            );
            moved.moved = true;
            if pos.distance(proj_pt) <= 14.0 {
                pos = proj_pt;
                if !has_rail_snapped {
                    commands.entity(w_entity).try_insert(RailSnapped);
                }
            }
            tf.translation.x = pos.x;
            tf.translation.y = pos.y;
            continue;
        }

        // Job dispatch for idle / parked workers
        if matches!(
            task.state,
            WorkerBehavior::Idle | WorkerBehavior::Parked(_) | WorkerBehavior::MovingToPark(_)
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
                    &power,
                    &inv,
                    miner_assign.copied(),
                    &cfg,
                    &fog,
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
                snap.record_new_booking(&job, &inv);
                task.state = job;
            } else if active_line_id.is_some() {
                // Stay snapped on the Transport Line when idle (never wander off to park)
                tf.translation.x = pos.x;
                tf.translation.y = pos.y;
                continue;
            } else {
                step_idle_parking(
                    w_entity,
                    faction,
                    kind,
                    stats.body_radius,
                    speed,
                    dt,
                    &cfg,
                    &nav,
                    &snap,
                    &mut pos,
                    &mut task,
                    &mut moved,
                    &mut nav_path,
                    &mut effects,
                );
                tf.translation.x = pos.x;
                tf.translation.y = pos.y;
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
            nav: &nav,
            snap: &snap,
            assigned_line,
        };
        execute_worker_behavior(
            &ctx,
            &mut pos,
            &health,
            &mut power,
            &mut inv,
            &mut task,
            &mut moved,
            &mut nav_path,
            &mut ore_q,
            &mut scrap_q,
            &mut sites_q,
            &mut bldgs_q,
            &mut hubs_q,
            &mut effects,
            &mut picked_up_this_tick,
        );

        tf.translation.x = pos.x;
        tf.translation.y = pos.y;
    }

    // 3. Apply deferred cross-entity effects cleanly
    apply_deferred_effects(
        effects,
        &mut commands,
        &mut bldgs_q,
        &mut combat_q,
        &mut workers_q,
    );
}

#[allow(clippy::too_many_arguments)]
fn capture_world_snapshot(
    cfg: &GameConfig,
    ore_q: &OreQuery,
    scrap_q: &ScrapQuery,
    sites_q: &SiteQuery,
    bldgs_q: &mut BuildingQuery,
    hubs_q: &HubQuery,
    combat_q: &CombatQuery,
    workers_q: &WorkerQuery,
) -> WorldSnapshot {
    let mut bldgs: Vec<BuildingSnap> = Vec::new();
    let mut raw_line_tiles: Vec<(Faction, u64, usize, Vec2, f32)> = Vec::new();
    for (e, f, b, tf, br, h, ps, inv, demo, park, paused, factory_state, line_tile) in
        bldgs_q.iter_mut()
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
                free_space: inv.free_space(),
                queued_metal_needed,
                is_paused: hpaused.0,
                amounts: inv.amounts_array(),
            });
        }
    }

    let mut pending_line_ids: HashSet<(Faction, u64)> = HashSet::new();
    let mut sites: Vec<SiteSnap> = sites_q
        .iter()
        .map(|(e, f, tf, _br, site, line_tile)| {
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
                half_extents: site.kind.half_extents(cfg),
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
            }
        })
        .collect();
    sites.sort_by_key(|s| s.queue_order);

    let mut node_patches: HashMap<Entity, (bool, u32)> = HashMap::new();
    let mut ores: Vec<OreSnap> = Vec::new();
    for (e, tf, o) in ore_q.iter() {
        node_patches.insert(e, (false, o.patch_id));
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
        node_patches.insert(e, (true, s.patch_id));
        if s.remaining > 0.05 {
            scraps.push(ScrapSnap {
                entity: e,
                pos: tf.translation.truncate(),
                remaining: s.remaining,
                patch_id: s.patch_id,
            });
        }
    }

    let mut units: Vec<UnitSnap> = Vec::new();
    for (e, f, d, tf, h, p, c, moved, carried) in combat_q.iter() {
        if !h.is_destroyed() {
            units.push(UnitSnap {
                entity: e,
                faction: *f,
                kind: d.kind,
                pos: tf.translation.truncate(),
                health_frac: h.fraction(),
                health_tier: h.tier(&cfg.health),
                power_frac: p.fraction(),
                is_carried: carried.is_some(),
                is_moving: moved.is_moving(),
                ammo_kind: Some(c.ammo_kind),
                ammo_frac: c.ammo_fraction(),
            });
        }
    }
    for (e, f, d, tf, h, p, _, _, moved, _, carried, _, _, _) in workers_q.iter() {
        if !h.is_destroyed() {
            units.push(UnitSnap {
                entity: e,
                faction: *f,
                kind: d.kind,
                pos: tf.translation.truncate(),
                health_frac: h.fraction(),
                health_tier: h.tier(&cfg.health),
                power_frac: p.fraction(),
                is_carried: carried.is_some(),
                is_moving: moved.is_moving(),
                ammo_kind: None,
                ammo_frac: 1.0,
            });
        }
    }

    let mut claims = ClaimSets::default();
    let mut in_flight_to_dest: HashMap<(Entity, ResourceKind), f32> = HashMap::new();
    let mut in_flight_from_src: HashMap<(Entity, ResourceKind), f32> = HashMap::new();
    for (_, _, _, _, _, _, winv, wt, _, _, _, _, _, _) in workers_q.iter() {
        match wt.state {
            WorkerBehavior::FetchingDisabledUnit(u)
            | WorkerBehavior::DeliveringDisabledUnit { unit: u, .. } => {
                claims.haul.insert(u);
            }
            WorkerBehavior::RechargingUnit(u) => {
                claims.recharge.insert(u);
            }
            WorkerBehavior::RepairingTarget(u) => {
                claims.repair.insert(u);
            }
            WorkerBehavior::ResupplyingUnit(u) => {
                claims.supply.insert(u);
            }
            WorkerBehavior::FetchingMetalForBuild { source, site } => {
                let expected = winv.amount(ResourceKind::Metal) + winv.free_space();
                *in_flight_to_dest
                    .entry((site, ResourceKind::Metal))
                    .or_insert(0.0) += expected;
                *in_flight_from_src
                    .entry((source, ResourceKind::Metal))
                    .or_insert(0.0) += winv.free_space();
            }
            WorkerBehavior::BuildingSite(site) => {
                let carry = winv.amount(ResourceKind::Metal);
                if carry > 0.01 {
                    *in_flight_to_dest
                        .entry((site, ResourceKind::Metal))
                        .or_insert(0.0) += carry;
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
            _ => {}
        }
    }

    apply_in_flight_reservations(
        &mut bldgs,
        &mut hubs,
        &mut sites,
        &in_flight_to_dest,
        &in_flight_from_src,
    );

    let lines = build_transport_line_snaps(&raw_line_tiles, &bldgs, &hubs, &sites, cfg);

    WorldSnapshot {
        bldgs,
        hubs,
        sites,
        lines,
        pending_line_ids,
        ores,
        scraps,
        node_patches,
        units,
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
    speed: f32,
    move_power_drain: f32,
    power: &Power,
    inv: &Inventory,
    miner_assign: Option<MinerAssignment>,
    cfg: &GameConfig,
    fog: &FogOfWar,
    snap: &mut WorldSnapshot,
) -> Option<WorkerBehavior> {
    match kind {
        DroneKind::Constructor => pick_constructor_job(
            faction,
            pos,
            inv,
            &snap.bldgs,
            &snap.hubs,
            &snap.sites,
            &mut snap.claims.repair,
        ),
        DroneKind::Harvester => {
            let valid_assign = miner_assign.and_then(|a| {
                let exists = snap.scraps.iter().any(|s| s.entity == a.ore_deposit)
                    || snap.ores.iter().any(|o| o.entity == a.ore_deposit);
                if exists {
                    Some(a.ore_deposit)
                } else {
                    // Auto-advance assignment to the nearest remaining tile in the same patch
                    let next_in_patch =
                        snap.node_patches
                            .get(&a.ore_deposit)
                            .and_then(|&(is_scrap, pid)| {
                                if pid == 0 {
                                    return None;
                                }
                                if is_scrap {
                                    snap.scraps
                                        .iter()
                                        .filter(|s| s.patch_id == pid)
                                        .min_by(|x, y| {
                                            pos.distance(x.pos).total_cmp(&pos.distance(y.pos))
                                        })
                                        .map(|s| s.entity)
                                } else {
                                    snap.ores
                                        .iter()
                                        .filter(|o| o.patch_id == pid)
                                        .min_by(|x, y| {
                                            pos.distance(x.pos).total_cmp(&pos.distance(y.pos))
                                        })
                                        .map(|o| o.entity)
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
            pick_harvester_job(
                faction,
                pos,
                inv,
                &snap.bldgs,
                &snap.scraps,
                &snap.ores,
                fog,
                valid_assign,
            )
        }
        DroneKind::Miner => {
            let valid_assign = miner_assign.and_then(|a| {
                if snap.ores.iter().any(|o| o.entity == a.ore_deposit) {
                    Some(a.ore_deposit)
                } else {
                    let next_in_patch =
                        snap.node_patches
                            .get(&a.ore_deposit)
                            .and_then(|&(is_scrap, pid)| {
                                if is_scrap || pid == 0 {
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
                &snap.ores,
                fog,
                valid_assign,
            )
        }
        DroneKind::Transport => {
            pick_transport_job(faction, pos, inv, &snap.bldgs, &snap.hubs, &snap.sites)
        }
        DroneKind::Recharge => pick_recharge_job(
            faction,
            pos,
            power,
            speed,
            move_power_drain,
            cfg,
            &snap.bldgs,
            &snap.hubs,
            &snap.units,
            &mut snap.claims.recharge,
        ),
        DroneKind::Repair => pick_repair_job(
            faction,
            pos,
            inv,
            &snap.bldgs,
            &snap.hubs,
            &snap.units,
            &mut snap.claims.repair,
        ),
        DroneKind::Supply => pick_supply_job(
            faction,
            pos,
            inv,
            &snap.bldgs,
            &snap.hubs,
            &snap.units,
            &mut snap.claims.supply,
        ),
        DroneKind::Hauler => pick_hauler_job(
            faction,
            pos,
            &snap.bldgs,
            &snap.units,
            &mut snap.claims.haul,
        ),
        DroneKind::Hub | DroneKind::LightCombat | DroneKind::HeavyCombat | DroneKind::Artillery => {
            None
        }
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
    snap: &WorldSnapshot,
    pos: &mut Vec2,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut crate::nav::NavPath,
    effects: &mut Vec<DeferredEffect>,
) {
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
                    *pos = move_toward(nav, nav_path, *pos, b.pos, speed, dt, cfg, body_radius);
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
            }
        }
    }
}
