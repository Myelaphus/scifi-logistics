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
    mut drones_q: Query<
        (Entity, &mut Transform, &Health, Option<&WorkerTask>, Option<&CarriedBy>),
        With<Drone>,
    >,
) {
    let mut active_haulers: HashMap<Entity, (Vec2, Entity)> = HashMap::new();
    for (entity, tf, health, task_opt, _) in drones_q.iter() {
        if let Some(task) = task_opt {
            if !health.is_destroyed() {
                if let Some(carried) = task.carrying_unit {
                    active_haulers.insert(entity, (tf.translation.truncate(), carried));
                }
            }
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
                    // Hauler was destroyed or dropped the unit
                    commands.entity(unit_entity).try_remove::<CarriedBy>();
                }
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
    scrap: f32,
    scrap_metal: f32,
    metal: f32,
    armor_plate: f32,
    battery_pack: f32,
    free_space: f32,
    ore_free_space: f32,
    scrap_free_space: f32,
    scrap_metal_free_space: f32,
    metal_free_space: f32,
    armor_plate_free_space: f32,
    battery_pack_free_space: f32,
    accepts_ore: bool,
    accepts_scrap: bool,
    accepts_scrap_metal: bool,
    accepts_metal: bool,
    accepts_armor_plate: bool,
    accepts_battery_pack: bool,
    ammo_amounts: HashMap<ResourceKind, f32>,
    accepts_ammo: HashSet<ResourceKind>,
    /// Resources currently stored in a Warehouse that are excluded by its filter.
    rejected_resources: Vec<(ResourceKind, f32)>,
    has_demo: bool,
    is_paused: bool,
    factory_recipe: Option<FactoryRecipe>,
    needs_armor_plates: f32,
    needs_battery_packs: f32,
    parking_free: bool,
    parking_allowed: Option<HashSet<DroneKind>>,
}

impl BuildingSnap {
    fn accepts_warehouse_resource(&self, res: ResourceKind) -> bool {
        match res {
            ResourceKind::Ore => self.accepts_ore,
            ResourceKind::Scrap => self.accepts_scrap,
            ResourceKind::ScrapMetal => self.accepts_scrap_metal,
            ResourceKind::Metal => self.accepts_metal,
            ResourceKind::ArmorPlate => self.accepts_armor_plate,
            ResourceKind::BatteryPack => self.accepts_battery_pack,
            ammo if ammo.is_ammo() => self.accepts_ammo.contains(&ammo),
            _ => false,
        }
    }
}

#[derive(Clone)]
struct HubSnap {
    entity: Entity,
    faction: Faction,
    pos: Vec2,
    radius: f32,
    metal: f32,
    metal_incoming: f32,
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
struct ScrapSnap {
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
    mut ore_q: Query<(Entity, &Transform, &mut OreDeposit), (Without<Drone>, Without<ScrapHeap>)>,
    mut scrap_q: Query<(Entity, &Transform, &mut ScrapHeap), (Without<Drone>, Without<OreDeposit>)>,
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
            Option<&FactoryState>,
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
            Option<&MinerAssignment>,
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
    let xfer_budget = (cfg.logistics.transfer_rate * dt).max(0.0);

    // -------------------------------------------------------------------------
    // 1. Build lightweight snapshots of world state for dispatch decisions
    // -------------------------------------------------------------------------
    let mut bldgs: Vec<BuildingSnap> = Vec::new();
    for (e, f, b, tf, br, h, ps, inv, demo, park, paused, factory_state) in bldgs_q.iter_mut() {
        if h.is_destroyed() {
            continue;
        }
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
        let factory_recipe = factory_state.and_then(|fs| fs.effective_recipe());
        let needs_armor_plates = factory_recipe
            .map(|r| r.armor_plate_input_needed(&cfg))
            .unwrap_or(0.0);
        let needs_battery_packs = factory_recipe
            .map(|r| r.battery_pack_input_needed(&cfg))
            .unwrap_or(0.0);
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
            scrap: inv.amount(ResourceKind::Scrap),
            scrap_metal: inv.amount(ResourceKind::ScrapMetal),
            metal: inv.amount(ResourceKind::Metal),
            armor_plate: inv.amount(ResourceKind::ArmorPlate),
            battery_pack: inv.amount(ResourceKind::BatteryPack),
            free_space: inv.free_space(),
            ore_free_space: inv.free_space_for(ResourceKind::Ore),
            scrap_free_space: inv.free_space_for(ResourceKind::Scrap),
            scrap_metal_free_space: inv.free_space_for(ResourceKind::ScrapMetal),
            metal_free_space: inv.free_space_for(ResourceKind::Metal),
            armor_plate_free_space: inv.free_space_for(ResourceKind::ArmorPlate),
            battery_pack_free_space: inv.free_space_for(ResourceKind::BatteryPack),
            accepts_ore: inv.accepts(ResourceKind::Ore),
            accepts_scrap: inv.accepts(ResourceKind::Scrap),
            accepts_scrap_metal: inv.accepts(ResourceKind::ScrapMetal),
            accepts_metal: inv.accepts(ResourceKind::Metal),
            accepts_armor_plate: inv.accepts(ResourceKind::ArmorPlate),
            accepts_battery_pack: inv.accepts(ResourceKind::BatteryPack),
            ammo_amounts,
            accepts_ammo,
            rejected_resources,
            has_demo: demo.is_some(),
            is_paused: paused.is_some_and(|p| p.0),
            factory_recipe,
            needs_armor_plates,
            needs_battery_packs,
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
                metal_incoming: 0.0,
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

    let scraps: Vec<ScrapSnap> = scrap_q
        .iter()
        .filter(|(_, _, s)| s.remaining > 0.05)
        .map(|(e, tf, s)| ScrapSnap {
            entity: e,
            pos: tf.translation.truncate(),
            remaining: s.remaining,
        })
        .collect();

    let mut all_units: Vec<UnitSnap> = Vec::new();
    for (e, f, d, tf, h, p, c, carried) in combat_q.iter() {
        if h.is_destroyed() {
            continue;
        }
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
    for (e, f, d, tf, h, p, _, _, _, _, carried, _, _) in workers_q.iter() {
        if h.is_destroyed() {
            continue;
        }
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
    for (_, _, _, _, _, _, winv, wt, _, _, _, _, _) in workers_q.iter() {
        match wt.state {
            WorkerBehavior::FetchingDisabledUnit(u)
            | WorkerBehavior::DeliveringDisabledUnit { unit: u, .. } => {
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
                let already_loaded = winv.amount(resource);
                *in_flight_to_dest.entry((dest, resource)).or_insert(0.0) += amount + already_loaded;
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
                    if b.kind == BuildingKind::Smelter {
                        b.scrap_metal_free_space = (b.scrap_metal_free_space - amt).max(0.0);
                    }
                } else if res == ResourceKind::Scrap {
                    b.scrap_free_space = (b.scrap_free_space - amt).max(0.0);
                } else if res == ResourceKind::ScrapMetal {
                    b.scrap_metal_free_space = (b.scrap_metal_free_space - amt).max(0.0);
                    if b.kind == BuildingKind::Smelter {
                        b.ore_free_space = (b.ore_free_space - amt).max(0.0);
                    }
                } else if res == ResourceKind::Metal {
                    b.metal_free_space = (b.metal_free_space - amt).max(0.0);
                } else if res == ResourceKind::ArmorPlate {
                    b.armor_plate_free_space = (b.armor_plate_free_space - amt).max(0.0);
                    if b.kind == BuildingKind::Factory && b.needs_armor_plates > 0.0 {
                        b.armor_plate += amt;
                    }
                } else if res == ResourceKind::BatteryPack {
                    b.battery_pack_free_space = (b.battery_pack_free_space - amt).max(0.0);
                    if b.kind == BuildingKind::Factory && b.needs_battery_packs > 0.0 {
                        b.battery_pack += amt;
                    }
                }
            }
        }
        // Only deduct in-flight pickups from producer outputs (Smelter metal, RecyclingPlant outputs,
        // Factory ammo/armor plates) so multiple transports don't swarm the same small batch.
        if b.kind == BuildingKind::Smelter {
            if let Some(&amt) = in_flight_from_src.get(&(b.entity, ResourceKind::Metal)) {
                b.metal = (b.metal - amt).max(0.0);
            }
        } else if b.kind == BuildingKind::RecyclingPlant {
            if let Some(&amt) = in_flight_from_src.get(&(b.entity, ResourceKind::ScrapMetal)) {
                b.scrap_metal = (b.scrap_metal - amt).max(0.0);
            }
            if let Some(&amt) = in_flight_from_src.get(&(b.entity, ResourceKind::BatteryPack)) {
                b.battery_pack = (b.battery_pack - amt).max(0.0);
            }
        } else if b.kind == BuildingKind::Factory {
            for (&ak, val) in b.ammo_amounts.iter_mut() {
                if let Some(&amt) = in_flight_from_src.get(&(b.entity, ak)) {
                    *val = (*val - amt).max(0.0);
                }
            }
            if b.needs_armor_plates <= 0.0 {
                if let Some(&amt) = in_flight_from_src.get(&(b.entity, ResourceKind::ArmorPlate)) {
                    b.armor_plate = (b.armor_plate - amt).max(0.0);
                }
            }
        }
    }

    for h in &mut hubs {
        for (&(dest, res), &amt) in &in_flight_to_dest {
            if dest == h.entity {
                h.free_space = (h.free_space - amt).max(0.0);
                if res == ResourceKind::Metal {
                    h.metal_incoming += amt;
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
    let mut picked_up_this_tick: HashSet<Entity> = HashSet::new();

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
        miner_assign,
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

        // If our carried unit was destroyed in transit, clear the stale handle immediately
        if let Some(carried_u) = task.carrying_unit {
            if !all_units.iter().any(|u| u.entity == carried_u) {
                task.carrying_unit = None;
                if matches!(task.state, WorkerBehavior::DeliveringDisabledUnit { .. }) {
                    task.state = WorkerBehavior::Idle;
                }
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

        // Helper closure: prefer any available powered RechargeStation over the Hub
        // (falling back to Hub only if no powered RechargeStation exists or is unreachable on remaining power).
        let nearest_charger = |from: Vec2| -> Option<(Entity, Vec2, f32)> {
            pick_preferred_charger(
                faction,
                from,
                power.current,
                speed,
                stats.move_power_drain,
                &bldgs,
                &hubs,
                &cfg,
            )
        };

        // Check dynamic return-to-base power threshold (design.txt L86, L58, L59)
        let base_thresh = if matches!(kind, DroneKind::Recharge | DroneKind::Repair) {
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
        let needs_recharge = power.current <= thresh_power;

        // Interrupt non-charging task if power hits threshold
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
            if let Some((ch, _, _)) = nearest_charger(pos) {
                task.state = WorkerBehavior::SeekingRecharge(ch);
            }
        }

        // Handle active recharge state (Recharge Stations preferred over Hub for all drones)
        if let WorkerBehavior::SeekingRecharge(mut target) = task.state {
            // If currently heading to the Hub and a powered RechargeStation is now available
            // and reachable, redirect to the RechargeStation!
            let targeting_station = bldgs
                .iter()
                .any(|b| b.entity == target && b.kind == BuildingKind::RechargeStation && b.power_eff > 0.05);
            if !targeting_station {
                if let Some((pref_e, _, _)) = nearest_charger(pos) {
                    if pref_e != target {
                        target = pref_e;
                        task.state = WorkerBehavior::SeekingRecharge(target);
                    }
                }
            }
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

        // If Idle or Parked or MovingToPark, try to acquire a job first
        let is_unassigned = matches!(
            task.state,
            WorkerBehavior::Idle | WorkerBehavior::Parked(_) | WorkerBehavior::MovingToPark(_)
        );

        if is_unassigned {
            let new_job = match kind {
                DroneKind::Constructor => pick_constructor_job(
                    faction,
                    pos,
                    &inv,
                    &bldgs,
                    &hubs,
                    &sites,
                    &mut claimed_repair,
                ),
                DroneKind::Harvester => {
                    if let Some(&assign) = miner_assign {
                        let exists = scraps.iter().any(|s| s.entity == assign.ore_deposit)
                            || ores.iter().any(|o| o.entity == assign.ore_deposit);
                        if !exists {
                            commands.entity(w_entity).try_remove::<MinerAssignment>();
                            pick_harvester_job(faction, pos, &inv, &bldgs, &scraps, &ores, &fog, None)
                        } else {
                            pick_harvester_job(
                                faction,
                                pos,
                                &inv,
                                &bldgs,
                                &scraps,
                                &ores,
                                &fog,
                                Some(assign.ore_deposit),
                            )
                        }
                    } else {
                        pick_harvester_job(faction, pos, &inv, &bldgs, &scraps, &ores, &fog, None)
                    }
                }
                DroneKind::Miner => {
                    if let Some(&assign) = miner_assign {
                        let exists = ores.iter().any(|o| o.entity == assign.ore_deposit);
                        if !exists {
                            commands.entity(w_entity).try_remove::<MinerAssignment>();
                            pick_miner_job(faction, pos, &inv, &bldgs, &ores, &fog, None)
                        } else {
                            pick_miner_job(
                                faction,
                                pos,
                                &inv,
                                &bldgs,
                                &ores,
                                &fog,
                                Some(assign.ore_deposit),
                            )
                        }
                    } else {
                        pick_miner_job(faction, pos, &inv, &bldgs, &ores, &fog, None)
                    }
                }
                DroneKind::Transport => {
                    if let Some(&assign) = transport_assign {
                        let exists = bldgs
                            .iter()
                            .any(|b| b.entity == assign.building && b.faction == faction)
                            || hubs
                                .iter()
                                .any(|h| h.entity == assign.building && h.faction == faction);
                        if !exists {
                            commands.entity(w_entity).try_remove::<TransportAssignment>();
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
                    speed,
                    stats.move_power_drain,
                    &cfg,
                    &bldgs,
                    &hubs,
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
                        let want = inv.free_space().min(xfer_budget);
                        let taken = take_from_source(
                            source,
                            ResourceKind::Metal,
                            want,
                            &mut bldgs_q,
                            &mut hubs_q,
                        );
                        inv.add_unfiltered(ResourceKind::Metal, taken);
                        if inv.free_space() <= 0.1 || taken <= 0.001 {
                            if inv.amount(ResourceKind::Metal) > 0.1 {
                                task.state = WorkerBehavior::BuildingSite(site);
                            } else {
                                task.state = WorkerBehavior::Idle;
                            }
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
                            let step = need.min(xfer_budget);
                            let give = inv.take(ResourceKind::Metal, step);
                            site.metal_delivered += give;
                            if site.metal_required - site.metal_delivered > 0.01
                                && inv.amount(ResourceKind::Metal) <= 0.01
                            {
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
                } else if let Ok((_, _, dest_bldg, dtf, dbr, _, _, mut dinv, _, _, _, _)) =
                    bldgs_q.get_mut(dest_e)
                {
                    let dpos = dtf.translation.truncate();
                    if pos.distance(dpos) > dbr.0 + stats.body_radius + 16.0 {
                        pos = move_toward(&nav, &mut nav_path, pos, dpos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        let carry = inv.amount(ResourceKind::Ore);
                        let step = carry.min(xfer_budget);
                        let deposited = if dest_bldg.kind == BuildingKind::Smelter {
                            dinv.add_unfiltered(ResourceKind::Ore, step)
                        } else {
                            dinv.add(ResourceKind::Ore, step)
                        };
                        inv.take(ResourceKind::Ore, deposited);
                        if inv.amount(ResourceKind::Ore) <= 0.05 || deposited <= 0.001 {
                            task.state = WorkerBehavior::Idle;
                        }
                    }
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            }
            WorkerBehavior::HarvestingScrap(scrap_e) => {
                if inv.free_space() <= 0.5 {
                    task.state = WorkerBehavior::Idle;
                } else if let Ok((_, stf, mut scrap)) = scrap_q.get_mut(scrap_e) {
                    let spos = stf.translation.truncate();
                    if scrap.remaining <= 0.05 {
                        task.state = WorkerBehavior::Idle;
                    } else if pos.distance(spos) > cfg.map.scrap_heap_radius + stats.body_radius + 12.0 {
                        pos = move_toward(&nav, &mut nav_path, pos, spos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        let harvested = (stats.scrap_rate * dt)
                            .min(scrap.remaining)
                            .min(inv.free_space());
                        scrap.remaining -= harvested;
                        inv.add_unfiltered(ResourceKind::Scrap, harvested);
                        if inv.free_space() <= 0.5 || scrap.remaining <= 0.05 {
                            task.state = WorkerBehavior::Idle;
                        }
                    }
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            }
            WorkerBehavior::DepositingScrap(dest_e) => {
                if inv.amount(ResourceKind::Scrap) <= 0.05 {
                    task.state = WorkerBehavior::Idle;
                } else if let Ok((_, _, dest_bldg, dtf, dbr, _, _, mut dinv, _, _, _, _)) =
                    bldgs_q.get_mut(dest_e)
                {
                    let dpos = dtf.translation.truncate();
                    if pos.distance(dpos) > dbr.0 + stats.body_radius + 16.0 {
                        pos = move_toward(&nav, &mut nav_path, pos, dpos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        let carry = inv.amount(ResourceKind::Scrap);
                        let step = carry.min(xfer_budget);
                        let deposited = if dest_bldg.kind == BuildingKind::RecyclingPlant {
                            dinv.add_unfiltered(ResourceKind::Scrap, step)
                        } else {
                            dinv.add(ResourceKind::Scrap, step)
                        };
                        inv.take(ResourceKind::Scrap, deposited);
                        if inv.amount(ResourceKind::Scrap) <= 0.05 || deposited <= 0.001 {
                            task.state = WorkerBehavior::Idle;
                        }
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
                        let dest_live_space = if let Ok((_, _, dbldg, _, _, _, _, dinv, _, _, _, _)) =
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
                        let remaining = amount.min(inv.free_space()).min(dest_live_space);
                        if remaining <= 0.001 {
                            if inv.amount(resource) > 0.001 {
                                task.state = WorkerBehavior::TransportDeliver { dest, resource };
                            } else {
                                task.state = WorkerBehavior::Idle;
                            }
                        } else {
                            let step = remaining.min(xfer_budget);
                            let taken = take_from_source(
                                source,
                                resource,
                                step,
                                &mut bldgs_q,
                                &mut hubs_q,
                            );
                            inv.add_unfiltered(resource, taken);
                            let new_amount = (amount - taken).max(0.0);
                            let done = new_amount <= 0.001
                                || inv.free_space() <= 0.001
                                || (dest_live_space - taken) <= 0.001
                                || taken <= 0.001;
                            if done {
                                if inv.amount(resource) > 0.001 {
                                    task.state = WorkerBehavior::TransportDeliver { dest, resource };
                                } else {
                                    task.state = WorkerBehavior::Idle;
                                }
                            } else {
                                task.state = WorkerBehavior::TransportPickup {
                                    source,
                                    dest,
                                    resource,
                                    amount: new_amount,
                                };
                            }
                        }
                    }
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            }
            WorkerBehavior::TransportDeliver { dest, resource } => {
                let carry = inv.amount(resource);
                if carry <= 0.001 {
                    task.state = WorkerBehavior::Idle;
                } else if let Ok((_, _, bldg, dtf, dbr, _, _, mut dinv, _, _, _, _)) =
                    bldgs_q.get_mut(dest)
                {
                    let dpos = dtf.translation.truncate();
                    if pos.distance(dpos) > dbr.0 + stats.body_radius + 16.0 {
                        pos = move_toward(&nav, &mut nav_path, pos, dpos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        let step = carry.min(xfer_budget);
                        let delivered = if bldg.kind == BuildingKind::Warehouse
                            || bldg.kind == BuildingKind::AmmoDepot
                        {
                            dinv.add(resource, step)
                        } else {
                            dinv.add_unfiltered(resource, step)
                        };
                        inv.take(resource, delivered);
                        if inv.amount(resource) <= 0.001 || delivered <= 0.001 {
                            task.state = WorkerBehavior::Idle;
                        }
                    }
                } else if let Ok((_, _, htf, _, _, mut hinv)) = hubs_q.get_mut(dest) {
                    let dpos = htf.translation.truncate();
                    let hrad = cfg.drones.hub.body_radius;
                    if pos.distance(dpos) > hrad + stats.body_radius + 16.0 {
                        pos = move_toward(&nav, &mut nav_path, pos, dpos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        let step = carry.min(xfer_budget);
                        let delivered = hinv.add_unfiltered(resource, step);
                        inv.take(resource, delivered);
                        if inv.amount(resource) <= 0.001 || delivered <= 0.001 {
                            task.state = WorkerBehavior::Idle;
                        }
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
                        let max_targets = stats.max_simultaneous_targets.max(1);
                        let mut targets: Vec<Entity> = vec![target_e];
                        if max_targets > 1 {
                            let mut extras: Vec<(Entity, f32)> = all_units
                                .iter()
                                .filter(|o| {
                                    o.entity != target_e
                                        && o.entity != w_entity
                                        && o.faction == faction
                                        && o.kind != DroneKind::Hub
                                        && !o.is_carried
                                        && o.power_frac < 0.99
                                        && pos.distance(o.pos) <= stats.service_radius
                                })
                                .map(|o| (o.entity, o.power_frac))
                                .collect();
                            extras.sort_by(|a, b| a.1.total_cmp(&b.1));
                            for (extra_e, _) in extras.into_iter().take(max_targets - 1) {
                                targets.push(extra_e);
                            }
                        }
                        for tgt in targets {
                            if power.current <= 0.01 {
                                break;
                            }
                            let give = (stats.service_rate * dt).min(power.current);
                            power.current = (power.current - give).max(0.0);
                            effects.push(DeferredEffect::PowerUnit {
                                target: tgt,
                                amount: give,
                            });
                        }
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
                        let want = inv.free_space().min(xfer_budget);
                        let taken = take_from_source(
                            src_e,
                            ResourceKind::Metal,
                            want,
                            &mut bldgs_q,
                            &mut hubs_q,
                        );
                        inv.add_unfiltered(ResourceKind::Metal, taken);
                        if inv.free_space() <= 0.5 || taken <= 0.001 {
                            task.state = WorkerBehavior::Idle;
                        }
                    }
                } else {
                    task.state = WorkerBehavior::Idle;
                }
            }
            WorkerBehavior::RepairingTarget(target_e) => {
                if inv.amount(ResourceKind::Metal) < 0.2 {
                    task.state = WorkerBehavior::Idle;
                } else if kind == DroneKind::Repair {
                    if let Some(u) = all_units.iter().find(|u| u.entity == target_e) {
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
                    } else {
                        task.state = WorkerBehavior::Idle;
                    }
                } else if kind == DroneKind::Constructor {
                    if let Some(b) = bldgs.iter().find(|b| b.entity == target_e && !b.has_demo) {
                        let repair_range =
                            (b.radius + stats.body_radius + 16.0).max(stats.service_radius + b.radius * 0.5);
                        if b.health >= b.max_health - 0.5 {
                            task.state = WorkerBehavior::Idle;
                        } else if pos.distance(b.pos) > repair_range {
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
                        // Stream a balanced mix of allowed available ammo types (design.txt L60)
                        let allowed_types: Vec<ResourceKind> = ResourceKind::ACTIVE_AMMO_TYPES
                            .iter()
                            .copied()
                            .filter(|ak| inv.accepts(*ak))
                            .collect();
                        let mut budget = xfer_budget;
                        let mut total_taken = 0.0_f32;
                        if !allowed_types.is_empty() {
                            let target_per_type = inv.capacity / allowed_types.len() as f32;
                            // First pass: bring each allowed type up to balanced share
                            for &ak in &allowed_types {
                                if budget <= 0.001 {
                                    break;
                                }
                                let cur = inv.amount(ak);
                                let want = (target_per_type - cur)
                                    .max(0.0)
                                    .min(inv.free_space())
                                    .min(budget);
                                if want > 0.01 {
                                    let taken = take_from_source(
                                        src_e,
                                        ak,
                                        want,
                                        &mut bldgs_q,
                                        &mut hubs_q,
                                    );
                                    inv.add_unfiltered(ak, taken);
                                    if taken > 0.001 {
                                        budget -= taken;
                                        total_taken += taken;
                                    }
                                }
                            }
                            // Second pass: top off any remaining space with whatever allowed ammo is available
                            for &ak in &allowed_types {
                                let want = inv.free_space().min(budget);
                                if want <= 0.01 {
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
                                if taken > 0.001 {
                                    budget -= taken;
                                    total_taken += taken;
                                }
                            }
                        }
                        if inv.free_space() <= 0.5 || total_taken <= 0.001 {
                            task.state = WorkerBehavior::Idle;
                        }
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
                    let already_at_station = bldgs.iter().any(|b| {
                        b.faction == faction
                            && b.kind == BuildingKind::RepairStation
                            && u.pos.distance(b.pos) <= b.service_radius
                    });
                    if u.health_tier != DamageTier::Heavy
                        || u.is_carried
                        || already_at_station
                        || picked_up_this_tick.contains(&u_entity)
                    {
                        task.state = WorkerBehavior::Idle;
                    } else if pos.distance(u.pos) > stats.body_radius + 18.0 {
                        pos = move_toward(&nav, &mut nav_path, pos, u.pos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else if let Some(st) = bldgs
                        .iter()
                        .filter(|b| b.faction == faction && b.kind == BuildingKind::RepairStation)
                        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                    {
                        picked_up_this_tick.insert(u_entity);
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
                if !all_units.iter().any(|u| u.entity == unit) {
                    // Carried unit was destroyed in transit; abort delivery
                    task.carrying_unit = None;
                    task.state = WorkerBehavior::Idle;
                } else if let Some(st) = bldgs.iter().find(|b| b.entity == station) {
                    let drop_dist = (st.radius + stats.body_radius + 16.0)
                        .min(st.service_radius * 0.90);
                    if pos.distance(st.pos) > drop_dist {
                        pos = move_toward(&nav, &mut nav_path, pos, st.pos, speed, dt, &cfg, stats.body_radius);
                        moved.moved = true;
                    } else {
                        task.carrying_unit = None;
                        task.state = WorkerBehavior::Idle;
                        let drop_dir = (pos - st.pos).normalize_or_zero();
                        let base_angle = if drop_dir.length_squared() < 0.01 {
                            0.0
                        } else {
                            drop_dir.y.atan2(drop_dir.x)
                        };
                        let max_r = (st.service_radius - 10.0).max(st.radius + 18.0);
                        let ring_r = (st.radius + 22.0).min(max_r);
                        // Spread delivered units around the Repair Station ring so they don't pile up
                        // and push each other outside service_radius.
                        let mut best_pos: Option<Vec2> = None;
                        let mut best_score = f32::NEG_INFINITY;
                        for step in 0..12 {
                            let angle = base_angle + (step as f32) * std::f32::consts::TAU / 12.0;
                            let cand = st.pos + Vec2::from_angle(angle) * ring_r;
                            if nav.exact_clearance(cand) < 18.0 {
                                continue;
                            }
                            let mut min_unit_dist = cand.distance(pos);
                            for other in &all_units {
                                if other.entity == unit || other.entity == w_entity || other.is_carried {
                                    continue;
                                }
                                min_unit_dist = min_unit_dist.min(cand.distance(other.pos));
                            }
                            if min_unit_dist > best_score {
                                best_score = min_unit_dist;
                                best_pos = Some(cand);
                            }
                        }
                        let mut drop_pos = best_pos.unwrap_or_else(|| {
                            let dir = if drop_dir.length_squared() < 0.01 { Vec2::X } else { drop_dir };
                            nav.nearest_clear_point(st.pos + dir * ring_r, 14.0, Some(st.pos))
                        });
                        // Guarantee dropped unit stays strictly inside the Repair Station's service radius
                        let off = drop_pos - st.pos;
                        if off.length() > max_r {
                            drop_pos = st.pos + off.normalize_or_zero() * max_r;
                        }
                        effects.push(DeferredEffect::DropCarry {
                            unit,
                            pos: drop_pos,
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
    let mut demolished_buildings: HashSet<Entity> = HashSet::new();
    for eff in effects {
        match eff {
            DeferredEffect::PowerUnit { target, amount } => {
                if let Ok((_, _, _, _, _, mut p, _, _)) = combat_q.get_mut(target) {
                    p.current = (p.current + amount).min(p.max);
                } else if let Ok((_, _, _, _, _, mut p, _, _, _, _, _, _, _)) = workers_q.get_mut(target) {
                    p.current = (p.current + amount).min(p.max);
                }
            }
            DeferredEffect::RepairUnit { target, amount } => {
                if let Ok((_, _, _, _, mut h, _, _, _)) = combat_q.get_mut(target) {
                    h.current = (h.current + amount).min(h.max);
                } else if let Ok((_, _, _, _, mut h, _, _, _, _, _, _, _, _)) = workers_q.get_mut(target) {
                    h.current = (h.current + amount).min(h.max);
                }
            }
            DeferredEffect::RepairBuilding { target, amount } => {
                if let Ok((_, _, _, _, _, mut h, _, _, _, _, _, _)) = bldgs_q.get_mut(target) {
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
                if let Ok((_, _, _, _, _, _, _, _, _, Some(mut p), _, _)) = bldgs_q.get_mut(station) {
                    if !p.parked.contains(&worker) {
                        p.parked.push(worker);
                    }
                }
            }
            DeferredEffect::UnparkFrom { station, worker } => {
                if let Ok((_, _, _, _, _, _, _, _, _, Some(mut p), _, _)) = bldgs_q.get_mut(station) {
                    p.parked.retain(|&e| e != worker);
                }
            }
            DeferredEffect::AttachCarry { unit, hauler } => {
                commands.entity(unit).try_insert(CarriedBy(hauler));
            }
            DeferredEffect::DropCarry { unit, pos } => {
                let mut alive = false;
                if let Ok((_, _, _, mut tf, h, _, _, _)) = combat_q.get_mut(unit) {
                    if !h.is_destroyed() {
                        tf.translation.x = pos.x;
                        tf.translation.y = pos.y;
                        alive = true;
                    }
                } else if let Ok((_, _, _, mut tf, h, _, _, _, _, _, _, _, _)) = workers_q.get_mut(unit) {
                    if !h.is_destroyed() {
                        tf.translation.x = pos.x;
                        tf.translation.y = pos.y;
                        alive = true;
                    }
                }
                if alive {
                    commands.entity(unit).try_remove::<CarriedBy>();
                }
            }
            DeferredEffect::DemolishTick {
                building,
                dt: ddt,
                faction,
            } => {
                if demolished_buildings.contains(&building) {
                    continue;
                }
                let mut finished_refund: Option<f32> = None;
                if let Ok((_, _, bldg, _, _, h, _, _, Some(mut demo), _, _, _)) =
                    bldgs_q.get_mut(building)
                {
                    if h.is_destroyed() {
                        continue;
                    }
                    demo.progress += ddt;
                    if demo.progress >= demo.duration {
                        let cost = bldg.kind.stats(&cfg).metal_cost;
                        finished_refund = Some(cost * cfg.health.demolition_refund_fraction);
                    }
                }
                if let Some(refund) = finished_refund {
                    demolished_buildings.insert(building);
                    commands.entity(building).try_despawn();
                    // Refund metal to nearest accepting Warehouse or deployed Hub
                    let mut rem = refund;
                    for (be, bf, bb, _, _, bh, _, mut binv, _, _, _, _) in bldgs_q.iter_mut() {
                        if be != building
                            && !bh.is_destroyed()
                            && !demolished_buildings.contains(&be)
                            && *bf == faction
                            && bb.kind == BuildingKind::Warehouse
                            && rem > 0.01
                        {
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

/// Picks the preferred recharge destination for a unit: always prefers the nearest
/// powered `RechargeStation` over the Hub when available (falling back to the deployed
/// Hub only if no powered RechargeStation exists or the drone lacks power to reach it).
fn pick_preferred_charger(
    faction: Faction,
    from: Vec2,
    power_current: f32,
    speed: f32,
    move_power_drain: f32,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    cfg: &GameConfig,
) -> Option<(Entity, Vec2, f32)> {
    let best_station = bldgs
        .iter()
        .filter(|b| b.faction == faction && b.kind == BuildingKind::RechargeStation && b.power_eff > 0.05)
        .min_by(|a, b| from.distance(a.pos).total_cmp(&from.distance(b.pos)))
        .map(|b| (b.entity, b.pos, b.service_radius));

    let best_hub = hubs
        .iter()
        .filter(|h| h.faction == faction)
        .min_by(|a, b| from.distance(a.pos).total_cmp(&from.distance(b.pos)))
        .map(|h| (h.entity, h.pos, cfg.power.hub_service_radius));

    if let Some((se, spos, srad)) = best_station {
        let dist = from.distance(spos);
        let travel_cost = (dist / speed.max(1.0)) * move_power_drain;
        let hub_closer = best_hub.is_some_and(|(_, hpos, _)| from.distance(hpos) < dist);
        // Always choose the Recharge Station unless the drone would literally run out of power
        // before reaching it while the Hub is closer.
        if !hub_closer || travel_cost <= power_current * 0.95 {
            return Some((se, spos, srad));
        }
    }
    best_hub
}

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
            Option<&FactoryState>,
        ),
        Without<Drone>,
    >,
    hubs_q: &mut Query<
        (Entity, &Faction, &Transform, &HubState, &ProductionPaused, &mut Inventory),
        (With<Drone>, Without<Building>, Without<WorkerTask>, Without<CombatUnit>),
    >,
) -> f32 {
    if let Ok((_, _, _, _, _, _, _, mut inv, _, _, _, _)) = bldgs_q.get_mut(entity) {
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
    claimed_repair: &mut HashSet<Entity>,
) -> Option<WorkerBehavior> {
    // 1. Check demolition orders first (Constructor-only)
    if let Some(b) = bldgs
        .iter()
        .filter(|b| b.faction == faction && b.has_demo)
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
    {
        return Some(WorkerBehavior::Demolishing(b.entity));
    }

    let find_ctor_metal = || {
        find_metal_source(faction, pos, bldgs, hubs, 1.0).or_else(|| {
            bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction && b.kind == BuildingKind::Smelter && b.metal >= 1.0
                })
                .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                .map(|b| b.entity)
        })
    };

    // 2. Strict FIFO order for queued construction sites (design.txt L48)
    if let Some(site) = sites.iter().find(|s| s.faction == faction) {
        if site.metal_needed > 0.01 {
            if inv.amount(ResourceKind::Metal) > 0.1 {
                return Some(WorkerBehavior::BuildingSite(site.entity));
            }
            if let Some(src) = find_ctor_metal() {
                return Some(WorkerBehavior::FetchingMetalForBuild {
                    source: src,
                    site: site.entity,
                });
            }
            return None;
        }
        return Some(WorkerBehavior::BuildingSite(site.entity));
    }

    // 3. Repair damaged friendly buildings (Constructor-only; excluding trenches & demolition targets)
    if let Some(b) = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && b.kind != BuildingKind::Trench
                && !b.has_demo
                && b.health < b.max_health - 2.0
                && !claimed_repair.contains(&b.entity)
        })
        .min_by(|a, b| (a.health / a.max_health).total_cmp(&(b.health / b.max_health)))
    {
        if inv.amount(ResourceKind::Metal) < 1.0 {
            if let Some(src) = find_ctor_metal() {
                return Some(WorkerBehavior::RefillingRepairMetal(src));
            }
            return None;
        }
        claimed_repair.insert(b.entity);
        return Some(WorkerBehavior::RepairingTarget(b.entity));
    }

    None
}

fn pick_miner_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    ores: &[OreSnap],
    fog: &FogOfWar,
    assigned_ore: Option<Entity>,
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

    // If assigned to a specific ore deposit, mine strictly from that deposit
    let deposit = if let Some(target_ore) = assigned_ore {
        ores.iter()
            .find(|o| o.entity == target_ore && o.remaining > 0.05)
    } else {
        ores.iter()
            .filter(|o| o.remaining > 0.05 && fog.is_revealed(faction, o.pos))
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
    };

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

fn pick_harvester_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    scraps: &[ScrapSnap],
    ores: &[OreSnap],
    fog: &FogOfWar,
    assigned_node: Option<Entity>,
) -> Option<WorkerBehavior> {
    let carrying_scrap = inv.amount(ResourceKind::Scrap);
    let carrying_ore = inv.amount(ResourceKind::Ore);

    // Prefer depositing Scrap at nearest RecyclingPlant with input space; fallback to Warehouse accepting Scrap
    let scrap_dropoff = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && b.kind == BuildingKind::RecyclingPlant
                && b.scrap_free_space >= 1.0
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        .or_else(|| {
            bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && b.kind == BuildingKind::Warehouse
                        && b.accepts_scrap
                        && b.scrap_free_space >= 1.0
                })
                .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        });

    // Prefer depositing Ore at nearest Smelter with input space; fallback to Warehouse accepting Ore
    let ore_dropoff = bldgs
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

    // If cargo is full, deposit what we have
    if inv.free_space() <= 0.5 {
        if carrying_scrap > 0.1 {
            return scrap_dropoff.map(|d| WorkerBehavior::DepositingScrap(d.entity));
        }
        if carrying_ore > 0.1 {
            return ore_dropoff.map(|d| WorkerBehavior::DepositingOre(d.entity));
        }
    }

    // If assigned to a specific ScrapHeap or OreDeposit, strictly gather from that node
    if let Some(target) = assigned_node {
        if let Some(s) = scraps.iter().find(|s| s.entity == target && s.remaining > 0.05) {
            if carrying_ore > 0.1 {
                if let Some(d) = ore_dropoff {
                    return Some(WorkerBehavior::DepositingOre(d.entity));
                }
            }
            if scrap_dropoff.is_some() || inv.free_space() > 0.5 {
                return Some(WorkerBehavior::HarvestingScrap(s.entity));
            }
        } else if let Some(o) = ores.iter().find(|o| o.entity == target && o.remaining > 0.05) {
            if carrying_scrap > 0.1 {
                if let Some(d) = scrap_dropoff {
                    return Some(WorkerBehavior::DepositingScrap(d.entity));
                }
            }
            if ore_dropoff.is_some() || inv.free_space() > 0.5 {
                return Some(WorkerBehavior::Mining(o.entity));
            }
        }
    } else {
        // Auto mode: prefer revealed ScrapHeaps, fall back to revealed OreDeposits
        let nearest_scrap = scraps
            .iter()
            .filter(|s| s.remaining > 0.05 && fog.is_revealed(faction, s.pos))
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));
        let nearest_ore = ores
            .iter()
            .filter(|o| o.remaining > 0.05 && fog.is_revealed(faction, o.pos))
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));

        if let Some(s) = nearest_scrap {
            if carrying_ore > 0.1 {
                if let Some(d) = ore_dropoff {
                    return Some(WorkerBehavior::DepositingOre(d.entity));
                }
            }
            if scrap_dropoff.is_some() || inv.free_space() > 0.5 {
                return Some(WorkerBehavior::HarvestingScrap(s.entity));
            }
        }
        if let Some(o) = nearest_ore {
            if carrying_scrap > 0.1 {
                if let Some(d) = scrap_dropoff {
                    return Some(WorkerBehavior::DepositingScrap(d.entity));
                }
            }
            if ore_dropoff.is_some() || inv.free_space() > 0.5 {
                return Some(WorkerBehavior::Mining(o.entity));
            }
        }
    }

    if carrying_scrap > 0.1 {
        return scrap_dropoff.map(|d| WorkerBehavior::DepositingScrap(d.entity));
    }
    if carrying_ore > 0.1 {
        return ore_dropoff.map(|d| WorkerBehavior::DepositingOre(d.entity));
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
                    BuildingKind::Smelter => {
                        (res == ResourceKind::Ore && tb.ore_free_space >= 1.0)
                            || (res == ResourceKind::ScrapMetal && tb.scrap_metal_free_space >= 1.0)
                    }
                    BuildingKind::RecyclingPlant => {
                        res == ResourceKind::Scrap && tb.scrap_free_space >= 1.0
                    }
                    BuildingKind::Factory => {
                        (res == ResourceKind::Metal && tb.metal_free_space >= 1.0)
                            || (res == ResourceKind::ArmorPlate
                                && tb.needs_armor_plates > 0.0
                                && tb.armor_plate_free_space >= 1.0)
                            || (res == ResourceKind::BatteryPack
                                && tb.needs_battery_packs > 0.0
                                && tb.battery_pack_free_space >= 1.0)
                    }
                    BuildingKind::RepairStation => {
                        res == ResourceKind::Metal && tb.metal_free_space >= 1.0
                    }
                    BuildingKind::AmmoDepot => {
                        res.is_ammo() && tb.accepts_ammo.contains(&res) && tb.free_space >= 1.0
                    }
                    BuildingKind::Warehouse => {
                        tb.free_space >= 1.0 && tb.accepts_warehouse_resource(res)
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
            if res == ResourceKind::ArmorPlate {
                if let Some(f) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.entity != assign.building
                            && b.kind == BuildingKind::Factory
                            && b.needs_armor_plates > 0.0
                            && b.armor_plate_free_space >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.armor_plate.total_cmp(&b.armor_plate))
                    })
                {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: f.entity,
                        resource: res,
                    });
                }
            }
            if res == ResourceKind::BatteryPack {
                if let Some(f) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.entity != assign.building
                            && b.kind == BuildingKind::Factory
                            && b.needs_battery_packs > 0.0
                            && b.battery_pack_free_space >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.battery_pack.total_cmp(&b.battery_pack))
                    })
                {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: f.entity,
                        resource: res,
                    });
                }
            }
            if res == ResourceKind::ScrapMetal {
                if let Some(s) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.entity != assign.building
                            && b.kind == BuildingKind::Smelter
                            && b.scrap_metal_free_space >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| (a.ore + a.scrap_metal).total_cmp(&(b.ore + b.scrap_metal)))
                    })
                {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: s.entity,
                        resource: res,
                    });
                }
            }
            if res == ResourceKind::Scrap {
                if let Some(rp) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.entity != assign.building
                            && b.kind == BuildingKind::RecyclingPlant
                            && b.scrap_free_space >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.scrap.total_cmp(&b.scrap))
                    })
                {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: rp.entity,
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
                        && b.accepts_warehouse_resource(res)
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
                            && matches!(b.kind, BuildingKind::Factory | BuildingKind::RepairStation)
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
                    // Prefer ScrapMetal (from Warehouse or RecyclingPlant), then Ore from Warehouse
                    let scrap_src = bldgs
                        .iter()
                        .filter(|b| {
                            b.faction == faction
                                && (b.kind == BuildingKind::Warehouse
                                    || b.kind == BuildingKind::RecyclingPlant)
                                && b.scrap_metal >= 1.0
                        })
                        .min_by(|a, b| tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos)));
                    if let Some(src) = scrap_src {
                        return Some(WorkerBehavior::TransportPickup {
                            source: src.entity,
                            dest: tb.entity,
                            resource: ResourceKind::ScrapMetal,
                            amount: tb.scrap_metal_free_space.min(src.scrap_metal).min(45.0),
                        });
                    }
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
                            amount: tb.ore_free_space.min(wh.ore).min(45.0),
                        });
                    }
                }
                BuildingKind::RecyclingPlant if tb.scrap_free_space >= 5.0 => {
                    if let Some(wh) = bldgs
                        .iter()
                        .filter(|b| {
                            b.faction == faction
                                && b.kind == BuildingKind::Warehouse
                                && b.scrap >= 1.0
                        })
                        .min_by(|a, b| tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos)))
                    {
                        return Some(WorkerBehavior::TransportPickup {
                            source: wh.entity,
                            dest: tb.entity,
                            resource: ResourceKind::Scrap,
                            amount: tb.scrap_free_space.min(wh.scrap).min(45.0),
                        });
                    }
                }
                BuildingKind::Factory | BuildingKind::RepairStation => {
                    // If this Factory needs Battery Packs (e.g. Light Combat), fetch packs when short
                    if tb.kind == BuildingKind::Factory
                        && tb.needs_battery_packs > 0.0
                        && tb.battery_pack < (tb.needs_battery_packs * 4.0).max(6.0)
                        && tb.battery_pack_free_space >= 1.0
                    {
                        let pack_src = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.kind == BuildingKind::Warehouse
                                    && b.battery_pack >= 1.0
                            })
                            .min_by(|a, b| tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos)))
                            .map(|b| (b.entity, b.battery_pack))
                            .or_else(|| {
                                bldgs
                                    .iter()
                                    .filter(|b| {
                                        b.faction == faction
                                            && b.kind == BuildingKind::RecyclingPlant
                                            && b.battery_pack >= 1.0
                                    })
                                    .min_by(|a, b| {
                                        tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos))
                                    })
                                    .map(|b| (b.entity, b.battery_pack))
                            });
                        if let Some((src_e, avail)) = pack_src {
                            let want = ((tb.needs_battery_packs * 4.0).max(6.0) - tb.battery_pack)
                                .max(1.0)
                                .min(tb.battery_pack_free_space)
                                .min(avail)
                                .min(45.0);
                            return Some(WorkerBehavior::TransportPickup {
                                source: src_e,
                                dest: tb.entity,
                                resource: ResourceKind::BatteryPack,
                                amount: want,
                            });
                        }
                    }
                    // If this Factory needs Armor Plates (e.g. Heavy Combat), fetch plates when short
                    if tb.kind == BuildingKind::Factory
                        && tb.needs_armor_plates > 0.0
                        && tb.armor_plate < (tb.needs_armor_plates * 2.0).max(12.0)
                        && tb.armor_plate_free_space >= 2.0
                    {
                        let plate_src = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.kind == BuildingKind::Warehouse
                                    && b.armor_plate >= 1.0
                            })
                            .min_by(|a, b| tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos)))
                            .map(|b| (b.entity, b.armor_plate))
                            .or_else(|| {
                                bldgs
                                    .iter()
                                    .filter(|b| {
                                        b.faction == faction
                                            && b.entity != tb.entity
                                            && b.kind == BuildingKind::Factory
                                            && b.needs_armor_plates <= 0.0
                                            && b.armor_plate >= 2.0
                                    })
                                    .min_by(|a, b| {
                                        tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos))
                                    })
                                    .map(|b| (b.entity, b.armor_plate))
                            });
                        if let Some((src_e, avail)) = plate_src {
                            let want = ((tb.needs_armor_plates * 2.0).max(12.0) - tb.armor_plate)
                                .max(2.0)
                                .min(tb.armor_plate_free_space)
                                .min(avail)
                                .min(45.0);
                            return Some(WorkerBehavior::TransportPickup {
                                source: src_e,
                                dest: tb.entity,
                                resource: ResourceKind::ArmorPlate,
                                amount: want,
                            });
                        }
                    }
                    if tb.metal_free_space >= 5.0 {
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
                }
                BuildingKind::AmmoDepot if tb.free_space >= 5.0 => {
                    // Pull accepted ammo from Factory or Warehouse into this Ammo Depot
                    for af in bldgs
                        .iter()
                        .filter(|b| b.faction == faction && b.kind == BuildingKind::Factory)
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
                    // Pull accepted Smelter Metal or Factory Ammo / Armor Plates into this Warehouse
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
                    if tb.accepts_scrap_metal {
                        if let Some(rp) = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.kind == BuildingKind::RecyclingPlant
                                    && b.scrap_metal >= 5.0
                            })
                            .max_by(|a, b| a.scrap_metal.total_cmp(&b.scrap_metal))
                        {
                            return Some(WorkerBehavior::TransportPickup {
                                source: rp.entity,
                                dest: tb.entity,
                                resource: ResourceKind::ScrapMetal,
                                amount: rp.scrap_metal.min(tb.free_space).min(45.0),
                            });
                        }
                    }
                    if tb.accepts_battery_pack {
                        if let Some(rp) = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.kind == BuildingKind::RecyclingPlant
                                    && b.battery_pack >= 1.0
                            })
                            .max_by(|a, b| a.battery_pack.total_cmp(&b.battery_pack))
                        {
                            return Some(WorkerBehavior::TransportPickup {
                                source: rp.entity,
                                dest: tb.entity,
                                resource: ResourceKind::BatteryPack,
                                amount: rp.battery_pack.min(tb.free_space).min(45.0),
                            });
                        }
                    }
                    if tb.accepts_armor_plate {
                        if let Some(fac) = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.kind == BuildingKind::Factory
                                    && b.needs_armor_plates <= 0.0
                                    && b.armor_plate >= 2.0
                            })
                            .max_by(|a, b| a.armor_plate.total_cmp(&b.armor_plate))
                        {
                            return Some(WorkerBehavior::TransportPickup {
                                source: fac.entity,
                                dest: tb.entity,
                                resource: ResourceKind::ArmorPlate,
                                amount: fac.armor_plate.min(tb.free_space).min(45.0),
                            });
                        }
                    }
                    for af in bldgs
                        .iter()
                        .filter(|b| b.faction == faction && b.kind == BuildingKind::Factory)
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
            if th.queued_metal_needed > th.metal + th.metal_incoming + 0.01 && th.free_space >= 1.0 {
                let deficit = (th.queued_metal_needed - (th.metal + th.metal_incoming)).max(0.0);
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
                        amount: deficit.max(1.0).min(src.metal).min(th.free_space).min(45.0),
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
                                            BuildingKind::Factory | BuildingKind::RepairStation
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
                BuildingKind::RecyclingPlant => {
                    if tb.battery_pack >= 1.0 {
                        let dest = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.kind == BuildingKind::Factory
                                    && b.needs_battery_packs > 0.0
                                    && b.battery_pack < (b.needs_battery_packs * 4.0).max(6.0)
                                    && b.battery_pack_free_space >= 1.0
                            })
                            .min_by(|a, b| {
                                (a.is_paused as u8)
                                    .cmp(&(b.is_paused as u8))
                                    .then_with(|| a.battery_pack.total_cmp(&b.battery_pack))
                            })
                            .map(|b| (b.entity, b.battery_pack_free_space))
                            .or_else(|| {
                                bldgs
                                    .iter()
                                    .filter(|b| {
                                        b.faction == faction
                                            && b.kind == BuildingKind::Warehouse
                                            && b.accepts_battery_pack
                                            && b.free_space >= 1.0
                                    })
                                    .min_by(|a, b| {
                                        tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos))
                                    })
                                    .map(|b| (b.entity, b.free_space))
                            });
                        if let Some((dest_e, space)) = dest {
                            return Some(WorkerBehavior::TransportPickup {
                                source: tb.entity,
                                dest: dest_e,
                                resource: ResourceKind::BatteryPack,
                                amount: tb.battery_pack.min(space).min(45.0),
                            });
                        }
                    }
                    if tb.scrap_metal >= 5.0 {
                        let dest = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.kind == BuildingKind::Smelter
                                    && b.scrap_metal_free_space >= 5.0
                            })
                            .min_by(|a, b| {
                                (a.is_paused as u8)
                                    .cmp(&(b.is_paused as u8))
                                    .then_with(|| (a.ore + a.scrap_metal).total_cmp(&(b.ore + b.scrap_metal)))
                            })
                            .map(|b| (b.entity, b.scrap_metal_free_space))
                            .or_else(|| {
                                bldgs
                                    .iter()
                                    .filter(|b| {
                                        b.faction == faction
                                            && b.kind == BuildingKind::Warehouse
                                            && b.accepts_scrap_metal
                                            && b.free_space >= 5.0
                                    })
                                    .min_by(|a, b| {
                                        tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos))
                                    })
                                    .map(|b| (b.entity, b.free_space))
                            });
                        if let Some((dest_e, space)) = dest {
                            return Some(WorkerBehavior::TransportPickup {
                                source: tb.entity,
                                dest: dest_e,
                                resource: ResourceKind::ScrapMetal,
                                amount: tb.scrap_metal.min(space).min(45.0),
                            });
                        }
                    }
                }
                BuildingKind::Factory => {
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
                    // Unload Armor Plates produced here (never steal plates from a Factory that needs them as input)
                    if tb.needs_armor_plates <= 0.0 && tb.armor_plate >= 2.0 {
                        let dest = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.entity != tb.entity
                                    && b.kind == BuildingKind::Factory
                                    && b.needs_armor_plates > 0.0
                                    && b.armor_plate < (b.needs_armor_plates * 2.0).max(12.0)
                                    && b.armor_plate_free_space >= 2.0
                            })
                            .min_by(|a, b| {
                                (a.is_paused as u8)
                                    .cmp(&(b.is_paused as u8))
                                    .then_with(|| a.armor_plate.total_cmp(&b.armor_plate))
                            })
                            .map(|b| (b.entity, b.armor_plate_free_space))
                            .or_else(|| {
                                bldgs
                                    .iter()
                                    .filter(|b| {
                                        b.faction == faction
                                            && b.kind == BuildingKind::Warehouse
                                            && b.accepts_armor_plate
                                            && b.free_space >= 2.0
                                    })
                                    .min_by(|a, b| {
                                        tb.pos.distance(a.pos).total_cmp(&tb.pos.distance(b.pos))
                                    })
                                    .map(|b| (b.entity, b.free_space))
                            });
                        if let Some((dest_e, space)) = dest {
                            return Some(WorkerBehavior::TransportPickup {
                                source: tb.entity,
                                dest: dest_e,
                                resource: ResourceKind::ArmorPlate,
                                amount: tb.armor_plate.min(space).min(45.0),
                            });
                        }
                    }
                }
                BuildingKind::Warehouse => {
                    // Evacuate rejected items first, then distribute Metal / Armor Plates / Ore / Ammo out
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
                                            && b.accepts_warehouse_resource(res)))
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
                    if tb.battery_pack >= 1.0 {
                        if let Some(fac) = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.kind == BuildingKind::Factory
                                    && b.needs_battery_packs > 0.0
                                    && b.battery_pack < (b.needs_battery_packs * 4.0).max(6.0)
                                    && b.battery_pack_free_space >= 1.0
                            })
                            .min_by(|a, b| {
                                (a.is_paused as u8)
                                    .cmp(&(b.is_paused as u8))
                                    .then_with(|| a.battery_pack.total_cmp(&b.battery_pack))
                            })
                        {
                            return Some(WorkerBehavior::TransportPickup {
                                source: tb.entity,
                                dest: fac.entity,
                                resource: ResourceKind::BatteryPack,
                                amount: tb.battery_pack.min(fac.battery_pack_free_space).min(45.0),
                            });
                        }
                    }
                    if tb.armor_plate >= 2.0 {
                        if let Some(fac) = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.kind == BuildingKind::Factory
                                    && b.needs_armor_plates > 0.0
                                    && b.armor_plate < (b.needs_armor_plates * 2.0).max(12.0)
                                    && b.armor_plate_free_space >= 2.0
                            })
                            .min_by(|a, b| {
                                (a.is_paused as u8)
                                    .cmp(&(b.is_paused as u8))
                                    .then_with(|| a.armor_plate.total_cmp(&b.armor_plate))
                            })
                        {
                            return Some(WorkerBehavior::TransportPickup {
                                source: tb.entity,
                                dest: fac.entity,
                                resource: ResourceKind::ArmorPlate,
                                amount: tb.armor_plate.min(fac.armor_plate_free_space).min(45.0),
                            });
                        }
                    }
                    if tb.metal >= 5.0 {
                        if let Some(hub) = hubs.iter().find(|h| {
                            h.faction == faction
                                && !h.is_paused
                                && h.queued_metal_needed > h.metal + h.metal_incoming + 0.01
                                && h.free_space >= 1.0
                        }) {
                            let def =
                                (hub.queued_metal_needed - (hub.metal + hub.metal_incoming)).max(0.0);
                            return Some(WorkerBehavior::TransportPickup {
                                source: tb.entity,
                                dest: hub.entity,
                                resource: ResourceKind::Metal,
                                amount: def.max(1.0).min(tb.metal).min(hub.free_space).min(45.0),
                            });
                        }
                        if let Some(c) = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.metal_free_space >= 5.0
                                    && matches!(
                                        b.kind,
                                        BuildingKind::Factory | BuildingKind::RepairStation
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
                    if tb.scrap >= 5.0 {
                        if let Some(rp) = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.kind == BuildingKind::RecyclingPlant
                                    && b.scrap_free_space >= 5.0
                            })
                            .min_by(|a, b| {
                                (a.is_paused as u8)
                                    .cmp(&(b.is_paused as u8))
                                    .then_with(|| a.scrap.total_cmp(&b.scrap))
                            })
                        {
                            return Some(WorkerBehavior::TransportPickup {
                                source: tb.entity,
                                dest: rp.entity,
                                resource: ResourceKind::Scrap,
                                amount: tb.scrap.min(rp.scrap_free_space).min(45.0),
                            });
                        }
                    }
                    if tb.scrap_metal >= 5.0 {
                        if let Some(sm) = bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.kind == BuildingKind::Smelter
                                    && b.scrap_metal_free_space >= 5.0
                            })
                            .min_by(|a, b| {
                                (a.is_paused as u8)
                                    .cmp(&(b.is_paused as u8))
                                    .then_with(|| (a.ore + a.scrap_metal).total_cmp(&(b.ore + b.scrap_metal)))
                            })
                        {
                            return Some(WorkerBehavior::TransportPickup {
                                source: tb.entity,
                                dest: sm.entity,
                                resource: ResourceKind::ScrapMetal,
                                amount: tb.scrap_metal.min(sm.scrap_metal_free_space).min(45.0),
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
                                BuildingKind::Factory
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
            if res == ResourceKind::ArmorPlate {
                if let Some(fac) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.kind == BuildingKind::Factory
                            && b.needs_armor_plates > 0.0
                            && b.armor_plate_free_space >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.armor_plate.total_cmp(&b.armor_plate))
                    })
                {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: fac.entity,
                        resource: res,
                    });
                }
            }
            if res == ResourceKind::BatteryPack {
                if let Some(fac) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.kind == BuildingKind::Factory
                            && b.needs_battery_packs > 0.0
                            && b.battery_pack_free_space >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.battery_pack.total_cmp(&b.battery_pack))
                    })
                {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: fac.entity,
                        resource: res,
                    });
                }
            }
            if res == ResourceKind::ScrapMetal {
                if let Some(s) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.kind == BuildingKind::Smelter
                            && b.scrap_metal_free_space >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| (a.ore + a.scrap_metal).total_cmp(&(b.ore + b.scrap_metal)))
                    })
                {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: s.entity,
                        resource: res,
                    });
                }
            }
            if res == ResourceKind::Scrap {
                if let Some(rp) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.kind == BuildingKind::RecyclingPlant
                            && b.scrap_free_space >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.scrap.total_cmp(&b.scrap))
                    })
                {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: rp.entity,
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
                        && b.accepts_warehouse_resource(res)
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
                            && matches!(b.kind, BuildingKind::Factory | BuildingKind::RepairStation)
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
                && h.queued_metal_needed > h.metal + h.metal_incoming + 0.01
                && h.free_space >= 1.0
        })?;
        let deficit = (hub.queued_metal_needed - (hub.metal + hub.metal_incoming)).max(0.0);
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
            amount: deficit.max(1.0).min(src.metal).min(hub.free_space).min(45.0),
        })
    };

    // Helper: feed Battery Packs to Factories building recipes that require them (e.g. Light Combat)
    let try_feed_battery_packs = |want_paused: bool| -> Option<WorkerBehavior> {
        let dest = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && b.kind == BuildingKind::Factory
                    && b.is_paused == want_paused
                    && b.needs_battery_packs > 0.0
                    && b.battery_pack < (b.needs_battery_packs * 4.0).max(6.0)
                    && b.battery_pack_free_space >= 1.0
            })
            .min_by(|a, b| a.battery_pack.total_cmp(&b.battery_pack))?;

        let src = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction && b.kind == BuildingKind::Warehouse && b.battery_pack >= 1.0
            })
            .min_by(|a, b| dest.pos.distance(a.pos).total_cmp(&dest.pos.distance(b.pos)))
            .map(|b| (b.entity, b.battery_pack))
            .or_else(|| {
                bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.kind == BuildingKind::RecyclingPlant
                            && b.battery_pack >= 1.0
                    })
                    .min_by(|a, b| dest.pos.distance(a.pos).total_cmp(&dest.pos.distance(b.pos)))
                    .map(|b| (b.entity, b.battery_pack))
            })?;

        let want = ((dest.needs_battery_packs * 4.0).max(6.0) - dest.battery_pack)
            .max(1.0)
            .min(dest.battery_pack_free_space)
            .min(src.1)
            .min(45.0);
        if want < 1.0 {
            return None;
        }
        Some(WorkerBehavior::TransportPickup {
            source: src.0,
            dest: dest.entity,
            resource: ResourceKind::BatteryPack,
            amount: want,
        })
    };

    // Helper: feed Armor Plates to Factories building recipes that require them (e.g. Heavy Combat)
    let try_feed_armor_plates = |want_paused: bool| -> Option<WorkerBehavior> {
        let dest = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && b.kind == BuildingKind::Factory
                    && b.is_paused == want_paused
                    && b.needs_armor_plates > 0.0
                    && b.armor_plate < (b.needs_armor_plates * 2.0).max(12.0)
                    && b.armor_plate_free_space >= 2.0
            })
            .min_by(|a, b| a.armor_plate.total_cmp(&b.armor_plate))?;

        let src = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction && b.kind == BuildingKind::Warehouse && b.armor_plate >= 1.0
            })
            .min_by(|a, b| dest.pos.distance(a.pos).total_cmp(&dest.pos.distance(b.pos)))
            .map(|b| (b.entity, b.armor_plate))
            .or_else(|| {
                bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.entity != dest.entity
                            && b.kind == BuildingKind::Factory
                            && b.needs_armor_plates <= 0.0
                            && b.armor_plate >= 2.0
                    })
                    .min_by(|a, b| dest.pos.distance(a.pos).total_cmp(&dest.pos.distance(b.pos)))
                    .map(|b| (b.entity, b.armor_plate))
            })?;

        let want = ((dest.needs_armor_plates * 2.0).max(12.0) - dest.armor_plate)
            .max(2.0)
            .min(dest.armor_plate_free_space)
            .min(src.1)
            .min(45.0);
        if want < 1.0 {
            return None;
        }
        Some(WorkerBehavior::TransportPickup {
            source: src.0,
            dest: dest.entity,
            resource: ResourceKind::ArmorPlate,
            amount: want,
        })
    };

    // Helper: feed Metal to Factory and RepairStation (filtering by paused state)
    let try_feed_metal_consumer = |want_paused: bool| -> Option<WorkerBehavior> {
        let target_metal = |b: &BuildingSnap| -> f32 {
            match b.kind {
                BuildingKind::Factory => match b.factory_recipe.map(|r| r.section()) {
                    Some(FactorySection::Ammo) => 35.0,
                    Some(FactorySection::Metals) => 45.0,
                    _ => 100.0,
                },
                BuildingKind::RepairStation => 55.0,
                _ => 100.0,
            }
        };
        let dest = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && b.is_paused == want_paused
                    && b.metal_free_space >= 10.0
                    && match b.kind {
                        BuildingKind::Factory => b.metal < target_metal(b),
                        BuildingKind::RepairStation => b.metal < 55.0,
                        _ => false,
                    }
            })
            .min_by(|a, b| {
                let fa = a.metal / target_metal(a);
                let fb = b.metal / target_metal(b);
                fa.total_cmp(&fb)
            })?;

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
                    .find_map(|h| {
                        if h.faction != faction {
                            return None;
                        }
                        let reserve = if h.queued_metal_needed > 0.1 {
                            h.queued_metal_needed + 20.0
                        } else {
                            10.0
                        };
                        let surplus = h.metal - reserve;
                        (surplus >= 15.0).then_some((h.entity, surplus))
                    })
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

    // Helper: feed Scrap Metal or Ore to Smelter (filtering by paused state)
    let try_feed_smelter = |want_paused: bool| -> Option<WorkerBehavior> {
        let smelter = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && b.kind == BuildingKind::Smelter
                    && b.is_paused == want_paused
                    && b.ore_free_space >= 10.0
            })
            .min_by(|a, b| (a.ore + a.scrap_metal).total_cmp(&(b.ore + b.scrap_metal)))?;
        // Prefer ScrapMetal (from Warehouse or directly from RecyclingPlant), then Ore from Warehouse
        if let Some(src) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && (b.kind == BuildingKind::Warehouse
                        || b.kind == BuildingKind::RecyclingPlant)
                    && b.scrap_metal >= 5.0
            })
            .min_by(|a, b| smelter.pos.distance(a.pos).total_cmp(&smelter.pos.distance(b.pos)))
        {
            return Some(WorkerBehavior::TransportPickup {
                source: src.entity,
                dest: smelter.entity,
                resource: ResourceKind::ScrapMetal,
                amount: smelter.scrap_metal_free_space.min(src.scrap_metal).min(45.0),
            });
        }
        let wh = bldgs
            .iter()
            .filter(|b| b.faction == faction && b.kind == BuildingKind::Warehouse && b.ore >= 5.0)
            .min_by(|a, b| smelter.pos.distance(a.pos).total_cmp(&smelter.pos.distance(b.pos)))?;
        Some(WorkerBehavior::TransportPickup {
            source: wh.entity,
            dest: smelter.entity,
            resource: ResourceKind::Ore,
            amount: smelter.ore_free_space.min(wh.ore).min(45.0),
        })
    };

    // Helper: feed Scrap to RecyclingPlant from Warehouse (filtering by paused state)
    let try_feed_recycling_plant = |want_paused: bool| -> Option<WorkerBehavior> {
        let rp = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && b.kind == BuildingKind::RecyclingPlant
                    && b.is_paused == want_paused
                    && b.scrap_free_space >= 10.0
            })
            .min_by(|a, b| a.scrap.total_cmp(&b.scrap))?;
        let wh = bldgs
            .iter()
            .filter(|b| b.faction == faction && b.kind == BuildingKind::Warehouse && b.scrap >= 5.0)
            .min_by(|a, b| rp.pos.distance(a.pos).total_cmp(&rp.pos.distance(b.pos)))?;
        Some(WorkerBehavior::TransportPickup {
            source: wh.entity,
            dest: rp.entity,
            resource: ResourceKind::Scrap,
            amount: rp.scrap_free_space.min(wh.scrap).min(45.0),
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
                ResourceKind::Scrap => bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.kind == BuildingKind::RecyclingPlant
                            && b.scrap_free_space >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| wh.pos.distance(a.pos).total_cmp(&wh.pos.distance(b.pos)))
                    })
                    .map(|b| (b.entity, b.scrap_free_space))
                    .or_else(|| {
                        bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.entity != wh.entity
                                    && b.kind == BuildingKind::Warehouse
                                    && b.accepts_scrap
                                    && b.free_space >= 1.0
                            })
                            .min_by(|a, b| wh.pos.distance(a.pos).total_cmp(&wh.pos.distance(b.pos)))
                            .map(|b| (b.entity, b.free_space))
                    }),
                ResourceKind::ScrapMetal => bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.kind == BuildingKind::Smelter
                            && b.scrap_metal_free_space >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| wh.pos.distance(a.pos).total_cmp(&wh.pos.distance(b.pos)))
                    })
                    .map(|b| (b.entity, b.scrap_metal_free_space))
                    .or_else(|| {
                        bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.entity != wh.entity
                                    && b.kind == BuildingKind::Warehouse
                                    && b.accepts_scrap_metal
                                    && b.free_space >= 1.0
                            })
                            .min_by(|a, b| wh.pos.distance(a.pos).total_cmp(&wh.pos.distance(b.pos)))
                            .map(|b| (b.entity, b.free_space))
                    }),
                ResourceKind::BatteryPack => bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.kind == BuildingKind::Factory
                            && b.needs_battery_packs > 0.0
                            && b.battery_pack_free_space >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.battery_pack.total_cmp(&b.battery_pack))
                    })
                    .map(|b| (b.entity, b.battery_pack_free_space))
                    .or_else(|| {
                        bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.entity != wh.entity
                                    && b.kind == BuildingKind::Warehouse
                                    && b.accepts_battery_pack
                                    && b.free_space >= 1.0
                            })
                            .min_by(|a, b| wh.pos.distance(a.pos).total_cmp(&wh.pos.distance(b.pos)))
                            .map(|b| (b.entity, b.free_space))
                    }),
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
                                        BuildingKind::Factory | BuildingKind::RepairStation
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
                ResourceKind::ArmorPlate => bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.kind == BuildingKind::Factory
                            && b.needs_armor_plates > 0.0
                            && b.armor_plate_free_space >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.armor_plate.total_cmp(&b.armor_plate))
                    })
                    .map(|b| (b.entity, b.armor_plate_free_space))
                    .or_else(|| {
                        bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.entity != wh.entity
                                    && b.kind == BuildingKind::Warehouse
                                    && b.accepts_armor_plate
                                    && b.free_space >= 1.0
                            })
                            .min_by(|a, b| wh.pos.distance(a.pos).total_cmp(&wh.pos.distance(b.pos)))
                            .map(|b| (b.entity, b.free_space))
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

    // Helper: unload RecyclingPlant outputs (ScrapMetal -> Smelter/Warehouse, BatteryPack -> Factory/Warehouse)
    let try_unload_recycling_plant = |min_output: f32| -> Option<WorkerBehavior> {
        let rp = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && b.kind == BuildingKind::RecyclingPlant
                    && (b.scrap_metal + b.battery_pack) >= min_output
            })
            .max_by(|a, b| {
                (a.scrap_metal + a.battery_pack).total_cmp(&(b.scrap_metal + b.battery_pack))
            })?;
        // Unload ScrapMetal first when it makes up the bulk of output: prefer Smelter directly, then Warehouse
        if rp.scrap_metal >= 5.0 && rp.scrap_metal >= rp.battery_pack {
            let dest = bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && b.kind == BuildingKind::Smelter
                        && b.scrap_metal_free_space >= 5.0
                })
                .min_by(|a, b| {
                    (a.is_paused as u8)
                        .cmp(&(b.is_paused as u8))
                        .then_with(|| (a.ore + a.scrap_metal).total_cmp(&(b.ore + b.scrap_metal)))
                })
                .map(|b| (b.entity, b.scrap_metal_free_space))
                .or_else(|| {
                    bldgs
                        .iter()
                        .filter(|b| {
                            b.faction == faction
                                && b.kind == BuildingKind::Warehouse
                                && b.accepts_scrap_metal
                                && b.free_space >= 5.0
                        })
                        .min_by(|a, b| rp.pos.distance(a.pos).total_cmp(&rp.pos.distance(b.pos)))
                        .map(|b| (b.entity, b.free_space))
                });
            if let Some((dest_e, space)) = dest {
                return Some(WorkerBehavior::TransportPickup {
                    source: rp.entity,
                    dest: dest_e,
                    resource: ResourceKind::ScrapMetal,
                    amount: rp.scrap_metal.min(space).min(45.0),
                });
            }
        }
        if rp.battery_pack >= 1.0 {
            let dest = bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && b.kind == BuildingKind::Factory
                        && b.needs_battery_packs > 0.0
                        && b.battery_pack < (b.needs_battery_packs * 4.0).max(6.0)
                        && b.battery_pack_free_space >= 1.0
                })
                .min_by(|a, b| {
                    (a.is_paused as u8)
                        .cmp(&(b.is_paused as u8))
                        .then_with(|| a.battery_pack.total_cmp(&b.battery_pack))
                })
                .map(|b| (b.entity, b.battery_pack_free_space))
                .or_else(|| {
                    bldgs
                        .iter()
                        .filter(|b| {
                            b.faction == faction
                                && b.kind == BuildingKind::Warehouse
                                && b.accepts_battery_pack
                                && b.free_space >= 1.0
                        })
                        .min_by(|a, b| rp.pos.distance(a.pos).total_cmp(&rp.pos.distance(b.pos)))
                        .map(|b| (b.entity, b.free_space))
                });
            if let Some((dest_e, space)) = dest {
                return Some(WorkerBehavior::TransportPickup {
                    source: rp.entity,
                    dest: dest_e,
                    resource: ResourceKind::BatteryPack,
                    amount: rp.battery_pack.min(space).min(45.0),
                });
            }
        }
        None
    };

    // 2. Urgent Smelter / RecyclingPlant unload when output is nearly full
    if let Some(job) = try_unload_smelter(40.0) {
        return Some(job);
    }
    if let Some(job) = try_unload_recycling_plant(50.0) {
        return Some(job);
    }

    // 3. Feed ACTIVE (unpaused) Battery Pack, Armor Plate & Metal consumers (Factory, RepairStation)
    if let Some(job) = try_feed_battery_packs(false) {
        return Some(job);
    }
    if let Some(job) = try_feed_armor_plates(false) {
        return Some(job);
    }
    if let Some(job) = try_feed_metal_consumer(false) {
        return Some(job);
    }

    // 4. Feed ACTIVE (unpaused) Smelters (ScrapMetal / Ore) and RecyclingPlants (Scrap)
    if let Some(job) = try_feed_smelter(false) {
        return Some(job);
    }
    if let Some(job) = try_feed_recycling_plant(false) {
        return Some(job);
    }

    // 4b. Routine Smelter & RecyclingPlant unload -> Warehouse (once active consumers are fed)
    if let Some(job) = try_unload_smelter(10.0) {
        return Some(job);
    }
    if let Some(job) = try_unload_recycling_plant(10.0) {
        return Some(job);
    }

    // 5. Unload Factory Ammo -> AmmoDepot (or Warehouse)
    for af in bldgs
        .iter()
        .filter(|b| b.faction == faction && b.kind == BuildingKind::Factory)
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

    // 5b. Unload Factory Armor Plates (output) -> Warehouse
    for fac in bldgs.iter().filter(|b| {
        b.faction == faction
            && b.kind == BuildingKind::Factory
            && b.needs_armor_plates <= 0.0
            && b.armor_plate >= 4.0
    }) {
        if let Some(wh) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && b.kind == BuildingKind::Warehouse
                    && b.accepts_armor_plate
                    && b.free_space >= 4.0
            })
            .min_by(|a, b| fac.pos.distance(a.pos).total_cmp(&fac.pos.distance(b.pos)))
        {
            return Some(WorkerBehavior::TransportPickup {
                source: fac.entity,
                dest: wh.entity,
                resource: ResourceKind::ArmorPlate,
                amount: fac.armor_plate.min(wh.free_space).min(45.0),
            });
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
    if let Some(job) = try_feed_battery_packs(true) {
        return Some(job);
    }
    if let Some(job) = try_feed_armor_plates(true) {
        return Some(job);
    }
    if let Some(job) = try_feed_metal_consumer(true) {
        return Some(job);
    }
    if let Some(job) = try_feed_smelter(true) {
        return Some(job);
    }
    if let Some(job) = try_feed_recycling_plant(true) {
        return Some(job);
    }

    None
}

fn pick_recharge_job(
    faction: Faction,
    pos: Vec2,
    power: &Power,
    speed: f32,
    move_power_drain: f32,
    cfg: &GameConfig,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    units: &[UnitSnap],
    claimed: &mut HashSet<Entity>,
) -> Option<WorkerBehavior> {
    // If below 55% power and idle, top up at a Recharge Station (or Hub fallback), never a Power Plant
    if power.fraction() < 0.55 {
        if let Some((ch, _, _)) = pick_preferred_charger(
            faction,
            pos,
            power.current,
            speed,
            move_power_drain,
            bldgs,
            hubs,
            cfg,
        ) {
            return Some(WorkerBehavior::SeekingRecharge(ch));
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

    // Buildings are repaired exclusively by Constructor Drones.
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

    // Pick up medium or smaller disabled (Heavy damage) units that are NOT already
    // inside a friendly RepairStation's service radius (prevents hauler juggling!).
    let target = units
        .iter()
        .filter(|u| {
            let at_repair_station = bldgs.iter().any(|b| {
                b.faction == faction
                    && b.kind == BuildingKind::RepairStation
                    && u.pos.distance(b.pos) <= b.service_radius
            });
            u.faction == faction
                && u.kind.size_class() <= SizeClass::Medium
                && u.health_tier == DamageTier::Heavy
                && !u.is_carried
                && !at_repair_station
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
            scrap: 0.0,
            scrap_metal: 0.0,
            metal,
            armor_plate: 0.0,
            battery_pack: 0.0,
            free_space: metal_free,
            ore_free_space: metal_free,
            scrap_free_space: metal_free,
            scrap_metal_free_space: metal_free,
            metal_free_space: metal_free,
            armor_plate_free_space: 100.0,
            battery_pack_free_space: 100.0,
            accepts_ore: true,
            accepts_scrap: true,
            accepts_scrap_metal: true,
            accepts_metal: true,
            accepts_armor_plate: true,
            accepts_battery_pack: true,
            ammo_amounts: HashMap::new(),
            accepts_ammo: HashSet::new(),
            rejected_resources: Vec::new(),
            has_demo: false,
            is_paused,
            factory_recipe: if kind == BuildingKind::Factory {
                Some(FactoryRecipe::Drone(DroneKind::LightCombat))
            } else {
                None
            },
            needs_armor_plates: 0.0,
            needs_battery_packs: 0.0,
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
            metal_incoming: 0.0,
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
        let paused_df = mk_bldg(2, BuildingKind::Factory, 0.0, 160.0, true);
        let active_df = mk_bldg(3, BuildingKind::Factory, 20.0, 140.0, false);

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
        let mut claimed = HashSet::new();
        let cjob = pick_constructor_job(
            Faction::Blue,
            Vec2::ZERO,
            &empty_inv,
            &[wh1, smelter],
            &[empty_hub],
            &[site],
            &mut claimed,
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
        let df = mk_bldg(22, BuildingKind::Factory, 15.0, 145.0, false);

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
        let df = mk_bldg(32, BuildingKind::Factory, 0.0, 160.0, false);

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

        let df = mk_bldg(42, BuildingKind::Factory, 0.0, 160.0, false);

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

    #[test]
    fn units_prefer_recharge_station_over_closer_hub_when_available() {
        let cfg = GameConfig::load_from_disk();
        let hub = HubSnap {
            entity: Entity::from_bits(50),
            faction: Faction::Blue,
            pos: Vec2::new(40.0, 0.0), // very close to drone at (0, 0)
            radius: 36.0,
            metal: 100.0,
            metal_incoming: 0.0,
            free_space: 500.0,
            queued_metal_needed: 0.0,
            is_paused: false,
            ammo_amounts: HashMap::new(),
        };
        let mut rc = mk_bldg(51, BuildingKind::RechargeStation, 0.0, 0.0, false);
        rc.pos = Vec2::new(280.0, 0.0); // farther than Hub, but powered!
        rc.power_eff = 1.0;

        let speed = cfg.drones.transport.speed;
        let drain = cfg.drones.transport.move_power_drain;

        // 1. Powered Recharge Station available -> preferred even though Hub is much closer
        let pick = pick_preferred_charger(
            Faction::Blue,
            Vec2::ZERO,
            40.0,
            speed,
            drain,
            &[rc.clone()],
            &[hub.clone()],
            &cfg,
        );
        assert_eq!(pick.map(|x| x.0), Some(rc.entity));

        // 2. Unpowered Recharge Station -> falls back to Hub
        let mut unpowered_rc = rc.clone();
        unpowered_rc.power_eff = 0.0;
        let fallback = pick_preferred_charger(
            Faction::Blue,
            Vec2::ZERO,
            40.0,
            speed,
            drain,
            &[unpowered_rc],
            &[hub.clone()],
            &cfg,
        );
        assert_eq!(fallback.map(|x| x.0), Some(hub.entity));
    }

    #[test]
    fn assigned_miner_only_mines_its_assigned_ore_deposit() {
        let fog = FogOfWar {
            cols: 4,
            rows: 4,
            cell_size: 200.0,
            map_width: 800.0,
            map_height: 800.0,
            blue: vec![crate::fog::FogCellState::Visible; 16],
            red: vec![crate::fog::FogCellState::Visible; 16],
            debug_reveal_all: true,
            timer: 0.0,
            overlay_image: Handle::default(),
            blue_seen_buildings: HashSet::new(),
        };

        let empty_inv = Inventory::new(30.0);
        let mut smelter = mk_bldg(60, BuildingKind::Smelter, 0.0, 60.0, false);
        smelter.ore_free_space = 60.0;

        let near_ore = OreSnap {
            entity: Entity::from_bits(61),
            pos: Vec2::new(50.0, 0.0),
            remaining: 2000.0,
        };
        let far_ore = OreSnap {
            entity: Entity::from_bits(62),
            pos: Vec2::new(400.0, 0.0),
            remaining: 2000.0,
        };

        // Unassigned miner picks the closer ore deposit
        let auto_job = pick_miner_job(
            Faction::Blue,
            Vec2::ZERO,
            &empty_inv,
            &[smelter.clone()],
            &[near_ore.clone(), far_ore.clone()],
            &fog,
            None,
        );
        assert!(matches!(auto_job, Some(WorkerBehavior::Mining(e)) if e == near_ore.entity));

        // Miner assigned to `far_ore` strictly mines `far_ore`, ignoring `near_ore`
        let assigned_job = pick_miner_job(
            Faction::Blue,
            Vec2::ZERO,
            &empty_inv,
            &[smelter],
            &[near_ore, far_ore.clone()],
            &fog,
            Some(far_ore.entity),
        );
        assert!(matches!(assigned_job, Some(WorkerBehavior::Mining(e)) if e == far_ore.entity));
    }

    #[test]
    fn recharge_drone_recharges_at_recharge_station_or_hub_never_power_plant() {
        let cfg = GameConfig::load_from_disk();
        let mut pp = mk_bldg(70, BuildingKind::PowerPlant, 0.0, 0.0, false);
        pp.pos = Vec2::new(20.0, 0.0); // right next to Recharge Drone
        let mut rc = mk_bldg(71, BuildingKind::RechargeStation, 0.0, 0.0, false);
        rc.pos = Vec2::new(220.0, 0.0);
        rc.power_eff = 1.0;
        let hub = HubSnap {
            entity: Entity::from_bits(72),
            faction: Faction::Blue,
            pos: Vec2::new(120.0, 0.0),
            radius: 36.0,
            metal: 100.0,
            metal_incoming: 0.0,
            free_space: 500.0,
            queued_metal_needed: 0.0,
            is_paused: false,
            ammo_amounts: HashMap::new(),
        };

        let mut low_power = Power::new(cfg.drones.recharge.max_power);
        low_power.current = low_power.max * 0.45;
        let speed = cfg.drones.recharge.speed;
        let drain = cfg.drones.recharge.move_power_drain;
        let mut claimed = HashSet::new();

        let rc_e = rc.entity;
        let hub_e = hub.entity;

        // With PowerPlant + Hub + powered RechargeStation -> picks RechargeStation
        let job_rc = pick_recharge_job(
            Faction::Blue,
            Vec2::ZERO,
            &low_power,
            speed,
            drain,
            &cfg,
            &[pp.clone(), rc],
            &[hub.clone()],
            &[],
            &mut claimed,
        );
        assert!(matches!(job_rc, Some(WorkerBehavior::SeekingRecharge(e)) if e == rc_e));

        // With only PowerPlant + Hub (no RechargeStation) -> falls back to Hub, NEVER PowerPlant
        let job_hub = pick_recharge_job(
            Faction::Blue,
            Vec2::ZERO,
            &low_power,
            speed,
            drain,
            &cfg,
            &[pp.clone()],
            &[hub],
            &[],
            &mut claimed,
        );
        assert!(matches!(job_hub, Some(WorkerBehavior::SeekingRecharge(e)) if e == hub_e));

        // With ONLY PowerPlant (no RechargeStation, no Hub) -> returns None (never docks at PowerPlant)
        let job_none = pick_recharge_job(
            Faction::Blue,
            Vec2::ZERO,
            &low_power,
            speed,
            drain,
            &cfg,
            &[pp],
            &[],
            &[],
            &mut claimed,
        );
        assert!(job_none.is_none());
    }

    #[test]
    fn only_constructors_repair_and_demolish_buildings() {
        let mut loaded_inv = Inventory::new(35.0);
        loaded_inv.add_unfiltered(ResourceKind::Metal, 20.0);

        let mut damaged_bldg = mk_bldg(80, BuildingKind::Smelter, 0.0, 60.0, false);
        damaged_bldg.health = 150.0;
        damaged_bldg.max_health = 320.0;

        let mut demo_bldg = mk_bldg(81, BuildingKind::Warehouse, 0.0, 300.0, false);
        demo_bldg.has_demo = true;

        let mut claimed = HashSet::new();

        // Repair Drone MUST ignore damaged buildings (unit-only repair)
        let repair_drone_job = pick_repair_job(
            Faction::Blue,
            Vec2::ZERO,
            &loaded_inv,
            &[damaged_bldg.clone()],
            &[],
            &[],
            &mut claimed,
        );
        assert!(
            repair_drone_job.is_none(),
            "Repair Drones must not repair buildings, got {:?}",
            repair_drone_job
        );

        // Constructor Drone repairs damaged buildings
        let ctor_repair = pick_constructor_job(
            Faction::Blue,
            Vec2::ZERO,
            &loaded_inv,
            &[damaged_bldg.clone()],
            &[],
            &[],
            &mut claimed,
        );
        assert!(
            matches!(ctor_repair, Some(WorkerBehavior::RepairingTarget(e)) if e == damaged_bldg.entity),
            "Constructor Drone should repair damaged building, got {:?}",
            ctor_repair
        );

        // Constructor Drone handles demolition orders
        let ctor_demo = pick_constructor_job(
            Faction::Blue,
            Vec2::ZERO,
            &loaded_inv,
            &[demo_bldg.clone()],
            &[],
            &[],
            &mut claimed,
        );
        assert!(
            matches!(ctor_demo, Some(WorkerBehavior::Demolishing(e)) if e == demo_bldg.entity),
            "Constructor Drone should demolish marked building, got {:?}",
            ctor_demo
        );
    }

    #[test]
    fn hauler_ignores_disabled_unit_already_inside_repair_station_radius() {
        let mut repair_st = mk_bldg(90, BuildingKind::RepairStation, 50.0, 70.0, false);
        repair_st.pos = Vec2::new(100.0, 0.0);
        repair_st.service_radius = 85.0;

        let unit_at_station = UnitSnap {
            entity: Entity::from_raw_u32(91).unwrap(),
            faction: Faction::Blue,
            kind: DroneKind::LightCombat,
            pos: Vec2::new(148.0, 0.0), // 48u from Repair Station (< 85u service_radius!)
            health_frac: 0.10,
            health_tier: DamageTier::Heavy,
            power_frac: 0.5,
            is_carried: false,
            ammo_kind: Some(ResourceKind::LightAmmo),
            ammo_frac: 0.5,
        };
        let unit_in_field = UnitSnap {
            entity: Entity::from_raw_u32(92).unwrap(),
            faction: Faction::Blue,
            kind: DroneKind::LightCombat,
            pos: Vec2::new(500.0, 0.0), // far from Repair Station
            health_frac: 0.10,
            health_tier: DamageTier::Heavy,
            power_frac: 0.5,
            is_carried: false,
            ammo_kind: Some(ResourceKind::LightAmmo),
            ammo_frac: 0.5,
        };

        let mut claimed = HashSet::new();
        // Unit already at Repair Station must NOT be re-picked up (no juggling!)
        let job_none = pick_hauler_job(
            Faction::Blue,
            Vec2::new(150.0, 0.0),
            &[repair_st.clone()],
            &[unit_at_station.clone()],
            &mut claimed,
        );
        assert!(
            job_none.is_none(),
            "Hauler should ignore disabled unit already inside Repair Station radius, got {:?}",
            job_none
        );

        // Unit out in the field IS picked up
        let job_field = pick_hauler_job(
            Faction::Blue,
            Vec2::new(150.0, 0.0),
            &[repair_st],
            &[unit_at_station, unit_in_field.clone()],
            &mut claimed,
        );
        assert!(
            matches!(job_field, Some(WorkerBehavior::FetchingDisabledUnit(e)) if e == unit_in_field.entity),
            "Hauler should still pick up disabled units outside Repair Station radius, got {:?}",
            job_field
        );
    }

    #[test]
    fn transport_delivers_armor_plates_to_heavy_factory_without_stealing_back() {
        let empty_inv = Inventory::new(45.0);
        let mut plate_maker = mk_bldg(101, BuildingKind::Factory, 45.0, 95.0, false);
        plate_maker.factory_recipe = Some(FactoryRecipe::ArmorPlate);
        plate_maker.needs_armor_plates = 0.0;
        plate_maker.armor_plate = 10.0;

        let mut heavy_maker = mk_bldg(102, BuildingKind::Factory, 100.0, 40.0, false);
        heavy_maker.factory_recipe = Some(FactoryRecipe::Drone(DroneKind::HeavyCombat));
        heavy_maker.needs_armor_plates = 6.0;
        heavy_maker.armor_plate = 0.0;

        let wh = mk_bldg(103, BuildingKind::Warehouse, 100.0, 200.0, false);

        // Transport should haul Armor Plates from plate_maker -> heavy_maker
        let job = pick_transport_job(
            Faction::Blue,
            Vec2::ZERO,
            &empty_inv,
            &[plate_maker.clone(), heavy_maker.clone(), wh.clone()],
            &[],
        );
        assert!(
            matches!(
                job,
                Some(WorkerBehavior::TransportPickup {
                    source,
                    dest,
                    resource: ResourceKind::ArmorPlate,
                    ..
                }) if source == plate_maker.entity && dest == heavy_maker.entity
            ),
            "Expected Transport to deliver ArmorPlate from plate_maker -> heavy_maker, got {:?}",
            job
        );

        // Once heavy_maker has its Armor Plates, Transport must NOT unload/steal them back out to Warehouse
        heavy_maker.armor_plate = 12.0;
        plate_maker.armor_plate = 0.0;
        let job_after = pick_transport_job(
            Faction::Blue,
            Vec2::ZERO,
            &empty_inv,
            &[plate_maker, heavy_maker.clone(), wh],
            &[],
        );
        assert!(
            !matches!(
                job_after,
                Some(WorkerBehavior::TransportPickup {
                    source,
                    resource: ResourceKind::ArmorPlate,
                    ..
                }) if source == heavy_maker.entity
            ),
            "Transport must NOT steal ArmorPlate inputs from a HeavyCombat Factory, got {:?}",
            job_after
        );
    }
}
