use bevy::prelude::*;
use rand::RngExt;

use crate::buildings::building_prod_mult;
use crate::buildings::recipes::{ProductionRecipe, RecipeInput, RecipeOutput};
use crate::config::GameConfig;
use crate::core::SimRng;
use crate::map::{clamp_to_map, spawn_drone};
use crate::nav::NavGrid;
use crate::types::*;

const SMELTER_INPUTS: [ResourceKind; 2] = [ResourceKind::ScrapMetal, ResourceKind::Ore];

type SmelterQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Building,
        &'static Health,
        &'static PowerStatus,
        &'static ProductionPaused,
        &'static mut Inventory,
        &'static mut SmelterState,
    ),
    Without<DemolitionOrder>,
>;

type RecyclingQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Building,
        &'static Health,
        &'static PowerStatus,
        &'static ProductionPaused,
        &'static mut Inventory,
        &'static mut RecyclingPlantState,
    ),
    Without<DemolitionOrder>,
>;

type FactoryQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static Health,
        &'static PowerStatus,
        &'static ProductionPaused,
        &'static mut Inventory,
        &'static mut FactoryState,
    ),
    Without<DemolitionOrder>,
>;

pub fn update_smelters(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    mut sim_rng: ResMut<SimRng>,
    mut q: SmelterQuery,
) {
    let dt = time.delta_secs();
    let stats = &cfg.buildings.smelter;
    let inputs = [RecipeInput::AnyOf(&SMELTER_INPUTS, stats.ore_per_batch)];
    let outputs = [RecipeOutput::fixed(
        ResourceKind::Metal,
        stats.metal_per_batch,
    )];
    let recipe = ProductionRecipe {
        inputs: &inputs,
        outputs: &outputs,
        duration: stats.production_time,
    };

    for (bldg, health, power, paused, mut inv, mut state) in q.iter_mut() {
        if bldg.kind != BuildingKind::Smelter || paused.0 {
            continue;
        }
        let mult = building_prod_mult(health, power, &cfg);
        recipe.tick(&mut state.progress, &mut inv, dt, mult, &mut sim_rng);
    }
}

pub fn update_recycling_plants(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    mut sim_rng: ResMut<SimRng>,
    mut q: RecyclingQuery,
) {
    let dt = time.delta_secs();
    let stats = &cfg.buildings.recycling_plant;
    let batch = stats.scrap_per_batch.max(1.0);
    let units = batch.round().max(1.0) as u32;
    let inputs = [RecipeInput::Exact(ResourceKind::Scrap, batch)];
    let outputs = [
        RecipeOutput::per_unit_chance(ResourceKind::ScrapMetal, units, stats.scrap_metal_chance),
        RecipeOutput::per_unit_chance(ResourceKind::BatteryPack, units, stats.battery_pack_chance),
        RecipeOutput::per_unit_chance(ResourceKind::LightAmmo, units, stats.light_ammo_chance),
    ];
    let recipe = ProductionRecipe {
        inputs: &inputs,
        outputs: &outputs,
        duration: stats.production_time,
    };

    for (bldg, health, power, paused, mut inv, mut state) in q.iter_mut() {
        if bldg.kind != BuildingKind::RecyclingPlant || paused.0 {
            continue;
        }
        let mult = building_prod_mult(health, power, &cfg);
        recipe.tick(&mut state.progress, &mut inv, dt, mult, &mut sim_rng);
    }
}

pub fn update_factories(
    mut commands: Commands,
    time: Res<Time>,
    cfg: Res<GameConfig>,
    nav: Res<NavGrid>,
    mut sim_rng: ResMut<SimRng>,
    mut q: FactoryQuery,
) {
    let dt = time.delta_secs();
    let fstats = &cfg.buildings.factory;

    for (faction, bldg, tf, health, power, paused, mut inv, mut state) in q.iter_mut() {
        if bldg.kind != BuildingKind::Factory {
            continue;
        }
        // Switching to Idle has zero downtime even while paused or unpowered.
        if state.selected.is_none() {
            state.active = None;
            state.switching_to = None;
            state.switch_timer = 0.0;
            state.progress = 0.0;
            continue;
        }
        if paused.0 {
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
                    let angle = sim_rng.rng.random_range(0.0..std::f32::consts::TAU);
                    let offset =
                        Vec2::from_angle(angle) * (fstats.radius + dstats.body_radius + 8.0);
                    let fpos = tf.translation.truncate();
                    let raw_spawn = clamp_to_map(fpos + offset, &cfg, 20.0);
                    let spawn_pos =
                        nav.nearest_clear_point(raw_spawn, dstats.body_radius, Some(fpos));
                    spawn_drone(&mut commands, &cfg, *faction, kind, spawn_pos);
                }
            }
            Some(FactoryRecipe::Ammo(ammo_kind)) => {
                if !ammo_kind.is_ammo() {
                    continue;
                }
                let inputs = [RecipeInput::Exact(
                    ResourceKind::Metal,
                    fstats.metal_per_batch,
                )];
                let outputs = [RecipeOutput::fixed(ammo_kind, fstats.ammo_per_batch)];
                let recipe = ProductionRecipe {
                    inputs: &inputs,
                    outputs: &outputs,
                    duration: fstats.production_time,
                };
                recipe.tick(&mut state.progress, &mut inv, dt, mult, &mut sim_rng);
            }
            Some(FactoryRecipe::ArmorPlate) => {
                let inputs = [RecipeInput::Exact(
                    ResourceKind::Metal,
                    fstats.armor_plate_metal_per_batch,
                )];
                let outputs = [RecipeOutput::fixed(
                    ResourceKind::ArmorPlate,
                    fstats.armor_plate_per_batch,
                )];
                let recipe = ProductionRecipe {
                    inputs: &inputs,
                    outputs: &outputs,
                    duration: fstats.armor_plate_time,
                };
                recipe.tick(&mut state.progress, &mut inv, dt, mult, &mut sim_rng);
            }
        }
    }
}
