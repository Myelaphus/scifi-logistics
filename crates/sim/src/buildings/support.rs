use bevy::prelude::*;

use crate::buildings::building_prod_mult;
use crate::config::GameConfig;
use crate::core::SimRng;
use crate::map::{
    roll_building_wreckage, spawn_completed_building_with_rotation, spawn_completed_pumpjack,
    spawn_completed_water_pump, spawn_wreckage_pile,
};
use crate::perf::{PerfCollector, PerfScope};
use crate::types::*;

type DepotQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static mut Inventory,
    ),
    Without<CombatUnit>,
>;

type HubAmmoQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static HubState,
        &'static Transform,
        &'static mut Inventory,
    ),
    (Without<Building>, Without<CombatUnit>),
>;

type CombatAmmoQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static Health,
        Option<&'static mut Power>,
        &'static mut CombatUnit,
        &'static MovementFlag,
    ),
    Without<EmbarkedIn>,
>;

type RepairStationQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static Health,
        &'static PowerStatus,
        &'static mut Inventory,
    ),
    (Without<Drone>, Without<DemolitionOrder>),
>;

type RepairDroneQuery<'w, 's> = Query<
    'w,
    's,
    (&'static Faction, &'static Transform, &'static mut Health),
    (With<Drone>, Without<CarriedBy>, Without<EmbarkedIn>),
>;

pub fn update_ammo_depots_and_hub_ammo(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    mut depots_q: DepotQuery,
    mut hubs_q: HubAmmoQuery,
    mut combat_q: CombatAmmoQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimBuildings));
    let dt = time.delta_secs();
    let depot_stats = &cfg.buildings.ammo_depot;

    // Ammo Depots & Supply Caches supply ammo (and Battery Packs for Light Combat power) in radius
    for (dfaction, bldg, dtf, mut dinv) in depots_q.iter_mut() {
        if !matches!(
            bldg.kind,
            BuildingKind::AmmoDepot | BuildingKind::SupplyCache
        ) {
            continue;
        }
        let bstats = bldg.kind.stats(&cfg);
        let dpos = dtf.translation.truncate();
        for (cfaction, drone, ctf, health, power_opt, mut combat, moved) in combat_q.iter_mut() {
            if cfaction != dfaction
                || health.is_disabled(&cfg.health)
                || health.is_destroyed()
                || moved.is_moving()
            {
                continue;
            }
            if ctf.translation.truncate().distance(dpos) > bstats.service_radius {
                continue;
            }
            // Light Combat Drones consume 1 Battery Pack to restore full power
            if drone.kind.uses_battery_packs()
                && let Some(mut power) = power_opt
                && power.fraction() <= 0.55
                && dinv.amount(ResourceKind::BatteryPack) >= 1.0
            {
                dinv.take(ResourceKind::BatteryPack, 1.0);
                power.current = power.max;
            }
            let need = (combat.max_ammo - combat.ammo).max(0.0);
            if need <= 0.1 {
                continue;
            }
            let want = (bstats.transfer_rate * dt).min(need);
            let taken = dinv.take(combat.ammo_kind, want);
            combat.ammo += taken;
            if combat.ammo >= combat.max_ammo * 0.95 {
                combat.ready_to_deploy = true;
            }
        }
    }

    // Deployed Hubs also supply their stored ammo in hub_service_radius
    for (hfaction, hub, htf, mut hinv) in hubs_q.iter_mut() {
        if hub.mode != HubMode::Building {
            continue;
        }
        let hpos = htf.translation.truncate();
        for (cfaction, _, ctf, health, _, mut combat, moved) in combat_q.iter_mut() {
            if cfaction != hfaction
                || health.is_disabled(&cfg.health)
                || health.is_destroyed()
                || moved.is_moving()
            {
                continue;
            }
            let need = (combat.max_ammo - combat.ammo).max(0.0);
            if need <= 0.1 {
                continue;
            }
            if ctf.translation.truncate().distance(hpos) <= cfg.power.hub_service_radius {
                let want = (depot_stats.transfer_rate * dt).min(need);
                let taken = hinv.take(combat.ammo_kind, want);
                combat.ammo += taken;
                if combat.ammo >= combat.max_ammo * 0.85 {
                    combat.ready_to_deploy = true;
                }
            }
        }
    }
}

pub fn update_repair_stations(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    mut stations_q: RepairStationQuery,
    mut drones_q: RepairDroneQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimBuildings));
    let dt = time.delta_secs();
    let rstats = &cfg.buildings.repair_station;

    for (sfaction, bldg, stf, shealth, power, mut sinv) in stations_q.iter_mut() {
        if bldg.kind != BuildingKind::RepairStation {
            continue;
        }
        let mult = building_prod_mult(shealth, power, &cfg);
        if mult <= 0.0 || sinv.amount(ResourceKind::Metal) <= 0.01 {
            continue;
        }
        let spos = stf.translation.truncate();
        let mut repaired = 0usize;

        for (dfaction, dtf, mut dhealth) in drones_q.iter_mut() {
            if repaired >= rstats.max_simultaneous_drones.max(1) {
                break;
            }
            if dfaction != sfaction || dhealth.is_destroyed() {
                continue;
            }
            // Repairs disabled units (or any unit docked there below max HP)
            if dhealth.current >= dhealth.max - 0.1 {
                continue;
            }
            if dtf.translation.truncate().distance(spos) <= rstats.service_radius {
                let max_hp = (rstats.repair_rate * mult * dt).min(dhealth.max - dhealth.current);
                let metal_needed = max_hp * rstats.metal_per_hp;
                let metal_used = sinv.take(ResourceKind::Metal, metal_needed);
                if metal_used > 0.0 {
                    let hp_restored = metal_used / rstats.metal_per_hp.max(0.001);
                    dhealth.current = (dhealth.current + hp_restored).min(dhealth.max);
                    repaired += 1;
                }
            }
        }
    }
}

type FinishedSiteQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Transform,
        &'static Health,
        &'static ConstructionSite,
        Option<&'static TransportLineTile>,
        Option<&'static WaterPumpState>,
        Option<&'static PipeTile>,
        Option<&'static PowerPoleNode>,
        Option<&'static PumpjackState>,
    ),
>;

pub fn complete_finished_constructions(
    mut commands: Commands,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    sites_q: FinishedSiteQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimBuildings));
    for (
        entity,
        faction,
        tf,
        health,
        site,
        line_tile,
        pump_state,
        pipe_tile,
        pole_node,
        pumpjack_state,
    ) in sites_q.iter()
    {
        if health.is_destroyed() {
            continue;
        }
        if site.cancelled {
            if site.total_delivered() <= 0.05 {
                commands.entity(entity).try_despawn();
            }
            continue;
        }
        if site.work_done >= site.work_required && site.materials_complete() {
            let pos = tf.translation.truncate();
            let kind = site.kind;
            let rot = site.rotation;
            let tile_copy = line_tile.copied();
            let pump_copy = pump_state.copied();
            let pipe_copy = pipe_tile.copied();
            let pole_copy = pole_node.cloned();
            let pj_copy = pumpjack_state.copied();
            commands.entity(entity).try_despawn();
            let completed = if kind == BuildingKind::WaterPump
                && let Some(pump) = pump_copy
            {
                spawn_completed_water_pump(&mut commands, &cfg, *faction, pump)
            } else if kind == BuildingKind::Pumpjack
                && let Some(pj) = pj_copy
            {
                spawn_completed_pumpjack(&mut commands, &cfg, *faction, pj)
            } else {
                spawn_completed_building_with_rotation(
                    &mut commands,
                    &cfg,
                    *faction,
                    kind,
                    pos,
                    rot,
                )
            };
            if let Some(tile) = tile_copy {
                commands.entity(completed).try_insert(tile);
            }
            if let Some(pipe) = pipe_copy {
                commands.entity(completed).try_insert(pipe);
            }
            if let Some(pole) = pole_copy {
                commands.entity(completed).try_insert(pole);
            }
        }
    }
}

type DestroyedBuildingQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Building,
        &'static Transform,
        &'static Health,
        Option<&'static Inventory>,
    ),
>;

pub fn cleanup_destroyed_buildings(
    mut commands: Commands,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    mut sim_rng: ResMut<SimRng>,
    bldgs_q: DestroyedBuildingQuery,
    sites_q: Query<(Entity, &Health), With<ConstructionSite>>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimCleanup));
    for (entity, bldg, tf, health, inv_opt) in bldgs_q.iter() {
        if health.is_destroyed() {
            let pos = tf.translation.truncate();
            let contents = roll_building_wreckage(bldg.kind, inv_opt, &cfg, &mut sim_rng.rng);
            spawn_wreckage_pile(&mut commands, &cfg, pos, contents);
            commands.entity(entity).try_despawn();
        }
    }
    for (entity, health) in sites_q.iter() {
        if health.is_destroyed() {
            commands.entity(entity).try_despawn();
        }
    }
}
