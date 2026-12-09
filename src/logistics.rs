use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

use crate::config::GameConfig;
use crate::fog::FogOfWar;
use crate::nav::{steer_with_nav, NavGrid, NavPath};
use crate::types::*;

pub struct LogisticsPlugin;

impl Plugin for LogisticsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, (sync_carried_units, run_worker_logistics).chain());
    }
}

fn sync_carried_units(
    mut commands: Commands,
    haulers_q: Query<(&Transform, &Health, &Power, &WorkerTask), With<Drone>>,
    mut carried_q: Query<(Entity, &CarriedBy, &mut Transform), Without<WorkerTask>>,
) {
    for (unit_entity, carried_by, mut utf) in carried_q.iter_mut() {
        match haulers_q.get(carried_by.0) {
            Ok((htf, hhealth, _hpower, htask))
                if !hhealth.is_destroyed() && htask.carrying_unit == Some(unit_entity) =>
            {
                utf.translation.x = htf.translation.x;
                utf.translation.y = htf.translation.y;
            }
            _ => {
                // Hauler was destroyed or dropped the unit
                commands.entity(unit_entity).remove::<CarriedBy>();
            }
        }
    }
}

#[derive(Clone)]
struct BuildingSnap {
    entity: Entity,
    faction: Faction,
    kind: BuildingKind,
    pos: Vec2,
    radius: f32,
    service_radius: f32,
    health: f32,
    max_health: f32,
    power_eff: f32,
    ore: f32,
    metal: f32,
    free_space: f32,
    ore_free_space: f32,
    metal_free_space: f32,
    accepts_ore: bool,
    accepts_metal: bool,
    ammo_amounts: HashMap<ResourceKind, f32>,
    accepts_ammo: HashSet<ResourceKind>,
    /// Resources currently stored in a Warehouse that are excluded by its filter.
    rejected_resources: Vec<(ResourceKind, f32)>,
    has_demo: bool,
    is_paused: bool,
    parking_free: bool,
    parking_allowed: Option<HashSet<DroneKind>>,
}

#[derive(Clone)]
struct HubSnap {
    entity: Entity,
    faction: Faction,
    pos: Vec2,
    radius: f32,
    metal: f32,
    free_space: f32,
    queued_metal_needed: f32,
    is_paused: bool,
    ammo_amounts: HashMap<ResourceKind, f32>,
}

#[derive(Clone)]
struct SiteSnap {
    entity: Entity,
    faction: Faction,
    queue_order: u64,
    metal_needed: f32,
}

#[derive(Clone)]
struct OreSnap {
    entity: Entity,
    pos: Vec2,
    remaining: f32,
}

#[derive(Clone)]
struct UnitSnap {
    entity: Entity,
    faction: Faction,
    kind: DroneKind,
    pos: Vec2,
    health_frac: f32,
    health_tier: DamageTier,
    power_frac: f32,
    is_carried: bool,
    ammo_kind: Option<ResourceKind>,
    ammo_frac: f32,
}

fn run_worker_logistics(
    mut commands: Commands,
    time: Res<Time>,
    sim: Res<SimSpeed>,
    outcome: Res<MatchOutcome>,
    cfg: Res<GameConfig>,
    fog: Res<FogOfWar>,
    nav: Res<NavGrid>,
    mut ore_q: Query<(Entity, &Transform, &mut OreDeposit), Without<Drone>>,
    mut sites_q: Query<
        (Entity, &Faction, &Transform, &BodyRadius, &mut ConstructionSite),
        Without<Drone>,
    >,
    mut bldgs_q: Query<
        (
            Entity,
            &Faction,
            &Building,
            &Transform,
            &BodyRadius,
            &mut Health,
            &PowerStatus,
            &mut Inventory,
            Option<&mut DemolitionOrder>,
            Option<&mut ParkingStationState>,
            Option<&ProductionPaused>,
        ),
        Without<Drone>,
    >,
    mut hubs_q: Query<
        (Entity, &Faction, &Transform, &HubState, &ProductionPaused, &mut Inventory),
        (With<Drone>, Without<Building>, Without<WorkerTask>, Without<CombatUnit>),
    >,
    mut combat_q: Query<
        (
            Entity,
            &Faction,
            &Drone,
            &mut Transform,
            &mut Health,
            &mut Power,
            &mut CombatUnit,
            Option<&CarriedBy>,
        ),
        (Without<Building>, Without<WorkerTask>),
    >,
    mut workers_q: Query<
        (
            Entity,
            &Faction,
            &Drone,
            &mut Transform,
            &mut Health,
            &mut Power,
            &mut Inventory,
            &mut WorkerTask,
            &mut MovementFlag,
            &mut NavPath,
            Option<&CarriedBy>,
            Option<&TransportAssignment>,
        ),
        (Without<Building>, Without<CombatUnit>),
    >,
) {
    if sim.paused || *outcome != MatchOutcome::Playing {
        return;
    }
    let dt = time.delta_secs() * sim.multiplier;
    if dt <= 0.0 {
        return;
    }

    // -------------------------------------------------------------------------
    // 1. Build lightweight snapshots of world state for dispatch decisions
    // -------------------------------------------------------------------------
    let mut bldgs: Vec<BuildingSnap> = Vec::new();
    for (e, f, b, tf, br, h, ps, inv, demo, park, paused) in bldgs_q.iter_mut() {
        let stats = b.kind.stats(&cfg);
        let mut ammo_amounts = HashMap::new();
        let mut accepts_ammo = HashSet::new();
        for &ak in &ResourceKind::AMMO_TYPES {
            let amt = inv.amount(ak);
            if amt > 0.01 {
                ammo_amounts.insert(ak, amt);
            }
            if inv.accepts(ak) {
                accepts_ammo.insert(ak);
            }
        }
        let mut rejected_resources = Vec::new();
        if b.kind == BuildingKind::Warehouse || b.kind == BuildingKind::AmmoDepot {
            for &rk in &ResourceKind::ALL {
                let amt = inv.amount(rk);
                if amt >= 1.0 && !inv.accepts(rk) {
                    rejected_resources.push((rk, amt));
                }
            }
        }
        let (parking_free, parking_allowed) = if let Some(mut p) = park {
            // Prune dead/stale entities from parked list
            p.parked.retain(|pe| workers_q.get(*pe).is_ok());
            (p.parked.len() < stats.parking_capacity, p.allowed.clone())
        } else {
            (false, None)
        };
        bldgs.push(BuildingSnap {
            entity: e,
            faction: *f,
            kind: b.kind,
            pos: tf.translation.truncate(),
            radius: br.0,
            service_radius: stats.service_radius,
            health: h.current,
            max_health: h.max,
            power_eff: ps.efficiency,
            ore: inv.amount(ResourceKind::Ore),
            metal: inv.amount(ResourceKind::Metal),
            free_space: inv.free_space(),
            ore_free_space: inv.free_space_for(ResourceKind::Ore),
            metal_free_space: inv.free_space_for(ResourceKind::Metal),
            accepts_ore: inv.accepts(ResourceKind::Ore),
            accepts_metal: inv.accepts(ResourceKind::Metal),
            ammo_amounts,
            accepts_ammo,
            rejected_resources,
            has_demo: demo.is_some(),
            is_paused: paused.is_some_and(|p| p.0),
            parking_free,
            parking_allowed,
        });
    }

    let mut hubs: Vec<HubSnap> = Vec::new();
    for (e, f, tf, hstate, hpaused, inv) in hubs_q.iter() {
        if hstate.mode == HubMode::Building {
            let mut ammo_amounts = HashMap::new();
            for &ak in &ResourceKind::AMMO_TYPES {
                let amt = inv.amount(ak);
                if amt > 0.01 {
                    ammo_amounts.insert(ak, amt);
                }
            }
            let queued_metal_needed: f32 = hstate
                .build_queue
                .iter()
                .map(|k| k.stats(&cfg).metal_cost)
                .fold(0.0_f32, |a, b| a + b);
            hubs.push(HubSnap {
                entity: e,
                faction: *f,
                pos: tf.translation.truncate(),
                radius: cfg.drones.hub.body_radius,
                metal: inv.amount(ResourceKind::Metal),
                free_space: inv.free_space(),
                queued_metal_needed,
                is_paused: hpaused.0,
                ammo_amounts,
            });
        }
    }

    let mut sites: Vec<SiteSnap> = Vec::new();
    for (e, f, _tf, _br, site) in sites_q.iter() {
        sites.push(SiteSnap {
            entity: e,
            faction: *f,
            queue_order: site.queue_order,
            metal_needed: (site.metal_required - site.metal_delivered).max(0.0),
        });
    }
    sites.sort_by_key(|s| s.queue_order);

    let ores: Vec<OreSnap> = ore_q
        .iter()
        .filter(|(_, _, o)| o.remaining > 0.05)
        .map(|(e, tf, o)| OreSnap {
            entity: e,
            pos: tf.translation.truncate(),
            remaining: o.remaining,
        })
        .collect();

    let mut all_units: Vec<UnitSnap> = Vec::new();
    for (e, f, d, tf, h, p, c, carried) in combat_q.iter() {
        all_units.push(UnitSnap {
            entity: e,
            faction: *f,
            kind: d.kind,
            pos: tf.translation.truncate(),
            health_frac: h.fraction(),
            health_tier: h.tier(&cfg.health),
            power_frac: p.fraction(),
            is_carried: carried.is_some(),
            ammo_kind: Some(c.ammo_kind),
            ammo_frac: c.ammo_fraction(),
        });
    }
    for (e, f, d, tf, h, p, _, _, _, _, carried, _) in workers_q.iter() {
        all_units.push(UnitSnap {
            entity: e,
            faction: *f,
            kind: d.kind,
            pos: tf.translation.truncate(),
            health_frac: h.fraction(),
            health_tier: h.tier(&cfg.health),
            power_frac: p.fraction(),
            is_carried: carried.is_some(),
            ammo_kind: None,
            ammo_frac: 1.0,
        });
    }

    // Track claimed targets & in-flight transport deliveries so multiple drones don't pile on the same slot
    let mut claimed_haul: HashSet<Entity> = HashSet::new();
    let mut claimed_recharge: HashSet<Entity> = HashSet::new();
    let mut claimed_repair: HashSet<Entity> = HashSet::new();
    let mut claimed_ammo: HashSet<Entity> = HashSet::new();
    let mut in_flight_to_dest: HashMap<(Entity, ResourceKind), f32> = HashMap::new();
    let mut in_flight_from_src: HashMap<(Entity, ResourceKind), f32> = HashMap::new();
    for (_, _, _, _, _, _, winv, wt, _, _, _, _) in workers_q.iter() {
        match wt.state {
            WorkerBehavior::FetchingDisabledUnit(u) => {
                claimed_haul.insert(u);
            }
            WorkerBehavior::RechargingUnit(u) => {
                claimed_recharge.insert(u);
            }
            WorkerBehavior::RepairingTarget(u) => {
                claimed_repair.insert(u);
            }
            WorkerBehavior::ResupplyingUnit(u) => {
                claimed_ammo.insert(u);
            }
            WorkerBehavior::TransportPickup {
                source,
                dest,
                resource,
                amount,
            } => {
                *in_flight_to_dest.entry((dest, resource)).or_insert(0.0) += amount;
                *in_flight_from_src.entry((source, resource)).or_insert(0.0) += amount;
            }
            WorkerBehavior::TransportDeliver { dest, resource } => {
                let carry = winv.amount(resource);
                *in_flight_to_dest.entry((dest, resource)).or_insert(0.0) += carry;
            }
            _ => {}
        }
    }
    for b in &mut bldgs {
        for (&(dest, res), &amt) in &in_flight_to_dest {
            if dest == b.entity {
                b.free_space = (b.free_space - amt).max(0.0);
                if res == ResourceKind::Ore {
                    b.ore_free_space = (b.ore_free_space - amt).max(0.0);
                } else if res == ResourceKind::Metal {
                    b.metal_free_space = (b.metal_free_space - amt).max(0.0);
                }
            }
        }
        // Only deduct in-flight pickups from producer outputs (Smelter metal, AmmoFactory ammo)
        // so multiple transports don't swarm the same small batch.
        if b.kind == BuildingKind::Smelter {
            if let Some(&amt) = in_flight_from_src.get(&(b.entity, ResourceKind::Metal)) {
                b.metal = (b.metal - amt).max(0.0);
            }
        } else if b.kind == BuildingKind::AmmoFactory {
            for (&ak, val) in b.ammo_amounts.iter_mut() {
                if let Some(&amt) = in_flight_from_src.get(&(b.entity, ak)) {
                    *val = (*val - amt).max(0.0);
                }
            }
        }
    }

    // Deferred mutations to other units/buildings/ores (applied cleanly after iterating workers)
    enum DeferredEffect {
        PowerUnit { target: Entity, amount: f32 },
        RepairUnit { target: Entity, amount: f32 },
        RepairBuilding { target: Entity, amount: f32 },
        GiveAmmo { target: Entity, amount: f32 },
        ParkAt { station: Entity, worker: Entity },
        UnparkFrom { station: Entity, worker: Entity },
        AttachCarry { unit: Entity, hauler: Entity },
        DropCarry { unit: Entity, pos: Vec2 },
        DemolishTick { building: Entity, dt: f32, faction: Faction },
    }
    let mut effects: Vec<DeferredEffect> = Vec::new();

    // -------------------------------------------------------------------------
    // 2. Step each worker drone
    // -------------------------------------------------------------------------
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
    ) in workers_q.iter_mut()
    {
        if carried.is_some()
            || health.is_disabled(&cfg.health)
            || health.is_destroyed()
            || power.is_offline()
        {
            // Release parking slot if disabled/offline
            if let Some(st) = task.parked_at.take() {
                effects.push(DeferredEffect::UnparkFrom {
                    station: st,
                    worker: w_entity,
                });
            }
            continue;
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

        // Helper closure: find nearest power charger (RechargeStation or deployed Hub)
        let nearest_charger = |from: Vec2| -> Option<(Entity, Vec2, f32)> {
            let mut best: Option<(Entity, Vec2, f32, f32)> = None;
            for b in &bldgs {
                if b.faction == faction && b.kind == BuildingKind::RechargeStation && b.power_eff > 0.05 {
                    let d = from.distance(b.pos);
                    if best.is_none_or(|x| d < x.3) {
                        best = Some((b.entity, b.pos, b.service_radius, d));
                    }
                }
            }
            for h in &hubs {
                if h.faction == faction {
                    let d = from.distance(h.pos);
                    if best.is_none_or(|x| d < x.3) {
                        best = Some((h.entity, h.pos, cfg.power.hub_service_radius, d));
                    }
                }
            }
            best.map(|(e, p, r, _)| (e, p, r))
        };

        let nearest_power_plant = |from: Vec2| -> Option<(Entity, Vec2, f32)> {
            bldgs
                .iter()
                .filter(|b| b.faction == faction && b.kind == BuildingKind::PowerPlant)
                .min_by(|a, b| from.distance(a.pos).total_cmp(&from.distance(b.pos)))
                .map(|b| (b.entity, b.pos, b.radius + stats.body_radius + 10.0))
        };

        // Check dynamic return-to-base power threshold (design.txt L86, L58, L59)
        let needs_recharge = if kind == DroneKind::Recharge {
            let return_cost = nearest_power_plant(pos)
                .map(|(_, pp, _)| {
                    (pos.distance(pp) / speed.max(1.0))
                        * stats.move_power_drain
                        * cfg.power.return_power_safety_margin
                })
                .unwrap_or(0.0);
            let reserve = (power.max * cfg.power.support_return_reserve_fraction).max(return_cost);
            power.current <= reserve
        } else {
            let base_thresh = if kind == DroneKind::Repair {
                cfg.power
                    .worker_recharge_threshold
                    .max(cfg.power.support_return_reserve_fraction)
            } else {
                cfg.power.worker_recharge_threshold
            };
            let return_cost = nearest_charger(pos)
                .map(|(_, cp, _)| {
                    (pos.distance(cp) / speed.max(1.0))
                        * stats.move_power_drain
                        * cfg.power.return_power_safety_margin
                })
                .unwrap_or(0.0);
            let thresh_power = (power.max * base_thresh).max(return_cost);
            power.current <= thresh_power
        };

        // Interrupt non-charging task if power hits threshold
        if needs_recharge
            && !matches!(
                task.state,
                WorkerBehavior::SeekingRecharge(_)
                    | WorkerBehavior::DockingPowerPlant(_)
                    | WorkerBehavior::Parked(_)
            )
            && task.carrying_unit.is_none()
        {
            if let Some(st) = task.parked_at.take() {
                effects.push(DeferredEffect::UnparkFrom {
                    station: st,
                    worker: w_entity,
                });
            }
            if kind == DroneKind::Recharge {
                if let Some((pp, _, _)) = nearest_power_plant(pos) {
                    task.state = WorkerBehavior::DockingPowerPlant(pp);
                }
            } else if let Some((ch, _, _)) = nearest_charger(pos) {
                task.state = WorkerBehavior::SeekingRecharge(ch);
            }
        }

        // Handle active recharge states
        if let WorkerBehavior::SeekingRecharge(target) = task.state {
            let target_info = bldgs
                .iter()
                .find(|b| b.entity == target && b.kind == BuildingKind::RechargeStation && b.power_eff > 0.05)
                .map(|b| (b.pos, b.service_radius))
                .or_else(|| {
                    hubs.iter()
                        .find(|h| h.entity == target)
                        .map(|h| (h.pos, cfg.power.hub_service_radius))
                });
            if power.fraction() >= 0.95 {
                task.state = WorkerBehavior::Idle;
            } else if let Some((tpos, srad)) = target_info {
                if pos.distance(tpos) > srad * 0.72 {
                    pos = move_toward(&nav, &mut nav_path, pos, tpos, speed, dt, &cfg, stats.body_radius);
                    moved.moved = true;
                }
                tf.translation.x = pos.x;
                tf.translation.y = pos.y;
                continue;
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }

        if let WorkerBehavior::DockingPowerPlant(plant) = task.state {
            if power.fraction() >= 0.98 {
                task.state = WorkerBehavior::Idle;
            } else if let Some(b) = bldgs.iter().find(|b| b.entity == plant) {
                let dock_dist = b.radius + stats.body_radius + 16.0;
                if pos.distance(b.pos) > dock_dist {
                    pos = move_toward(&nav, &mut nav_path, pos, b.pos, speed, dt, &cfg, stats.body_radius);
                    moved.moved = true;
                } else {
                    power.current = (power.current + cfg.power.power_plant_dock_charge_rate * dt)
                        .min(power.max);
                }
                tf.translation.x = pos.x;
                tf.translation.y = pos.y;
                continue;
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }

        // If Idle or Parked or MovingToPark, try to acquire a job first
        let is_unassigned = matches!(
            task.state,
            WorkerBehavior::Idle | WorkerBehavior::Parked(_) | WorkerBehavior::MovingToPark(_)
        );

        if is_unassigned {
            let new_job = match kind {
                DroneKind::Constructor => pick_constructor_job(
                    faction, pos, &inv, &bldgs, &hubs, &sites,
                ),
                DroneKind::Miner => pick_miner_job(faction, pos, &inv, &bldgs, &ores, &fog),
                DroneKind::Transport => {
                    if let Some(&assign) = transport_assign {
                        let exists = bldgs
                            .iter()
                            .any(|b| b.entity == assign.building && b.faction == faction)
                            || hubs
                                .iter()
                                .any(|h| h.entity == assign.building && h.faction == faction);
                        if !exists {
                            commands.entity(w_entity).remove::<TransportAssignment>();
                            pick_transport_job(faction, pos, &inv, &bldgs, &hubs)
                        } else {
                            pick_assigned_transport_job(faction, pos, &inv, &bldgs, &hubs, assign)
                        }
                    } else {
                        pick_transport_job(faction, pos, &inv, &bldgs, &hubs)
                    }
                }
                DroneKind::Recharge => pick_recharge_job(
                    faction,
                    pos,
                    &power,
                    &cfg,
                    &bldgs,
                    &all_units,
                    &mut claimed_recharge,
                ),
                DroneKind::Repair => pick_repair_job(
                    faction,
                    pos,
                    &inv,
                    &bldgs,
                    &hubs,
                    &all_units,
                    &mut claimed_repair,
                ),
                DroneKind::Ammo => pick_ammo_job(
                    faction,
                    pos,
                    &inv,
                    &bldgs,
                    &hubs,
                    &all_units,
                    &mut claimed_ammo,
                ),
                DroneKind::Hauler => pick_hauler_job(
                    faction,
                    pos,
                    &bldgs,
                    &all_units,
                    &mut claimed_haul,
                ),
                _ => None,
            };

            if let Some(job) = new_job {
                if let Some(st) = task.parked_at.take() {
                    effects.push(DeferredEffect::UnparkFrom {
                        station: st,
                        worker: w_entity,
                    });
                }
                task.state = job;
            } else {
                // No job: try to park at a ParkingStation
                match task.state {
                    WorkerBehavior::Parked(st) => {
                        if !bldgs.iter().any(|b| b.entity == st) {
                            task.state = WorkerBehavior::Idle;
                            task.parked_at = None;
                        }
                    }
                    WorkerBehavior::MovingToPark(st) => {
                        if let Some(b) = bldgs.iter().find(|b| b.entity == st) {
                            let park_dist = (b.radius + stats.body_radius + 14.0)
                                .min(b.service_radius * 0.95);
                            if pos.distance(b.pos) <= park_dist {
                                task.state = WorkerBehavior::Parked(st);
                                task.parked_at = Some(st);
                                effects.push(DeferredEffect::ParkAt {
                                    station: st,
                                    worker: w_entity,
                                });
                            } else {
                                pos = move_toward(&nav, &mut nav_path, pos, b.pos, speed, dt, &cfg, stats.body_radius);
                                moved.moved = true;
                            }
                        } else {
                            task.state = WorkerBehavior::Idle;
                        }
                    }
                    _ => {
                        // Find an available parking station accepting this drone kind
                        if let Some(st) = bldgs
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
                tf.translation.x = pos.x;
                tf.translation.y = pos.y;
                continue;
            }
        }

        // ---------------------------------------------------------------------
        // 3. Execute active worker job
        // ---------------------------------------------------------------------
        match task.state.clone() {
            WorkerBehavior::FetchingMetalForBuild { source, site } => {
                if !sites.iter().any(|s| s.entity == site) {
                    task.state = WorkerBehavior::Idle;
                } else if let Some((spos, srad)) = source_pos_and_radius(source, &bldgs, &hubs) {
                    if pos.distance(spos) > srad + stats.body_radius + 16.0 {
                        pos = move_toward(&nav, &mut nav_path, pos, spos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        let want = inv.free_space();
                        let taken = take_from_source(
                            source,
                            ResourceKind::Metal,
                            want,
                            &mut bldgs_q,
                            &mut hubs_q,
                        );
                        inv.add_unfiltered(ResourceKind::Metal, taken);
                        if inv.amount(ResourceKind::Metal) > 0.1 {
                            task.state = WorkerBehavior::BuildingSite(site);
                        } else {
                            task.state = WorkerBehavior::Idle;
                        }
                    }
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            }
            WorkerBehavior::BuildingSite(site_e) => {
                if let Ok((_, _, stf, sbr, mut site)) = sites_q.get_mut(site_e) {
                    let spos = stf.translation.truncate();
                    let build_range = sbr.0 + stats.body_radius + 16.0;
                    if pos.distance(spos) > build_range {
                        pos = move_toward(&nav, &mut nav_path, pos, spos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        let need = (site.metal_required - site.metal_delivered).max(0.0);
                        if need > 0.01 {
                            let give = inv.take(ResourceKind::Metal, need);
                            site.metal_delivered += give;
                            if site.metal_required - site.metal_delivered > 0.01 {
                                task.state = WorkerBehavior::Idle; // fetch more metal
                            }
                        } else {
                            site.work_done += dt * health.mobility_multiplier(&cfg.health).max(0.4);
                            power.current =
                                (power.current - stats.build_power_drain * dt).max(0.0);
                            if site.work_done >= site.work_required {
                                task.state = WorkerBehavior::Idle;
                            }
                        }
                    }
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            }
            WorkerBehavior::Demolishing(bldg_e) => {
                if let Some(b) = bldgs.iter().find(|b| b.entity == bldg_e && b.has_demo) {
                    let range = b.radius + stats.body_radius + 16.0;
                    if pos.distance(b.pos) > range {
                        pos = move_toward(&nav, &mut nav_path, pos, b.pos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        effects.push(DeferredEffect::DemolishTick {
                            building: bldg_e,
                            dt,
                            faction,
                        });
                    }
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            }
            WorkerBehavior::Mining(ore_e) => {
                if inv.free_space() <= 0.5 {
                    task.state = WorkerBehavior::Idle;
                } else if let Ok((_, otf, mut ore)) = ore_q.get_mut(ore_e) {
                    let opos = otf.translation.truncate();
                    if ore.remaining <= 0.05 {
                        task.state = WorkerBehavior::Idle;
                    } else if pos.distance(opos) > cfg.map.ore_deposit_radius + stats.body_radius + 12.0 {
                        pos = move_toward(&nav, &mut nav_path, pos, opos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        let mined = (stats.mine_rate * dt)
                            .min(ore.remaining)
                            .min(inv.free_space());
                        ore.remaining -= mined;
                        inv.add_unfiltered(ResourceKind::Ore, mined);
                        if inv.free_space() <= 0.5 || ore.remaining <= 0.05 {
                            task.state = WorkerBehavior::Idle;
                        }
                    }
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            }
            WorkerBehavior::DepositingOre(dest_e) => {
                if inv.amount(ResourceKind::Ore) <= 0.05 {
                    task.state = WorkerBehavior::Idle;
                } else if let Ok((_, _, dest_bldg, dtf, dbr, _, _, mut dinv, _, _, _)) =
                    bldgs_q.get_mut(dest_e)
                {
                    let dpos = dtf.translation.truncate();
                    if pos.distance(dpos) > dbr.0 + stats.body_radius + 16.0 {
                        pos = move_toward(&nav, &mut nav_path, pos, dpos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        let carry = inv.amount(ResourceKind::Ore);
                        let deposited = if dest_bldg.kind == BuildingKind::Smelter {
                            dinv.add_unfiltered(ResourceKind::Ore, carry)
                        } else {
                            dinv.add(ResourceKind::Ore, carry)
                        };
                        inv.take(ResourceKind::Ore, deposited);
                        task.state = WorkerBehavior::Idle;
                    }
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            }
            WorkerBehavior::TransportPickup {
                source,
                dest,
                resource,
                amount,
            } => {
                if let Some((spos, srad)) = source_pos_and_radius(source, &bldgs, &hubs) {
                    if pos.distance(spos) > srad + stats.body_radius + 16.0 {
                        pos = move_toward(&nav, &mut nav_path, pos, spos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        // Re-check live free space at destination so we never overload cargo that won't fit
                        let dest_live_space = if let Ok((_, _, dbldg, _, _, _, _, dinv, _, _, _)) =
                            bldgs_q.get(dest)
                        {
                            if (dbldg.kind == BuildingKind::Warehouse
                                || dbldg.kind == BuildingKind::AmmoDepot)
                                && !dinv.accepts(resource)
                            {
                                0.0
                            } else {
                                dinv.free_space_for(resource)
                            }
                        } else if let Ok((_, _, _, _, _, hinv)) = hubs_q.get(dest) {
                            hinv.free_space_for(resource)
                        } else {
                            0.0
                        };
                        let want = amount.min(inv.free_space()).min(dest_live_space);
                        if want <= 0.1 {
                            task.state = WorkerBehavior::Idle;
                        } else {
                            let taken = take_from_source(
                                source,
                                resource,
                                want,
                                &mut bldgs_q,
                                &mut hubs_q,
                            );
                            inv.add_unfiltered(resource, taken);
                            if inv.amount(resource) > 0.1 {
                                task.state = WorkerBehavior::TransportDeliver { dest, resource };
                            } else {
                                task.state = WorkerBehavior::Idle;
                            }
                        }
                    }
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            }
            WorkerBehavior::TransportDeliver { dest, resource } => {
                let carry = inv.amount(resource);
                if carry <= 0.05 {
                    task.state = WorkerBehavior::Idle;
                } else if let Ok((_, _, bldg, dtf, dbr, _, _, mut dinv, _, _, _)) =
                    bldgs_q.get_mut(dest)
                {
                    let dpos = dtf.translation.truncate();
                    if pos.distance(dpos) > dbr.0 + stats.body_radius + 16.0 {
                        pos = move_toward(&nav, &mut nav_path, pos, dpos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        let delivered = if bldg.kind == BuildingKind::Warehouse
                            || bldg.kind == BuildingKind::AmmoDepot
                        {
                            dinv.add(resource, carry)
                        } else {
                            dinv.add_unfiltered(resource, carry)
                        };
                        inv.take(resource, delivered);
                        task.state = WorkerBehavior::Idle;
                    }
                } else if let Ok((_, _, htf, _, _, mut hinv)) = hubs_q.get_mut(dest) {
                    let dpos = htf.translation.truncate();
                    let hrad = cfg.drones.hub.body_radius;
                    if pos.distance(dpos) > hrad + stats.body_radius + 16.0 {
                        pos = move_toward(&nav, &mut nav_path, pos, dpos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        let delivered = hinv.add_unfiltered(resource, carry);
                        inv.take(resource, delivered);
                        task.state = WorkerBehavior::Idle;
                    }
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            }
            WorkerBehavior::RechargingUnit(target_e) => {
                if let Some(u) = all_units.iter().find(|u| u.entity == target_e) {
                    if u.power_frac >= 0.96 || u.is_carried {
                        task.state = WorkerBehavior::Idle;
                    } else if pos.distance(u.pos) > stats.service_radius * 0.85 {
                        pos = move_toward(&nav, &mut nav_path, pos, u.pos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        let give = (stats.service_rate * dt).min(power.current);
                        power.current = (power.current - give).max(0.0);
                        effects.push(DeferredEffect::PowerUnit {
                            target: target_e,
                            amount: give,
                        });
                    }
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            }
            WorkerBehavior::RefillingRepairMetal(src_e) => {
                if inv.free_space() <= 1.0 {
                    task.state = WorkerBehavior::Idle;
                } else if let Some((spos, srad)) = source_pos_and_radius(src_e, &bldgs, &hubs) {
                    if pos.distance(spos) > srad + stats.body_radius + 16.0 {
                        pos = move_toward(&nav, &mut nav_path, pos, spos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        let want = inv.free_space();
                        let taken = take_from_source(
                            src_e,
                            ResourceKind::Metal,
                            want,
                            &mut bldgs_q,
                            &mut hubs_q,
                        );
                        inv.add_unfiltered(ResourceKind::Metal, taken);
                        task.state = WorkerBehavior::Idle;
                    }
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            }
            WorkerBehavior::RepairingTarget(target_e) => {
                if inv.amount(ResourceKind::Metal) < 0.2 {
                    task.state = WorkerBehavior::Idle;
                } else if let Some(u) = all_units.iter().find(|u| u.entity == target_e) {
                    // Cut off at Moderate damage; cannot repair Heavy/disabled (design.txt L74, L82)
                    if !matches!(u.health_tier, DamageTier::Minor | DamageTier::Moderate)
                        || u.is_carried
                    {
                        task.state = WorkerBehavior::Idle;
                    } else if pos.distance(u.pos) > stats.service_radius * 0.85 {
                        pos = move_toward(&nav, &mut nav_path, pos, u.pos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        let max_hp = stats.service_rate * dt;
                        let metal_used = inv.take(ResourceKind::Metal, max_hp * stats.metal_per_hp);
                        let hp = metal_used / stats.metal_per_hp.max(0.001);
                        power.current = (power.current - hp * stats.power_per_hp).max(0.0);
                        effects.push(DeferredEffect::RepairUnit {
                            target: target_e,
                            amount: hp,
                        });
                    }
                } else if let Some(b) = bldgs.iter().find(|b| b.entity == target_e) {
                    if b.health >= b.max_health - 0.5 {
                        task.state = WorkerBehavior::Idle;
                    } else if pos.distance(b.pos) > stats.service_radius + b.radius * 0.5 {
                        pos = move_toward(&nav, &mut nav_path, pos, b.pos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        let max_hp = (stats.service_rate * dt).min(b.max_health - b.health);
                        let metal_used = inv.take(ResourceKind::Metal, max_hp * stats.metal_per_hp);
                        let hp = metal_used / stats.metal_per_hp.max(0.001);
                        power.current = (power.current - hp * stats.power_per_hp).max(0.0);
                        effects.push(DeferredEffect::RepairBuilding {
                            target: target_e,
                            amount: hp,
                        });
                    }
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            }
            WorkerBehavior::RefillingAmmo(src_e) => {
                if inv.free_space() <= 1.0 {
                    task.state = WorkerBehavior::Idle;
                } else if let Some((spos, srad)) = source_pos_and_radius(src_e, &bldgs, &hubs) {
                    if pos.distance(spos) > srad + stats.body_radius + 16.0 {
                        pos = move_toward(&nav, &mut nav_path, pos, spos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        // Withdraw a balanced mix of allowed available ammo types (design.txt L60)
                        let allowed_types: Vec<ResourceKind> = ResourceKind::ACTIVE_AMMO_TYPES
                            .iter()
                            .copied()
                            .filter(|ak| inv.accepts(*ak))
                            .collect();
                        if !allowed_types.is_empty() {
                            let target_per_type = inv.capacity / allowed_types.len() as f32;
                            // First pass: bring each allowed type up to balanced share
                            for &ak in &allowed_types {
                                let cur = inv.amount(ak);
                                let want = (target_per_type - cur).max(0.0).min(inv.free_space());
                                if want > 0.1 {
                                    let taken = take_from_source(
                                        src_e,
                                        ak,
                                        want,
                                        &mut bldgs_q,
                                        &mut hubs_q,
                                    );
                                    inv.add_unfiltered(ak, taken);
                                }
                            }
                            // Second pass: top off any remaining space with whatever allowed ammo is available
                            for &ak in &allowed_types {
                                let want = inv.free_space();
                                if want <= 0.1 {
                                    break;
                                }
                                let taken = take_from_source(
                                    src_e,
                                    ak,
                                    want,
                                    &mut bldgs_q,
                                    &mut hubs_q,
                                );
                                inv.add_unfiltered(ak, taken);
                            }
                        }
                        task.state = WorkerBehavior::Idle;
                    }
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            }
            WorkerBehavior::ResupplyingUnit(target_e) => {
                if let Some(u) = all_units.iter().find(|u| u.entity == target_e) {
                    let Some(ak) = u.ammo_kind else {
                        task.state = WorkerBehavior::Idle;
                        tf.translation.x = pos.x;
                        tf.translation.y = pos.y;
                        continue;
                    };
                    if u.ammo_frac >= 0.96 || inv.amount(ak) <= 0.1 || u.is_carried {
                        task.state = WorkerBehavior::Idle;
                    } else if pos.distance(u.pos) > stats.service_radius * 0.85 {
                        pos = move_toward(&nav, &mut nav_path, pos, u.pos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        let give = inv.take(ak, stats.service_rate * dt);
                        effects.push(DeferredEffect::GiveAmmo {
                            target: target_e,
                            amount: give,
                        });
                    }
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            }
            WorkerBehavior::FetchingDisabledUnit(u_entity) => {
                if let Some(u) = all_units.iter().find(|u| u.entity == u_entity) {
                    if u.health_tier != DamageTier::Heavy || u.is_carried {
                        task.state = WorkerBehavior::Idle;
                    } else if pos.distance(u.pos) > stats.body_radius + 18.0 {
                        pos = move_toward(&nav, &mut nav_path, pos, u.pos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else if let Some(st) = bldgs
                        .iter()
                        .filter(|b| b.faction == faction && b.kind == BuildingKind::RepairStation)
                        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                    {
                        task.carrying_unit = Some(u_entity);
                        task.state = WorkerBehavior::DeliveringDisabledUnit {
                            unit: u_entity,
                            station: st.entity,
                        };
                        effects.push(DeferredEffect::AttachCarry {
                            unit: u_entity,
                            hauler: w_entity,
                        });
                    } else {
                        task.state = WorkerBehavior::Idle;
                    }
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            }
            WorkerBehavior::DeliveringDisabledUnit { unit, station } => {
                if let Some(st) = bldgs.iter().find(|b| b.entity == station) {
                    let drop_dist = (st.radius + stats.body_radius + 16.0)
                        .min(st.service_radius * 0.90);
                    if pos.distance(st.pos) > drop_dist {
                        pos = move_toward(&nav, &mut nav_path, pos, st.pos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        task.carrying_unit = None;
                        task.state = WorkerBehavior::Idle;
                        let drop_dir = (pos - st.pos).normalize_or_zero();
                        let dir = if drop_dir.length_squared() < 0.01 { Vec2::X } else { drop_dir };
                        effects.push(DeferredEffect::DropCarry {
                            unit,
                            pos: st.pos + dir * (st.radius + 18.0),
                        });
                    }
                } else {
                    // Repair station destroyed; drop unit in place
                    task.carrying_unit = None;
                    task.state = WorkerBehavior::Idle;
                    effects.push(DeferredEffect::DropCarry { unit, pos });
                }
            }
            _ => {}
        }

        tf.translation.x = pos.x;
        tf.translation.y = pos.y;
    }

    // -------------------------------------------------------------------------
    // 4. Apply deferred cross-entity effects cleanly
    // -------------------------------------------------------------------------
    for eff in effects {
        match eff {
            DeferredEffect::PowerUnit { target, amount } => {
                if let Ok((_, _, _, _, _, mut p, _, _)) = combat_q.get_mut(target) {
                    p.current = (p.current + amount).min(p.max);
                } else if let Ok((_, _, _, _, _, mut p, _, _, _, _, _, _)) = workers_q.get_mut(target) {
                    p.current = (p.current + amount).min(p.max);
                }
            }
            DeferredEffect::RepairUnit { target, amount } => {
                if let Ok((_, _, _, _, mut h, _, _, _)) = combat_q.get_mut(target) {
                    h.current = (h.current + amount).min(h.max);
                } else if let Ok((_, _, _, _, mut h, _, _, _, _, _, _, _)) = workers_q.get_mut(target) {
                    h.current = (h.current + amount).min(h.max);
                }
            }
            DeferredEffect::RepairBuilding { target, amount } => {
                if let Ok((_, _, _, _, _, mut h, _, _, _, _, _)) = bldgs_q.get_mut(target) {
                    h.current = (h.current + amount).min(h.max);
                }
            }
            DeferredEffect::GiveAmmo { target, amount } => {
                if let Ok((_, _, _, _, _, _, mut c, _)) = combat_q.get_mut(target) {
                    c.ammo = (c.ammo + amount).min(c.max_ammo);
                    if c.ammo >= c.max_ammo * 0.65 {
                        c.ready_to_deploy = true;
                    }
                }
            }
            DeferredEffect::ParkAt { station, worker } => {
                if let Ok((_, _, _, _, _, _, _, _, _, Some(mut p), _)) = bldgs_q.get_mut(station) {
                    if !p.parked.contains(&worker) {
                        p.parked.push(worker);
                    }
                }
            }
            DeferredEffect::UnparkFrom { station, worker } => {
                if let Ok((_, _, _, _, _, _, _, _, _, Some(mut p), _)) = bldgs_q.get_mut(station) {
                    p.parked.retain(|&e| e != worker);
                }
            }
            DeferredEffect::AttachCarry { unit, hauler } => {
                commands.entity(unit).insert(CarriedBy(hauler));
            }
            DeferredEffect::DropCarry { unit, pos } => {
                commands.entity(unit).remove::<CarriedBy>();
                if let Ok((_, _, _, mut tf, _, _, _, _)) = combat_q.get_mut(unit) {
                    tf.translation.x = pos.x;
                    tf.translation.y = pos.y;
                } else if let Ok((_, _, _, mut tf, _, _, _, _, _, _, _, _)) = workers_q.get_mut(unit) {
                    tf.translation.x = pos.x;
                    tf.translation.y = pos.y;
                }
            }
            DeferredEffect::DemolishTick {
                building,
                dt: ddt,
                faction,
            } => {
                let mut finished_refund: Option<f32> = None;
                if let Ok((_, _, bldg, _, _, _, _, _, Some(mut demo), _, _)) =
                    bldgs_q.get_mut(building)
                {
                    demo.progress += ddt;
                    if demo.progress >= demo.duration {
                        let cost = bldg.kind.stats(&cfg).metal_cost;
                        finished_refund = Some(cost * cfg.health.demolition_refund_fraction);
                    }
                }
                if let Some(refund) = finished_refund {
                    commands.entity(building).despawn();
                    // Refund metal to nearest accepting Warehouse or deployed Hub
                    let mut rem = refund;
                    for (_, bf, bb, _, _, _, _, mut binv, _, _, _) in bldgs_q.iter_mut() {
                        if *bf == faction && bb.kind == BuildingKind::Warehouse && rem > 0.01 {
                            rem -= binv.add(ResourceKind::Metal, rem);
                        }
                    }
                    if rem > 0.01 {
                        for (_, hf, _, hstate, _, mut hinv) in hubs_q.iter_mut() {
                            if *hf == faction && hstate.mode == HubMode::Building {
                                rem -= hinv.add_unfiltered(ResourceKind::Metal, rem);
                            }
                        }
                    }
                }
            }
        }
    }
}

// =============================================================================
// Helper Functions
// =============================================================================

fn move_toward(
    nav: &NavGrid,
    nav_path: &mut NavPath,
    pos: Vec2,
    target: Vec2,
    speed: f32,
    dt: f32,
    cfg: &GameConfig,
    margin: f32,
) -> Vec2 {
    steer_with_nav(nav, nav_path, pos, target, speed, dt, cfg, margin).0
}

fn source_pos_and_radius(
    entity: Entity,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
) -> Option<(Vec2, f32)> {
    bldgs
        .iter()
        .find(|b| b.entity == entity)
        .map(|b| (b.pos, b.radius))
        .or_else(|| {
            hubs.iter()
                .find(|h| h.entity == entity)
                .map(|h| (h.pos, h.radius))
        })
}

fn take_from_source(
    entity: Entity,
    kind: ResourceKind,
    amount: f32,
    bldgs_q: &mut Query<
        (
            Entity,
            &Faction,
            &Building,
            &Transform,
            &BodyRadius,
            &mut Health,
            &PowerStatus,
            &mut Inventory,
            Option<&mut DemolitionOrder>,
            Option<&mut ParkingStationState>,
            Option<&ProductionPaused>,
        ),
        Without<Drone>,
    >,
    hubs_q: &mut Query<
        (Entity, &Faction, &Transform, &HubState, &ProductionPaused, &mut Inventory),
        (With<Drone>, Without<Building>, Without<WorkerTask>, Without<CombatUnit>),
    >,
) -> f32 {
    if let Ok((_, _, _, _, _, _, _, mut inv, _, _, _)) = bldgs_q.get_mut(entity) {
        return inv.take(kind, amount);
    }
    if let Ok((_, _, _, _, _, mut inv)) = hubs_q.get_mut(entity) {
        return inv.take(kind, amount);
    }
    0.0
}

fn find_metal_source(
    faction: Faction,
    pos: Vec2,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    min_amount: f32,
) -> Option<Entity> {
    let mut best: Option<(Entity, f32)> = None;
    for b in bldgs {
        if b.faction == faction && b.kind == BuildingKind::Warehouse && b.metal >= min_amount {
            let d = pos.distance(b.pos);
            if best.is_none_or(|x| d < x.1) {
                best = Some((b.entity, d));
            }
        }
    }
    for h in hubs {
        if h.faction == faction && h.metal >= min_amount {
            let d = pos.distance(h.pos);
            if best.is_none_or(|x| d < x.1) {
                best = Some((h.entity, d));
            }
        }
    }
    best.map(|(e, _)| e)
}

fn pick_constructor_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
) -> Option<WorkerBehavior> {
    // 1. Check demolition orders first
    if let Some(b) = bldgs
        .iter()
        .filter(|b| b.faction == faction && b.has_demo)
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
    {
        return Some(WorkerBehavior::Demolishing(b.entity));
    }

    // 2. Strict FIFO order for queued construction sites (design.txt L48)
    let site = sites.iter().find(|s| s.faction == faction)?;
    if site.metal_needed > 0.01 {
        if inv.amount(ResourceKind::Metal) > 0.1 {
            return Some(WorkerBehavior::BuildingSite(site.entity));
        }
        let src = find_metal_source(faction, pos, bldgs, hubs, 1.0).or_else(|| {
            bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction && b.kind == BuildingKind::Smelter && b.metal >= 1.0
                })
                .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                .map(|b| b.entity)
        })?;
        return Some(WorkerBehavior::FetchingMetalForBuild {
            source: src,
            site: site.entity,
        });
    }
    Some(WorkerBehavior::BuildingSite(site.entity))
}

fn pick_miner_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    ores: &[OreSnap],
    fog: &FogOfWar,
) -> Option<WorkerBehavior> {
    let carrying_ore = inv.amount(ResourceKind::Ore);

    // Prefer depositing directly at the nearest Smelter with input space;
    // fall back to the nearest Warehouse accepting Ore if Smelters are full or absent.
    let dropoff = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction && b.kind == BuildingKind::Smelter && b.ore_free_space >= 1.0
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        .or_else(|| {
            bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && b.kind == BuildingKind::Warehouse
                        && b.accepts_ore
                        && b.ore_free_space >= 1.0
                })
                .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        });

    if inv.free_space() <= 0.5 && carrying_ore > 0.1 {
        return dropoff.map(|d| WorkerBehavior::DepositingOre(d.entity));
    }

    // Find nearest revealed ore deposit
    let deposit = ores
        .iter()
        .filter(|o| o.remaining > 0.05 && fog.is_revealed(faction, o.pos))
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));

    if let Some(d) = deposit {
        if dropoff.is_some() || inv.free_space() > 0.5 {
            return Some(WorkerBehavior::Mining(d.entity));
        }
    }

    if carrying_ore > 0.1 {
        return dropoff.map(|d| WorkerBehavior::DepositingOre(d.entity));
    }
    None
}

/// Dedicated job selector for a Transport Drone manually assigned to a single building.
/// Strictly ignores all jobs unrelated to `assign.building` and `assign.focus`.
fn pick_assigned_transport_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    assign: TransportAssignment,
) -> Option<WorkerBehavior> {
    let target_bldg = bldgs
        .iter()
        .find(|b| b.entity == assign.building && b.faction == faction);
    let target_hub = hubs
        .iter()
        .find(|h| h.entity == assign.building && h.faction == faction);

    // 0. Deliver any already-carried cargo relevant to this assignment first
    for &res in &ResourceKind::ALL {
        if inv.amount(res) <= 0.1 {
            continue;
        }
        // If focus includes Input and our assigned building accepts this resource as input -> deliver to it
        if assign.focus.includes_input() {
            if let Some(tb) = target_bldg {
                let wants_input = match tb.kind {
                    BuildingKind::Smelter => res == ResourceKind::Ore && tb.ore_free_space >= 1.0,
                    BuildingKind::DroneFactory
                    | BuildingKind::AmmoFactory
                    | BuildingKind::RepairStation => {
                        res == ResourceKind::Metal && tb.metal_free_space >= 1.0
                    }
                    BuildingKind::AmmoDepot => {
                        res.is_ammo() && tb.accepts_ammo.contains(&res) && tb.free_space >= 1.0
                    }
                    BuildingKind::Warehouse => {
                        tb.free_space >= 1.0
                            && ((res == ResourceKind::Ore && tb.accepts_ore)
                                || (res == ResourceKind::Metal && tb.accepts_metal)
                                || (res.is_ammo() && tb.accepts_ammo.contains(&res)))
                    }
                    _ => false,
                };
                if wants_input {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: tb.entity,
                        resource: res,
                    });
                }
            } else if let Some(th) = target_hub {
                if res == ResourceKind::Metal && th.free_space >= 1.0 {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: th.entity,
                        resource: res,
                    });
                }
            }
        }

        // If focus includes Output -> deliver carried output to nearest valid non-self destination
        if assign.focus.includes_output() {
            if res.is_ammo() {
                if let Some(d) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.entity != assign.building
                            && b.kind == BuildingKind::AmmoDepot
                            && b.accepts_ammo.contains(&res)
                            && b.free_space >= 1.0
                    })
                    .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: d.entity,
                        resource: res,
                    });
                }
            }
            if let Some(w) = bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && b.entity != assign.building
                        && b.kind == BuildingKind::Warehouse
                        && b.free_space >= 1.0
                        && ((res == ResourceKind::Ore && b.accepts_ore)
                            || (res == ResourceKind::Metal && b.accepts_metal)
                            || (res.is_ammo() && b.accepts_ammo.contains(&res)))
                })
                .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            {
                return Some(WorkerBehavior::TransportDeliver {
                    dest: w.entity,
                    resource: res,
                });
            }
            if res == ResourceKind::Metal {
                if let Some(c) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.entity != assign.building
                            && b.metal_free_space >= 1.0
                            && matches!(
                                b.kind,
                                BuildingKind::DroneFactory
                                    | BuildingKind::AmmoFactory
                                    | BuildingKind::RepairStation
                            )
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.metal.total_cmp(&b.metal))
                    })
                {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: c.entity,
                        resource: res,
                    });
                }
            } else if res == ResourceKind::Ore {
                if let Some(s) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.entity != assign.building
                            && b.kind == BuildingKind::Smelter
                            && b.ore_free_space >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.ore.total_cmp(&b.ore))
                    })
                {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: s.entity,
                        resource: res,
                    });
                }
            }
        }
    }

    if inv.free_space() < 5.0 {
        return None;
    }

    // 1. INPUT jobs for the assigned building
    if assign.focus.includes_input() {
        if let Some(tb) = target_bldg {
            match tb.kind {
                BuildingKind::Smelter if tb.ore_free_space >= 5.0 => {
                    if let Some(wh) = bldgs
                        .iter()
                        .filter(|b| {
                            b.faction == faction
                                && b.kind == BuildingKind::Warehouse
                                && b.ore >= 1.0
                        })
                        .min_by(|a, b| tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos)))
                    {
                        return Some(WorkerBehavior::TransportPickup {
                            source: wh.entity,
                            dest: tb.entity,
                            resource: ResourceKind::Ore,
                            amount: tb.ore_free_space.min(45.0),
                        });
                    }
                }
                BuildingKind::DroneFactory
                | BuildingKind::AmmoFactory
                | BuildingKind::RepairStation
                    if tb.metal_free_space >= 5.0 =>
                {
                    let src = bldgs
                        .iter()
                        .filter(|b| {
                            b.faction == faction
                                && b.kind == BuildingKind::Warehouse
                                && b.metal >= 1.0
                        })
                        .min_by(|a, b| tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos)))
                        .map(|b| (b.entity, b.metal))
                        .or_else(|| {
                            bldgs
                                .iter()
                                .filter(|b| {
                                    b.faction == faction
                                        && b.kind == BuildingKind::Smelter
                                        && b.metal >= 5.0
                                })
                                .min_by(|a, b| {
                                    tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos))
                                })
                                .map(|b| (b.entity, b.metal))
                        })
                        .or_else(|| {
                            hubs.iter()
                                .find(|h| {
                                    h.faction == faction
                                        && (h.metal - h.queued_metal_needed) > 20.0
                                })
                                .map(|h| (h.entity, (h.metal - h.queued_metal_needed).max(0.0)))
                        });
                    if let Some((src_e, avail)) = src {
                        return Some(WorkerBehavior::TransportPickup {
                            source: src_e,
                            dest: tb.entity,
                            resource: ResourceKind::Metal,
                            amount: tb.metal_free_space.min(avail).min(45.0),
                        });
                    }
                }
                BuildingKind::AmmoDepot if tb.free_space >= 5.0 => {
                    // Pull accepted ammo from AmmoFactory or Warehouse into this Ammo Depot
                    for af in bldgs
                        .iter()
                        .filter(|b| b.faction == faction && b.kind == BuildingKind::AmmoFactory)
                    {
                        if let Some((&ak, &amt)) = af
                            .ammo_amounts
                            .iter()
                            .find(|(ak, a)| **a >= 5.0 && tb.accepts_ammo.contains(ak))
                        {
                            return Some(WorkerBehavior::TransportPickup {
                                source: af.entity,
                                dest: tb.entity,
                                resource: ak,
                                amount: amt.min(tb.free_space).min(45.0),
                            });
                        }
                    }
                    for wh in bldgs
                        .iter()
                        .filter(|b| b.faction == faction && b.kind == BuildingKind::Warehouse)
                    {
                        if let Some((&ak, &amt)) = wh
                            .ammo_amounts
                            .iter()
                            .find(|(ak, a)| **a >= 5.0 && tb.accepts_ammo.contains(ak))
                        {
                            return Some(WorkerBehavior::TransportPickup {
                                source: wh.entity,
                                dest: tb.entity,
                                resource: ak,
                                amount: amt.min(tb.free_space).min(45.0),
                            });
                        }
                    }
                }
                BuildingKind::Warehouse if tb.free_space >= 5.0 => {
                    // Pull accepted Smelter Metal or AmmoFactory Ammo into this Warehouse
                    if tb.accepts_metal {
                        if let Some(sm) = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.kind == BuildingKind::Smelter
                                    && b.metal >= 5.0
                            })
                            .max_by(|a, b| a.metal.total_cmp(&b.metal))
                        {
                            return Some(WorkerBehavior::TransportPickup {
                                source: sm.entity,
                                dest: tb.entity,
                                resource: ResourceKind::Metal,
                                amount: sm.metal.min(tb.free_space).min(45.0),
                            });
                        }
                    }
                    for af in bldgs
                        .iter()
                        .filter(|b| b.faction == faction && b.kind == BuildingKind::AmmoFactory)
                    {
                        if let Some((&ak, &amt)) = af
                            .ammo_amounts
                            .iter()
                            .find(|(ak, a)| **a >= 5.0 && tb.accepts_ammo.contains(ak))
                        {
                            return Some(WorkerBehavior::TransportPickup {
                                source: af.entity,
                                dest: tb.entity,
                                resource: ak,
                                amount: amt.min(tb.free_space).min(45.0),
                            });
                        }
                    }
                }
                _ => {}
            }
        } else if let Some(th) = target_hub {
            if th.queued_metal_needed > th.metal + 0.01 && th.free_space >= 1.0 {
                let deficit = (th.queued_metal_needed - th.metal).max(0.0);
                if let Some(src) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && (b.kind == BuildingKind::Warehouse || b.kind == BuildingKind::Smelter)
                            && b.metal >= 1.0
                    })
                    .min_by(|a, b| th.pos.distance(a.pos).total_cmp(&th.pos.distance(b.pos)))
                {
                    return Some(WorkerBehavior::TransportPickup {
                        source: src.entity,
                        dest: th.entity,
                        resource: ResourceKind::Metal,
                        amount: deficit.min(th.free_space).min(45.0),
                    });
                }
            }
        }
    }

    // 2. OUTPUT jobs for the assigned building
    if assign.focus.includes_output() {
        if let Some(tb) = target_bldg {
            match tb.kind {
                BuildingKind::Smelter if tb.metal >= 5.0 => {
                    let dest = bldgs
                        .iter()
                        .filter(|b| {
                            b.faction == faction
                                && b.kind == BuildingKind::Warehouse
                                && b.accepts_metal
                                && b.free_space >= 5.0
                        })
                        .min_by(|a, b| tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos)))
                        .map(|b| (b.entity, b.free_space))
                        .or_else(|| {
                            bldgs
                                .iter()
                                .filter(|b| {
                                    b.faction == faction
                                        && b.metal_free_space >= 5.0
                                        && matches!(
                                            b.kind,
                                            BuildingKind::DroneFactory
                                                | BuildingKind::AmmoFactory
                                                | BuildingKind::RepairStation
                                        )
                                })
                                .min_by(|a, b| {
                                    (a.is_paused as u8)
                                        .cmp(&(b.is_paused as u8))
                                        .then_with(|| a.metal.total_cmp(&b.metal))
                                })
                                .map(|b| (b.entity, b.metal_free_space))
                        });
                    if let Some((dest_e, space)) = dest {
                        return Some(WorkerBehavior::TransportPickup {
                            source: tb.entity,
                            dest: dest_e,
                            resource: ResourceKind::Metal,
                            amount: tb.metal.min(space).min(45.0),
                        });
                    }
                }
                BuildingKind::AmmoFactory => {
                    if let Some((&ak, &amt)) = tb.ammo_amounts.iter().find(|(_, a)| **a >= 5.0) {
                        let dest = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.kind == BuildingKind::AmmoDepot
                                    && b.accepts_ammo.contains(&ak)
                                    && b.free_space >= 5.0
                            })
                            .min_by(|a, b| tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos)))
                            .or_else(|| {
                                bldgs
                                    .iter()
                                    .filter(|b| {
                                        b.faction == faction
                                            && b.kind == BuildingKind::Warehouse
                                            && b.accepts_ammo.contains(&ak)
                                            && b.free_space >= 5.0
                                    })
                                    .min_by(|a, b| {
                                        tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos))
                                    })
                            });
                        if let Some(d) = dest {
                            return Some(WorkerBehavior::TransportPickup {
                                source: tb.entity,
                                dest: d.entity,
                                resource: ak,
                                amount: amt.min(d.free_space).min(45.0),
                            });
                        }
                    }
                }
                BuildingKind::Warehouse => {
                    // Evacuate rejected items first, then distribute Metal / Ore / Ammo out
                    for &(res, amt) in &tb.rejected_resources {
                        if amt < 1.0 {
                            continue;
                        }
                        let dest = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.entity != tb.entity
                                    && ((res.is_ammo()
                                        && b.kind == BuildingKind::AmmoDepot
                                        && b.accepts_ammo.contains(&res)
                                        && b.free_space >= 1.0)
                                        || (b.kind == BuildingKind::Warehouse
                                            && b.free_space >= 1.0
                                            && ((res == ResourceKind::Ore && b.accepts_ore)
                                                || (res == ResourceKind::Metal && b.accepts_metal)
                                                || (res.is_ammo()
                                                    && b.accepts_ammo.contains(&res)))))
                            })
                            .min_by(|a, b| tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos)));
                        if let Some(d) = dest {
                            return Some(WorkerBehavior::TransportPickup {
                                source: tb.entity,
                                dest: d.entity,
                                resource: res,
                                amount: amt.min(d.free_space).min(45.0),
                            });
                        }
                    }
                    if tb.metal >= 5.0 {
                        if let Some(hub) = hubs.iter().find(|h| {
                            h.faction == faction
                                && !h.is_paused
                                && h.queued_metal_needed > h.metal + 0.01
                                && h.free_space >= 1.0
                        }) {
                            let def = (hub.queued_metal_needed - hub.metal).max(0.0);
                            return Some(WorkerBehavior::TransportPickup {
                                source: tb.entity,
                                dest: hub.entity,
                                resource: ResourceKind::Metal,
                                amount: def.min(hub.free_space).min(45.0),
                            });
                        }
                        if let Some(c) = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.metal_free_space >= 5.0
                                    && matches!(
                                        b.kind,
                                        BuildingKind::DroneFactory
                                            | BuildingKind::AmmoFactory
                                            | BuildingKind::RepairStation
                                    )
                            })
                            .min_by(|a, b| {
                                (a.is_paused as u8)
                                    .cmp(&(b.is_paused as u8))
                                    .then_with(|| a.metal.total_cmp(&b.metal))
                            })
                        {
                            return Some(WorkerBehavior::TransportPickup {
                                source: tb.entity,
                                dest: c.entity,
                                resource: ResourceKind::Metal,
                                amount: tb.metal.min(c.metal_free_space).min(45.0),
                            });
                        }
                    }
                    if tb.ore >= 5.0 {
                        if let Some(sm) = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.kind == BuildingKind::Smelter
                                    && b.ore_free_space >= 5.0
                            })
                            .min_by(|a, b| {
                                (a.is_paused as u8)
                                    .cmp(&(b.is_paused as u8))
                                    .then_with(|| a.ore.total_cmp(&b.ore))
                            })
                        {
                            return Some(WorkerBehavior::TransportPickup {
                                source: tb.entity,
                                dest: sm.entity,
                                resource: ResourceKind::Ore,
                                amount: tb.ore.min(sm.ore_free_space).min(45.0),
                            });
                        }
                    }
                    if let Some((&ak, &amt)) = tb.ammo_amounts.iter().find(|(_, a)| **a >= 5.0) {
                        if let Some(d) = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.kind == BuildingKind::AmmoDepot
                                    && b.accepts_ammo.contains(&ak)
                                    && b.free_space >= 5.0
                            })
                            .min_by(|a, b| tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos)))
                        {
                            return Some(WorkerBehavior::TransportPickup {
                                source: tb.entity,
                                dest: d.entity,
                                resource: ak,
                                amount: amt.min(d.free_space).min(45.0),
                            });
                        }
                    }
                }
                BuildingKind::AmmoDepot => {
                    for &(res, amt) in &tb.rejected_resources {
                        if amt < 1.0 {
                            continue;
                        }
                        if let Some(d) = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.entity != tb.entity
                                    && (b.kind == BuildingKind::AmmoDepot
                                        || b.kind == BuildingKind::Warehouse)
                                    && b.accepts_ammo.contains(&res)
                                    && b.free_space >= 1.0
                            })
                            .min_by(|a, b| tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos)))
                        {
                            return Some(WorkerBehavior::TransportPickup {
                                source: tb.entity,
                                dest: d.entity,
                                resource: res,
                                amount: amt.min(d.free_space).min(45.0),
                            });
                        }
                    }
                }
                _ => {}
            }
        } else if let Some(th) = target_hub {
            let surplus = (th.metal - th.queued_metal_needed).max(0.0);
            if surplus >= 5.0 {
                if let Some(c) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.metal_free_space >= 5.0
                            && matches!(
                                b.kind,
                                BuildingKind::DroneFactory
                                    | BuildingKind::AmmoFactory
                                    | BuildingKind::RepairStation
                                    | BuildingKind::Warehouse
                            )
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.metal.total_cmp(&b.metal))
                    })
                {
                    return Some(WorkerBehavior::TransportPickup {
                        source: th.entity,
                        dest: c.entity,
                        resource: ResourceKind::Metal,
                        amount: surplus.min(c.metal_free_space).min(45.0),
                    });
                }
            }
        }
    }

    // Strictly ignore all other buildings when assigned
    None
}

fn pick_transport_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
) -> Option<WorkerBehavior> {
    // 0. If already carrying something, deliver it to nearest valid destination
    for &res in &ResourceKind::ALL {
        if inv.amount(res) > 0.1 {
            // Highest priority for carried Metal: unpaused Hub with queued drones needing metal
            if res == ResourceKind::Metal {
                if let Some(hub) = hubs.iter().find(|h| {
                    h.faction == faction
                        && !h.is_paused
                        && h.queued_metal_needed > h.metal + 0.01
                        && h.free_space >= 1.0
                }) {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: hub.entity,
                        resource: res,
                    });
                }
            }
            if res.is_ammo() {
                if let Some(d) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.kind == BuildingKind::AmmoDepot
                            && b.accepts_ammo.contains(&res)
                            && b.free_space >= 1.0
                    })
                    .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: d.entity,
                        resource: res,
                    });
                }
            }
            if let Some(w) = bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && b.kind == BuildingKind::Warehouse
                        && b.free_space >= 1.0
                        && ((res == ResourceKind::Ore && b.accepts_ore)
                            || (res == ResourceKind::Metal && b.accepts_metal)
                            || (res.is_ammo() && b.accepts_ammo.contains(&res)))
                })
                .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            {
                return Some(WorkerBehavior::TransportDeliver {
                    dest: w.entity,
                    resource: res,
                });
            }
            // Fallback when Warehouse is full: deliver carried Metal/Ore straight to needing consumer
            if res == ResourceKind::Metal {
                if let Some(c) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.metal_free_space >= 1.0
                            && matches!(
                                b.kind,
                                BuildingKind::DroneFactory
                                    | BuildingKind::AmmoFactory
                                    | BuildingKind::RepairStation
                            )
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.metal.total_cmp(&b.metal))
                    })
                {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: c.entity,
                        resource: res,
                    });
                }
            } else if res == ResourceKind::Ore {
                if let Some(s) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.kind == BuildingKind::Smelter
                            && b.ore_free_space >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.ore.total_cmp(&b.ore))
                    })
                {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: s.entity,
                        resource: res,
                    });
                }
            }
            // If this item has no valid dropoff right now (e.g. Ammo Depot full & Warehouses exclude it),
            // do NOT freeze the transport if it still has free space to haul other resources!
            if inv.free_space() >= 10.0 {
                continue;
            }
            // Last-resort relief if completely full of undeliverable ammo: offload to Hub if space exists
            if res.is_ammo() {
                if let Some(hub) = hubs
                    .iter()
                    .find(|h| h.faction == faction && h.free_space >= 1.0)
                {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: hub.entity,
                        resource: res,
                    });
                }
            }
            return None;
        }
    }

    // Helper: feed Metal to Hub when drones are queued and Hub lacks enough Metal
    let try_feed_hub = |want_paused: bool| -> Option<WorkerBehavior> {
        let hub = hubs.iter().find(|h| {
            h.faction == faction
                && h.is_paused == want_paused
                && h.queued_metal_needed > h.metal + 0.01
                && h.free_space >= 1.0
        })?;
        let deficit = (hub.queued_metal_needed - hub.metal).max(0.0);
        // Prefer Warehouse; fall back to Smelter output if Warehouse is empty
        let src = bldgs
            .iter()
            .filter(|b| b.faction == faction && b.kind == BuildingKind::Warehouse && b.metal >= 1.0)
            .min_by(|a, b| hub.pos.distance(a.pos).total_cmp(&hub.pos.distance(b.pos)))
            .or_else(|| {
                bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction && b.kind == BuildingKind::Smelter && b.metal >= 5.0
                    })
                    .min_by(|a, b| hub.pos.distance(a.pos).total_cmp(&hub.pos.distance(b.pos)))
            })?;
        Some(WorkerBehavior::TransportPickup {
            source: src.entity,
            dest: hub.entity,
            resource: ResourceKind::Metal,
            amount: deficit.min(hub.free_space).min(45.0),
        })
    };

    // Helper: feed Metal to DroneFactory, AmmoFactory, RepairStation (filtering by paused state)
    let try_feed_metal_consumer = |want_paused: bool| -> Option<WorkerBehavior> {
        let dest = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && b.is_paused == want_paused
                    && b.metal_free_space >= 10.0
                    && match b.kind {
                        BuildingKind::DroneFactory => b.metal < 100.0,
                        BuildingKind::AmmoFactory => true,
                        BuildingKind::RepairStation => b.metal < 55.0,
                        _ => false,
                    }
            })
            .min_by(|a, b| a.metal.total_cmp(&b.metal))?;

        // Prefer Warehouse; fall back to Smelter output (prevents circular deadlock if Warehouses
        // fill up 100% with Ore), then Hub surplus (never stealing Metal reserved for Hub queue)
        let src = bldgs
            .iter()
            .filter(|b| b.faction == faction && b.kind == BuildingKind::Warehouse && b.metal >= 5.0)
            .min_by(|a, b| dest.pos.distance(a.pos).total_cmp(&dest.pos.distance(b.pos)))
            .map(|b| (b.entity, b.metal))
            .or_else(|| {
                bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.kind == BuildingKind::Smelter
                            && b.metal >= 5.0
                    })
                    .min_by(|a, b| dest.pos.distance(a.pos).total_cmp(&dest.pos.distance(b.pos)))
                    .map(|b| (b.entity, b.metal))
            })
            .or_else(|| {
                hubs.iter()
                    .find(|h| {
                        h.faction == faction && (h.metal - h.queued_metal_needed) > 60.0
                    })
                    .map(|h| (h.entity, (h.metal - h.queued_metal_needed - 20.0).max(0.0)))
            })?;

        if src.1 < 1.0 {
            return None;
        }
        Some(WorkerBehavior::TransportPickup {
            source: src.0,
            dest: dest.entity,
            resource: ResourceKind::Metal,
            amount: dest.metal_free_space.min(src.1).min(45.0),
        })
    };

    // Helper: feed Ore to Smelter from Warehouse (filtering by paused state)
    let try_feed_smelter = |want_paused: bool| -> Option<WorkerBehavior> {
        let smelter = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && b.kind == BuildingKind::Smelter
                    && b.is_paused == want_paused
                    && b.ore_free_space >= 10.0
            })
            .min_by(|a, b| a.ore.total_cmp(&b.ore))?;
        let wh = bldgs
            .iter()
            .filter(|b| b.faction == faction && b.kind == BuildingKind::Warehouse && b.ore >= 5.0)
            .min_by(|a, b| smelter.pos.distance(a.pos).total_cmp(&smelter.pos.distance(b.pos)))?;
        Some(WorkerBehavior::TransportPickup {
            source: wh.entity,
            dest: smelter.entity,
            resource: ResourceKind::Ore,
            amount: smelter.ore_free_space.min(45.0),
        })
    };

    // 1. HIGHEST PRIORITY: Feed active Hub when drones are queued and Metal is insufficient
    if let Some(job) = try_feed_hub(false) {
        return Some(job);
    }

    // 1b. Evacuate excluded resources from Warehouses & Ammo Depots to any acceptable destination
    for wh in bldgs.iter().filter(|b| {
        b.faction == faction
            && (b.kind == BuildingKind::Warehouse || b.kind == BuildingKind::AmmoDepot)
    }) {
        for &(res, amt) in &wh.rejected_resources {
            if amt < 1.0 {
                continue;
            }
            let dest_opt: Option<(Entity, f32)> = match res {
                ResourceKind::Ore => bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.kind == BuildingKind::Smelter
                            && b.ore_free_space >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| wh.pos.distance(a.pos).total_cmp(&wh.pos.distance(b.pos)))
                    })
                    .map(|b| (b.entity, b.ore_free_space))
                    .or_else(|| {
                        bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.entity != wh.entity
                                    && b.kind == BuildingKind::Warehouse
                                    && b.accepts_ore
                                    && b.free_space >= 1.0
                            })
                            .min_by(|a, b| wh.pos.distance(a.pos).total_cmp(&wh.pos.distance(b.pos)))
                            .map(|b| (b.entity, b.free_space))
                    }),
                ResourceKind::Metal => bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.entity != wh.entity
                            && b.kind == BuildingKind::Warehouse
                            && b.accepts_metal
                            && b.free_space >= 1.0
                    })
                    .min_by(|a, b| wh.pos.distance(a.pos).total_cmp(&wh.pos.distance(b.pos)))
                    .map(|b| (b.entity, b.free_space))
                    .or_else(|| {
                        bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.metal_free_space >= 1.0
                                    && matches!(
                                        b.kind,
                                        BuildingKind::DroneFactory
                                            | BuildingKind::AmmoFactory
                                            | BuildingKind::RepairStation
                                    )
                            })
                            .min_by(|a, b| {
                                (a.is_paused as u8)
                                    .cmp(&(b.is_paused as u8))
                                    .then_with(|| a.metal.total_cmp(&b.metal))
                            })
                            .map(|b| (b.entity, b.metal_free_space))
                    })
                    .or_else(|| {
                        hubs.iter()
                            .find(|h| h.faction == faction && h.free_space >= 1.0)
                            .map(|h| (h.entity, h.free_space))
                    }),
                ammo if ammo.is_ammo() => bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.entity != wh.entity
                            && b.kind == BuildingKind::AmmoDepot
                            && b.accepts_ammo.contains(&ammo)
                            && b.free_space >= 1.0
                    })
                    .min_by(|a, b| wh.pos.distance(a.pos).total_cmp(&wh.pos.distance(b.pos)))
                    .map(|b| (b.entity, b.free_space))
                    .or_else(|| {
                        bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.entity != wh.entity
                                    && b.kind == BuildingKind::Warehouse
                                    && b.accepts_ammo.contains(&ammo)
                                    && b.free_space >= 1.0
                            })
                            .min_by(|a, b| wh.pos.distance(a.pos).total_cmp(&wh.pos.distance(b.pos)))
                            .map(|b| (b.entity, b.free_space))
                    }),
                _ => None,
            };

            if let Some((dest_e, dest_space)) = dest_opt {
                return Some(WorkerBehavior::TransportPickup {
                    source: wh.entity,
                    dest: dest_e,
                    resource: res,
                    amount: amt.min(dest_space).min(45.0),
                });
            }
        }
    }

    // Helper: unload Smelter Metal -> Warehouse when above `min_metal` threshold
    let try_unload_smelter = |min_metal: f32| -> Option<WorkerBehavior> {
        let smelter = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction && b.kind == BuildingKind::Smelter && b.metal >= min_metal
            })
            .max_by(|a, b| a.metal.total_cmp(&b.metal))?;
        let wh = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && b.kind == BuildingKind::Warehouse
                    && b.accepts_metal
                    && b.free_space >= 10.0
            })
            .min_by(|a, b| smelter.pos.distance(a.pos).total_cmp(&smelter.pos.distance(b.pos)))?;
        Some(WorkerBehavior::TransportPickup {
            source: smelter.entity,
            dest: wh.entity,
            resource: ResourceKind::Metal,
            amount: smelter.metal.min(wh.free_space).min(45.0),
        })
    };

    // 2. Urgent Smelter unload ONLY when output is nearly full (avoids starving factories on tiny 10m trickles)
    if let Some(job) = try_unload_smelter(40.0) {
        return Some(job);
    }

    // 3. Feed ACTIVE (unpaused) Metal consumers (DroneFactory, AmmoFactory, RepairStation)
    if let Some(job) = try_feed_metal_consumer(false) {
        return Some(job);
    }

    // 4. Feed ACTIVE (unpaused) Smelters with Ore
    if let Some(job) = try_feed_smelter(false) {
        return Some(job);
    }

    // 4b. Routine Smelter unload -> Warehouse (once active consumers are fed)
    if let Some(job) = try_unload_smelter(10.0) {
        return Some(job);
    }

    // 5. Unload AmmoFactory -> AmmoDepot (or Warehouse)
    for af in bldgs
        .iter()
        .filter(|b| b.faction == faction && b.kind == BuildingKind::AmmoFactory)
    {
        if let Some((&ak, &amt)) = af.ammo_amounts.iter().find(|(_, a)| **a >= 10.0) {
            if let Some(depot) = bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && b.kind == BuildingKind::AmmoDepot
                        && b.accepts_ammo.contains(&ak)
                        && b.free_space >= 10.0
                })
                .min_by(|a, b| af.pos.distance(a.pos).total_cmp(&af.pos.distance(b.pos)))
            {
                return Some(WorkerBehavior::TransportPickup {
                    source: af.entity,
                    dest: depot.entity,
                    resource: ak,
                    amount: amt.min(depot.free_space),
                });
            }
            if let Some(wh) = bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && b.kind == BuildingKind::Warehouse
                        && b.accepts_ammo.contains(&ak)
                        && b.free_space >= 10.0
                })
                .min_by(|a, b| af.pos.distance(a.pos).total_cmp(&af.pos.distance(b.pos)))
            {
                return Some(WorkerBehavior::TransportPickup {
                    source: af.entity,
                    dest: wh.entity,
                    resource: ak,
                    amount: amt.min(wh.free_space),
                });
            }
        }
    }

    // 6. Move Ammo from Warehouse -> AmmoDepot
    for wh in bldgs
        .iter()
        .filter(|b| b.faction == faction && b.kind == BuildingKind::Warehouse)
    {
        if let Some((&ak, &amt)) = wh.ammo_amounts.iter().find(|(_, a)| **a >= 5.0) {
            if let Some(depot) = bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && b.kind == BuildingKind::AmmoDepot
                        && b.accepts_ammo.contains(&ak)
                        && b.free_space >= 10.0
                })
                .min_by(|a, b| wh.pos.distance(a.pos).total_cmp(&wh.pos.distance(b.pos)))
            {
                return Some(WorkerBehavior::TransportPickup {
                    source: wh.entity,
                    dest: depot.entity,
                    resource: ak,
                    amount: amt.min(depot.free_space),
                });
            }
        }
    }

    // 7. LOWEST PRIORITY: Feed PAUSED buildings only when no active production needs inputs
    if let Some(job) = try_feed_hub(true) {
        return Some(job);
    }
    if let Some(job) = try_feed_metal_consumer(true) {
        return Some(job);
    }
    if let Some(job) = try_feed_smelter(true) {
        return Some(job);
    }

    None
}

fn pick_recharge_job(
    faction: Faction,
    pos: Vec2,
    power: &Power,
    cfg: &GameConfig,
    bldgs: &[BuildingSnap],
    units: &[UnitSnap],
    claimed: &mut HashSet<Entity>,
) -> Option<WorkerBehavior> {
    // If below 50% power and idle, top up at a power plant first
    if power.fraction() < 0.55 {
        if let Some(pp) = bldgs
            .iter()
            .filter(|b| b.faction == faction && b.kind == BuildingKind::PowerPlant)
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        {
            return Some(WorkerBehavior::DockingPowerPlant(pp.entity));
        }
    }
    if power.fraction() <= cfg.power.support_return_reserve_fraction + 0.05 {
        return None;
    }

    // Prioritize combat units over workers, then lowest power fraction (design.txt L82-L83)
    let target = units
        .iter()
        .filter(|u| {
            u.faction == faction
                && u.kind != DroneKind::Hub
                && u.kind != DroneKind::Recharge
                && !u.is_carried
                && u.power_frac < 0.78
                && !claimed.contains(&u.entity)
        })
        .min_by(|a, b| {
            let a_prio = if a.kind.is_combat() { 0 } else { 1 };
            let b_prio = if b.kind.is_combat() { 0 } else { 1 };
            a_prio
                .cmp(&b_prio)
                .then_with(|| a.power_frac.total_cmp(&b.power_frac))
        });

    if let Some(u) = target {
        claimed.insert(u.entity);
        return Some(WorkerBehavior::RechargingUnit(u.entity));
    }
    None
}

fn pick_repair_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    units: &[UnitSnap],
    claimed: &mut HashSet<Entity>,
) -> Option<WorkerBehavior> {
    if inv.amount(ResourceKind::Metal) < 5.0 {
        if let Some(src) = find_metal_source(faction, pos, bldgs, hubs, 5.0) {
            return Some(WorkerBehavior::RefillingRepairMetal(src));
        }
        return None;
    }

    // Priority 1 & 2: Minor/Moderate damaged units (combat before worker), lowest HP first
    let unit_target = units
        .iter()
        .filter(|u| {
            u.faction == faction
                && u.kind != DroneKind::Hub
                && !u.is_carried
                && matches!(u.health_tier, DamageTier::Minor | DamageTier::Moderate)
                && !claimed.contains(&u.entity)
        })
        .min_by(|a, b| {
            let a_prio = if a.kind.is_combat() { 0 } else { 1 };
            let b_prio = if b.kind.is_combat() { 0 } else { 1 };
            a_prio
                .cmp(&b_prio)
                .then_with(|| a.health_frac.total_cmp(&b.health_frac))
        });

    if let Some(u) = unit_target {
        claimed.insert(u.entity);
        return Some(WorkerBehavior::RepairingTarget(u.entity));
    }

    // Priority 3: Damaged friendly buildings (excluding trenches)
    if let Some(b) = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && b.kind != BuildingKind::Trench
                && b.health < b.max_health - 2.0
                && !claimed.contains(&b.entity)
        })
        .min_by(|a, b| (a.health / a.max_health).total_cmp(&(b.health / b.max_health)))
    {
        claimed.insert(b.entity);
        return Some(WorkerBehavior::RepairingTarget(b.entity));
    }

    None
}

fn pick_ammo_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    units: &[UnitSnap],
    claimed: &mut HashSet<Entity>,
) -> Option<WorkerBehavior> {
    // Service friendly combat units needing an ammo type we currently carry
    let unit_target = units
        .iter()
        .filter(|u| {
            u.faction == faction
                && u.kind.is_combat()
                && u.health_tier != DamageTier::Heavy
                && !u.is_carried
                && u.ammo_frac < 0.85
                && !claimed.contains(&u.entity)
                && u.ammo_kind.is_some_and(|ak| inv.amount(ak) >= 1.0)
        })
        .min_by(|a, b| a.ammo_frac.total_cmp(&b.ammo_frac));

    if let Some(u) = unit_target {
        claimed.insert(u.entity);
        return Some(WorkerBehavior::ResupplyingUnit(u.entity));
    }

    // Otherwise refill from AmmoDepot or Hub if we have free space and ammo is available
    if inv.free_space() >= 15.0 {
        let depot = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && b.kind == BuildingKind::AmmoDepot
                    && b.ammo_amounts
                        .iter()
                        .any(|(&ak, &amt)| amt >= 5.0 && inv.accepts(ak))
            })
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));
        if let Some(d) = depot {
            return Some(WorkerBehavior::RefillingAmmo(d.entity));
        }

        let hub = hubs.iter().find(|h| {
            h.faction == faction
                && h.ammo_amounts
                    .iter()
                    .any(|(&ak, &amt)| amt >= 5.0 && inv.accepts(ak))
        });
        if let Some(h) = hub {
            return Some(WorkerBehavior::RefillingAmmo(h.entity));
        }
    }

    None
}

fn pick_hauler_job(
    faction: Faction,
    pos: Vec2,
    bldgs: &[BuildingSnap],
    units: &[UnitSnap],
    claimed: &mut HashSet<Entity>,
) -> Option<WorkerBehavior> {
    // Only dispatch if a friendly RepairStation exists
    let has_repair_station = bldgs
        .iter()
        .any(|b| b.faction == faction && b.kind == BuildingKind::RepairStation);
    if !has_repair_station {
        return None;
    }

    // Pick up medium or smaller disabled (Heavy damage) units (design.txt L61, L74)
    let target = units
        .iter()
        .filter(|u| {
            u.faction == faction
                && u.kind.size_class() <= SizeClass::Medium
                && u.health_tier == DamageTier::Heavy
                && !u.is_carried
                && !claimed.contains(&u.entity)
        })
        .min_by(|a, b| {
            let a_prio = if a.kind.is_combat() { 0 } else { 1 };
            let b_prio = if b.kind.is_combat() { 0 } else { 1 };
            a_prio
                .cmp(&b_prio)
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        });

    if let Some(u) = target {
        claimed.insert(u.entity);
        return Some(WorkerBehavior::FetchingDisabledUnit(u.entity));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_bldg(
        id: u32,
        kind: BuildingKind,
        metal: f32,
        metal_free: f32,
        is_paused: bool,
    ) -> BuildingSnap {
        BuildingSnap {
            entity: Entity::from_raw_u32(id).unwrap(),
            faction: Faction::Blue,
            kind,
            pos: Vec2::ZERO,
            radius: 28.0,
            service_radius: 65.0,
            health: 300.0,
            max_health: 300.0,
            power_eff: 1.0,
            ore: 0.0,
            metal,
            free_space: metal_free,
            ore_free_space: metal_free,
            metal_free_space: metal_free,
            accepts_ore: true,
            accepts_metal: true,
            ammo_amounts: HashMap::new(),
            accepts_ammo: HashSet::new(),
            rejected_resources: Vec::new(),
            has_demo: false,
            is_paused,
            parking_free: false,
            parking_allowed: None,
        }
    }

    fn mk_hub(id: u32, metal: f32, queued_metal_needed: f32, is_paused: bool) -> HubSnap {
        HubSnap {
            entity: Entity::from_raw_u32(id).unwrap(),
            faction: Faction::Blue,
            pos: Vec2::ZERO,
            radius: 36.0,
            metal,
            free_space: 300.0,
            queued_metal_needed,
            is_paused,
            ammo_amounts: HashMap::new(),
        }
    }

    #[test]
    fn transport_prioritizes_hub_with_queued_deficit_and_deprioritizes_paused_buildings() {
        let empty_inv = Inventory::new(45.0);
        let wh = mk_bldg(1, BuildingKind::Warehouse, 200.0, 100.0, false);
        let paused_df = mk_bldg(2, BuildingKind::DroneFactory, 0.0, 160.0, true);
        let active_df = mk_bldg(3, BuildingKind::DroneFactory, 20.0, 140.0, false);

        // 1. Active Hub with queued drones & insufficient metal takes highest priority
        let hub_needing = mk_hub(4, 10.0, 50.0, false);
        let job = pick_transport_job(
            Faction::Blue,
            Vec2::ZERO,
            &empty_inv,
            &[wh.clone(), paused_df.clone(), active_df.clone()],
            &[hub_needing],
        );
        assert!(matches!(
            job,
            Some(WorkerBehavior::TransportPickup { dest, resource: ResourceKind::Metal, .. })
                if dest == Entity::from_raw_u32(4).unwrap()
        ));

        // 2. Hub with NO queued drones (or sufficient metal) yields to active DroneFactory,
        //    which in turn beats paused DroneFactory (even though paused_df has 0 metal vs 20)
        let hub_idle = mk_hub(4, 10.0, 0.0, false);
        let job2 = pick_transport_job(
            Faction::Blue,
            Vec2::ZERO,
            &empty_inv,
            &[wh.clone(), paused_df.clone(), active_df.clone()],
            &[hub_idle.clone()],
        );
        assert!(matches!(
            job2,
            Some(WorkerBehavior::TransportPickup { dest, resource: ResourceKind::Metal, .. })
                if dest == Entity::from_raw_u32(3).unwrap()
        ));

        // 3. When only paused DroneFactory needs metal, transport still serves it at lowest priority
        let job3 = pick_transport_job(
            Faction::Blue,
            Vec2::ZERO,
            &empty_inv,
            &[wh, paused_df],
            &[hub_idle],
        );
        assert!(matches!(
            job3,
            Some(WorkerBehavior::TransportPickup { dest, resource: ResourceKind::Metal, .. })
                if dest == Entity::from_raw_u32(2).unwrap()
        ));
    }

    #[test]
    fn warehouse_evicts_excluded_resources_and_constructor_falls_back_to_smelter() {
        let empty_inv = Inventory::new(45.0);
        let mut wh1 = mk_bldg(10, BuildingKind::Warehouse, 0.0, 200.0, false);
        wh1.rejected_resources.push((ResourceKind::LightAmmo, 40.0));
        let mut depot = mk_bldg(11, BuildingKind::AmmoDepot, 0.0, 300.0, false);
        depot.accepts_ammo.insert(ResourceKind::LightAmmo);

        // Excluded LightAmmo in wh1 should be picked up by transport and delivered to depot
        let job = pick_transport_job(
            Faction::Blue,
            Vec2::ZERO,
            &empty_inv,
            &[wh1.clone(), depot],
            &[],
        );
        assert!(matches!(
            job,
            Some(WorkerBehavior::TransportPickup {
                source,
                dest,
                resource: ResourceKind::LightAmmo,
                ..
            }) if source == Entity::from_raw_u32(10).unwrap()
                && dest == Entity::from_raw_u32(11).unwrap()
        ));

        // Constructor falls back to Smelter when Hub & Warehouse have no Metal
        let smelter = mk_bldg(12, BuildingKind::Smelter, 30.0, 30.0, false);
        let empty_hub = mk_hub(13, 0.0, 0.0, false);
        let site = SiteSnap {
            entity: Entity::from_raw_u32(14).unwrap(),
            faction: Faction::Blue,
            queue_order: 0,
            metal_needed: 25.0,
        };
        let cjob = pick_constructor_job(
            Faction::Blue,
            Vec2::ZERO,
            &empty_inv,
            &[wh1, smelter],
            &[empty_hub],
            &[site],
        );
        assert!(matches!(
            cjob,
            Some(WorkerBehavior::FetchingMetalForBuild { source, .. })
                if source == Entity::from_raw_u32(12).unwrap()
        ));
    }

    #[test]
    fn transport_with_leftover_undeliverable_ammo_still_hauls_metal_to_drone_factory() {
        // Reproduces exact bug: Transport holds 9/45 Light Ammo, Ammo Depot is full,
        // Warehouse excludes Light Ammo and has 285 Metal, Drone Factory needs Metal.
        let mut t_inv = Inventory::new(45.0);
        t_inv.add_unfiltered(ResourceKind::LightAmmo, 9.0);

        let mut wh = mk_bldg(20, BuildingKind::Warehouse, 285.0, 15.0, false);
        wh.accepts_ammo.clear(); // Light Ammo excluded from Warehouse
        let mut full_depot = mk_bldg(21, BuildingKind::AmmoDepot, 0.0, 0.0, false);
        full_depot.accepts_ammo.insert(ResourceKind::LightAmmo);
        let df = mk_bldg(22, BuildingKind::DroneFactory, 15.0, 145.0, false);

        let job = pick_transport_job(
            Faction::Blue,
            Vec2::ZERO,
            &t_inv,
            &[wh, full_depot, df],
            &[],
        );
        assert!(matches!(
            job,
            Some(WorkerBehavior::TransportPickup {
                source,
                dest,
                resource: ResourceKind::Metal,
                ..
            }) if source == Entity::from_raw_u32(20).unwrap()
                && dest == Entity::from_raw_u32(22).unwrap()
        ));
    }

    #[test]
    fn assigned_transport_respects_building_and_input_output_focus_strictly() {
        let empty_inv = Inventory::new(45.0);
        let mut wh = mk_bldg(30, BuildingKind::Warehouse, 100.0, 150.0, false);
        wh.ore = 80.0;
        let mut smelter = mk_bldg(31, BuildingKind::Smelter, 30.0, 30.0, false);
        smelter.ore = 10.0;
        smelter.ore_free_space = 50.0;
        let df = mk_bldg(32, BuildingKind::DroneFactory, 0.0, 160.0, false);

        // 1. Assigned to Smelter (Input only): feeds Ore into Smelter, ignores Smelter's 30 Metal output & DroneFactory
        let job_in = pick_assigned_transport_job(
            Faction::Blue,
            Vec2::ZERO,
            &empty_inv,
            &[wh.clone(), smelter.clone(), df.clone()],
            &[],
            TransportAssignment {
                building: smelter.entity,
                focus: TransportFocus::Input,
            },
        );
        assert!(matches!(
            job_in,
            Some(WorkerBehavior::TransportPickup {
                source,
                dest,
                resource: ResourceKind::Ore,
                ..
            }) if source == wh.entity && dest == smelter.entity
        ));

        // 2. Assigned to Smelter (Output only): unloads Metal from Smelter, ignores Ore input & DroneFactory
        let job_out = pick_assigned_transport_job(
            Faction::Blue,
            Vec2::ZERO,
            &empty_inv,
            &[wh.clone(), smelter.clone(), df.clone()],
            &[],
            TransportAssignment {
                building: smelter.entity,
                focus: TransportFocus::Output,
            },
        );
        assert!(matches!(
            job_out,
            Some(WorkerBehavior::TransportPickup {
                source,
                dest,
                resource: ResourceKind::Metal,
                ..
            }) if source == smelter.entity && dest == wh.entity
        ));

        // 3. Assigned to Smelter (Output only) when Smelter has 0 Metal -> returns None (strictly ignores DroneFactory!)
        let mut empty_smelter = smelter.clone();
        empty_smelter.metal = 0.0;
        let job_none = pick_assigned_transport_job(
            Faction::Blue,
            Vec2::ZERO,
            &empty_inv,
            &[wh, empty_smelter, df],
            &[],
            TransportAssignment {
                building: smelter.entity,
                focus: TransportFocus::Output,
            },
        );
        assert!(job_none.is_none());
    }

    #[test]
    fn transport_pulls_metal_directly_from_smelter_when_warehouses_full_of_ore() {
        // Exact deadlock from Red AI: Warehouses 100% full of Ore (0 Metal, 0 free space),
        // Smelter 100% full of Ore input AND 100% full of Metal output, DroneFactory empty.
        // Transport MUST pull Metal directly from Smelter -> DroneFactory to break the deadlock!
        let empty_inv = Inventory::new(45.0);
        let mut wh = mk_bldg(40, BuildingKind::Warehouse, 0.0, 0.0, false);
        wh.ore = 300.0;
        wh.ore_free_space = 0.0;
        wh.metal_free_space = 0.0;

        let mut smelter = mk_bldg(41, BuildingKind::Smelter, 60.0, 0.0, false);
        smelter.ore = 60.0;
        smelter.ore_free_space = 0.0;
        smelter.metal_free_space = 0.0;

        let df = mk_bldg(42, BuildingKind::DroneFactory, 0.0, 160.0, false);

        let job = pick_transport_job(Faction::Blue, Vec2::ZERO, &empty_inv, &[wh, smelter.clone(), df.clone()], &[]);
        assert!(
            matches!(
                job,
                Some(WorkerBehavior::TransportPickup {
                    source,
                    dest,
                    resource: ResourceKind::Metal,
                    ..
                }) if source == smelter.entity && dest == df.entity
            ),
            "Expected direct Smelter -> DroneFactory Metal job when Warehouses are full of Ore, got {:?}",
            job
        );
    }
}
