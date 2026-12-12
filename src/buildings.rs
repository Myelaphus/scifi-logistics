use bevy::prelude::*;
use rand::RngExt;

use crate::config::GameConfig;
use crate::map::{clamp_to_map, spawn_completed_building_with_rotation, spawn_drone};
use crate::nav::{steer_with_nav, NavGrid, NavPath};
use crate::types::*;

pub struct BuildingsPlugin;

impl Plugin for BuildingsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (
                update_hub_vehicle_and_production,
                update_smelters,
                update_recycling_plants,
                update_factories,
                update_ammo_depots_and_hub_ammo,
                update_repair_stations,
                complete_finished_constructions,
                cleanup_destroyed_buildings,
            )
                .chain(),
        );
    }
}

fn update_hub_vehicle_and_production(
    mut commands: Commands,
    time: Res<Time>,
    sim: Res<SimSpeed>,
    outcome: Res<MatchOutcome>,
    cfg: Res<GameConfig>,
    assets: Res<VisualAssets>,
    nav: Res<NavGrid>,
    mut hub_q: Query<(
        &Faction,
        &mut Transform,
        &Health,
        &Power,
        &mut Inventory,
        &mut HubState,
        &ProductionPaused,
        &mut MovementFlag,
        &mut NavPath,
    )>,
) {
    if sim.paused || *outcome != MatchOutcome::Playing {
        return;
    }
    let dt = time.delta_secs() * sim.multiplier;
    let hub_stats = &cfg.drones.hub;
    let mut rng = rand::rng();

    for (faction, mut tf, health, power, mut inv, mut hub, paused, mut moved, mut nav_path) in
        hub_q.iter_mut()
    {
        if health.is_disabled(&cfg.health) || health.is_destroyed() {
            continue;
        }

        match hub.mode {
            HubMode::Vehicle => {
                if power.is_offline() {
                    continue;
                }
                if let Some(raw_target) = hub.move_target {
                    let pos = tf.translation.truncate();
                    let target = nav.nearest_clear_point(raw_target, hub_stats.body_radius, Some(pos));
                    let dist = pos.distance(target);
                    if dist <= 10.0 {
                        hub.move_target = None;
                        nav_path.waypoints.clear();
                    } else {
                        let speed = hub_stats.speed * health.mobility_multiplier(&cfg.health);
                        let (next, _) = steer_with_nav(
                            &nav,
                            &mut nav_path,
                            pos,
                            target,
                            speed,
                            dt,
                            &cfg,
                            hub_stats.body_radius,
                        );
                        tf.translation.x = next.x;
                        tf.translation.y = next.y;
                        moved.moved = true;
                    }
                }
            }
            HubMode::Building => {
                if paused.0 {
                    continue;
                }
                let Some(&kind) = hub.build_queue.front() else {
                    hub.production_progress = 0.0;
                    continue;
                };
                if !DroneKind::HUB_BUILDABLE.contains(&kind) {
                    hub.build_queue.pop_front();
                    hub.production_progress = 0.0;
                    continue;
                }
                let dstats = kind.stats(&cfg);
                let build_time = dstats.build_time * hub_stats.hub_build_time_mult;
                if inv.amount(ResourceKind::Metal) < dstats.metal_cost
                    && hub.production_progress <= 0.0
                {
                    continue;
                }
                hub.production_progress += dt;
                if hub.production_progress >= build_time {
                    if inv.amount(ResourceKind::Metal) >= dstats.metal_cost {
                        inv.take(ResourceKind::Metal, dstats.metal_cost);
                        hub.build_queue.pop_front();
                        hub.production_progress = 0.0;
                        let angle = rng.random_range(0.0..std::f32::consts::TAU);
                        let offset = Vec2::from_angle(angle)
                            * (hub_stats.body_radius + dstats.body_radius + 10.0);
                        let spawn_pos =
                            clamp_to_map(tf.translation.truncate() + offset, &cfg, 20.0);
                        spawn_drone(&mut commands, &cfg, &assets, *faction, kind, spawn_pos);
                    } else {
                        hub.production_progress = build_time;
                    }
                }
            }
        }
    }
}

fn building_prod_mult(health: &Health, power: &PowerStatus, cfg: &GameConfig) -> f32 {
    let dmg = if health.tier(&cfg.health) == DamageTier::Heavy {
        cfg.health.building_heavy_damage_prod_mult
    } else {
        1.0
    };
    power.efficiency * dmg
}

fn update_smelters(
    time: Res<Time>,
    sim: Res<SimSpeed>,
    outcome: Res<MatchOutcome>,
    cfg: Res<GameConfig>,
    mut q: Query<(
        &Building,
        &Health,
        &PowerStatus,
        &ProductionPaused,
        &mut Inventory,
        &mut SmelterState,
    )>,
) {
    if sim.paused || *outcome != MatchOutcome::Playing {
        return;
    }
    let dt = time.delta_secs() * sim.multiplier;
    let stats = &cfg.buildings.smelter;

    for (bldg, health, power, paused, mut inv, mut state) in q.iter_mut() {
        if bldg.kind != BuildingKind::Smelter || paused.0 {
            continue;
        }
        let mult = building_prod_mult(health, power, &cfg);
        if mult <= 0.0 {
            continue;
        }
        let scrap_avail = inv.amount(ResourceKind::ScrapMetal);
        let ore_avail = inv.amount(ResourceKind::Ore);
        let has_input = scrap_avail + ore_avail >= stats.ore_per_batch;
        let has_output_space = inv.free_space_for(ResourceKind::Metal) >= stats.metal_per_batch;
        if !has_input || !has_output_space {
            continue;
        }
        state.progress += dt * mult;
        if state.progress >= stats.production_time {
            state.progress -= stats.production_time;
            let from_scrap = inv.take(ResourceKind::ScrapMetal, stats.ore_per_batch);
            let rem = (stats.ore_per_batch - from_scrap).max(0.0);
            if rem > 0.001 {
                inv.take(ResourceKind::Ore, rem);
            }
            inv.add_unfiltered(ResourceKind::Metal, stats.metal_per_batch);
        }
    }
}

fn update_recycling_plants(
    time: Res<Time>,
    sim: Res<SimSpeed>,
    outcome: Res<MatchOutcome>,
    cfg: Res<GameConfig>,
    mut q: Query<(
        &Building,
        &Health,
        &PowerStatus,
        &ProductionPaused,
        &mut Inventory,
        &mut RecyclingPlantState,
    )>,
) {
    if sim.paused || *outcome != MatchOutcome::Playing {
        return;
    }
    let dt = time.delta_secs() * sim.multiplier;
    let stats = &cfg.buildings.recycling_plant;
    let batch = stats.scrap_per_batch.max(1.0);
    let prod_time = stats.production_time.max(0.05);
    let max_out_per_scrap =
        (if stats.scrap_metal_chance > 0.0 { 1.0 } else { 0.0 })
            + (if stats.battery_pack_chance > 0.0 { 1.0 } else { 0.0 });
    let max_out_needed = batch * max_out_per_scrap;
    let mut rng = rand::rng();

    for (bldg, health, power, paused, mut inv, mut state) in q.iter_mut() {
        if bldg.kind != BuildingKind::RecyclingPlant || paused.0 {
            continue;
        }
        let mult = building_prod_mult(health, power, &cfg);
        if mult <= 0.0 {
            continue;
        }
        if inv.amount(ResourceKind::Scrap) < batch
            || inv.free_space_for(ResourceKind::ScrapMetal) < max_out_needed
        {
            continue;
        }
        state.progress += dt * mult;
        while state.progress >= prod_time {
            if inv.amount(ResourceKind::Scrap) < batch
                || inv.free_space_for(ResourceKind::ScrapMetal) < max_out_needed
            {
                state.progress = state.progress.min(prod_time);
                break;
            }
            state.progress -= prod_time;
            inv.take(ResourceKind::Scrap, batch);
            let units = batch.round().max(1.0) as u32;
            for _ in 0..units {
                if stats.scrap_metal_chance >= 1.0
                    || (stats.scrap_metal_chance > 0.0
                        && rng.random::<f32>() < stats.scrap_metal_chance)
                {
                    inv.add_unfiltered(ResourceKind::ScrapMetal, 1.0);
                }
                if stats.battery_pack_chance >= 1.0
                    || (stats.battery_pack_chance > 0.0
                        && rng.random::<f32>() < stats.battery_pack_chance)
                {
                    inv.add_unfiltered(ResourceKind::BatteryPack, 1.0);
                }
            }
        }
    }
}

fn update_factories(
    mut commands: Commands,
    time: Res<Time>,
    sim: Res<SimSpeed>,
    outcome: Res<MatchOutcome>,
    cfg: Res<GameConfig>,
    assets: Res<VisualAssets>,
    mut q: Query<(
        &Faction,
        &Building,
        &Transform,
        &Health,
        &PowerStatus,
        &ProductionPaused,
        &mut Inventory,
        &mut FactoryState,
    )>,
) {
    if sim.paused || *outcome != MatchOutcome::Playing {
        return;
    }
    let dt = time.delta_secs() * sim.multiplier;
    let fstats = &cfg.buildings.factory;
    let mut rng = rand::rng();

    for (faction, bldg, tf, health, power, paused, mut inv, mut state) in q.iter_mut() {
        if bldg.kind != BuildingKind::Factory || paused.0 {
            continue;
        }
        let mult = building_prod_mult(health, power, &cfg);
        if mult <= 0.0 {
            continue;
        }

        // Retooling downtime: small penalty within the same section, larger penalty across sections.
        if state.selected != state.active {
            if state.switching_to != state.selected {
                state.switching_to = state.selected;
                state.switch_timer =
                    FactoryState::switch_downtime_for(state.active, state.selected, fstats);
                state.progress = 0.0;
            }
            if state.switch_timer <= 0.0 {
                state.active = state.selected;
                state.switching_to = None;
                state.switch_timer = 0.0;
                state.progress = 0.0;
            } else {
                state.switch_timer -= dt * mult;
                if state.switch_timer <= 0.0 {
                    state.active = state.selected;
                    state.switching_to = None;
                    state.switch_timer = 0.0;
                    state.progress = 0.0;
                }
                continue;
            }
        } else {
            state.switching_to = None;
            state.switch_timer = 0.0;
        }

        match state.active {
            None => {}
            Some(FactoryRecipe::Drone(kind)) => {
                if !DroneKind::FACTORY_BUILDABLE.contains(&kind) {
                    continue;
                }
                let dstats = kind.stats(&cfg);
                if inv.amount(ResourceKind::Metal) < dstats.metal_cost
                    || inv.amount(ResourceKind::ArmorPlate) < dstats.armor_plate_cost
                    || inv.amount(ResourceKind::BatteryPack) < dstats.battery_pack_cost
                {
                    continue;
                }

                state.progress += dt * mult;
                if state.progress >= dstats.build_time {
                    inv.take(ResourceKind::Metal, dstats.metal_cost);
                    if dstats.armor_plate_cost > 0.0 {
                        inv.take(ResourceKind::ArmorPlate, dstats.armor_plate_cost);
                    }
                    if dstats.battery_pack_cost > 0.0 {
                        inv.take(ResourceKind::BatteryPack, dstats.battery_pack_cost);
                    }
                    state.progress = 0.0;
                    let angle = rng.random_range(0.0..std::f32::consts::TAU);
                    let offset =
                        Vec2::from_angle(angle) * (fstats.radius + dstats.body_radius + 8.0);
                    let spawn_pos = clamp_to_map(tf.translation.truncate() + offset, &cfg, 20.0);
                    spawn_drone(&mut commands, &cfg, &assets, *faction, kind, spawn_pos);
                }
            }
            Some(FactoryRecipe::Ammo(ammo_kind)) => {
                if !ammo_kind.is_ammo() {
                    continue;
                }
                let has_metal = inv.amount(ResourceKind::Metal) >= fstats.metal_per_batch;
                let has_output_space = inv.free_space_for(ammo_kind) >= fstats.ammo_per_batch;
                if !has_metal || !has_output_space {
                    continue;
                }
                state.progress += dt * mult;
                if state.progress >= fstats.production_time {
                    state.progress -= fstats.production_time;
                    inv.take(ResourceKind::Metal, fstats.metal_per_batch);
                    inv.add_unfiltered(ammo_kind, fstats.ammo_per_batch);
                }
            }
            Some(FactoryRecipe::ArmorPlate) => {
                let has_metal =
                    inv.amount(ResourceKind::Metal) >= fstats.armor_plate_metal_per_batch;
                let has_output_space = inv.free_space_for(ResourceKind::ArmorPlate)
                    >= fstats.armor_plate_per_batch;
                if !has_metal || !has_output_space {
                    continue;
                }
                state.progress += dt * mult;
                if state.progress >= fstats.armor_plate_time {
                    state.progress -= fstats.armor_plate_time;
                    inv.take(ResourceKind::Metal, fstats.armor_plate_metal_per_batch);
                    inv.add_unfiltered(ResourceKind::ArmorPlate, fstats.armor_plate_per_batch);
                }
            }
        }
    }
}

fn update_ammo_depots_and_hub_ammo(
    time: Res<Time>,
    sim: Res<SimSpeed>,
    outcome: Res<MatchOutcome>,
    cfg: Res<GameConfig>,
    mut depots_q: Query<(&Faction, &Building, &Transform, &mut Inventory), Without<CombatUnit>>,
    mut hubs_q: Query<(&Faction, &HubState, &Transform, &mut Inventory), (Without<Building>, Without<CombatUnit>)>,
    mut combat_q: Query<(&Faction, &Drone, &Transform, &Health, &mut Power, &mut CombatUnit)>,
) {
    if sim.paused || *outcome != MatchOutcome::Playing {
        return;
    }
    let dt = time.delta_secs() * sim.multiplier;
    let depot_stats = &cfg.buildings.ammo_depot;

    // Ammo Depots & Supply Caches supply ammo (and Battery Packs for Light Combat power) in radius
    for (dfaction, bldg, dtf, mut dinv) in depots_q.iter_mut() {
        if !matches!(bldg.kind, BuildingKind::AmmoDepot | BuildingKind::SupplyCache) {
            continue;
        }
        let bstats = bldg.kind.stats(&cfg);
        let dpos = dtf.translation.truncate();
        for (cfaction, drone, ctf, health, mut power, mut combat) in combat_q.iter_mut() {
            if cfaction != dfaction || health.is_disabled(&cfg.health) || health.is_destroyed() {
                continue;
            }
            if ctf.translation.truncate().distance(dpos) > bstats.service_radius {
                continue;
            }
            // Light Combat Drones consume 1 Battery Pack to restore full power
            if drone.kind.uses_battery_packs()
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
        for (cfaction, _, ctf, health, _, mut combat) in combat_q.iter_mut() {
            if cfaction != hfaction || health.is_disabled(&cfg.health) || health.is_destroyed() {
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

fn update_repair_stations(
    time: Res<Time>,
    sim: Res<SimSpeed>,
    outcome: Res<MatchOutcome>,
    cfg: Res<GameConfig>,
    mut stations_q: Query<(&Faction, &Building, &Transform, &Health, &PowerStatus, &mut Inventory), Without<Drone>>,
    mut drones_q: Query<(&Faction, &Transform, &mut Health), (With<Drone>, Without<CarriedBy>)>,
) {
    if sim.paused || *outcome != MatchOutcome::Playing {
        return;
    }
    let dt = time.delta_secs() * sim.multiplier;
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

fn complete_finished_constructions(
    mut commands: Commands,
    cfg: Res<GameConfig>,
    assets: Res<VisualAssets>,
    sites_q: Query<(Entity, &Faction, &Transform, &Health, &ConstructionSite)>,
) {
    for (entity, faction, tf, health, site) in sites_q.iter() {
        if health.is_destroyed() {
            continue;
        }
        if site.work_done >= site.work_required && site.metal_delivered >= site.metal_required - 0.01 {
            let pos = tf.translation.truncate();
            let kind = site.kind;
            let rot = site.rotation;
            commands.entity(entity).try_despawn();
            spawn_completed_building_with_rotation(&mut commands, &cfg, &assets, *faction, kind, pos, rot);
        }
    }
}

fn cleanup_destroyed_buildings(
    mut commands: Commands,
    bldgs_q: Query<(Entity, &Health), With<Building>>,
    sites_q: Query<(Entity, &Health), With<ConstructionSite>>,
    mut control: ResMut<PlayerControl>,
) {
    for (entity, health) in bldgs_q.iter() {
        if health.is_destroyed() {
            if control.selected == Some(entity) {
                control.selected = None;
            }
            commands.entity(entity).try_despawn();
        }
    }
    for (entity, health) in sites_q.iter() {
        if health.is_destroyed() {
            if control.selected == Some(entity) {
                control.selected = None;
            }
            commands.entity(entity).try_despawn();
        }
    }
}
