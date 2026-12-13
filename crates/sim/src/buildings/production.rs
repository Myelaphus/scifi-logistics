use bevy::prelude::*;
use rand::RngExt;

use crate::buildings::building_prod_mult;
use crate::buildings::recipes::{ProductionRecipe, RecipeInput, RecipeOutput};
use crate::config::GameConfig;
use crate::core::SimRng;
use crate::map::{clamp_to_map, spawn_drone_with_initial_power};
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
        Entity,
        &'static Building,
        &'static Transform,
        &'static Health,
        &'static PowerStatus,
        &'static ProductionPaused,
        &'static mut Inventory,
        &'static mut RecyclingPlantState,
    ),
    Without<DemolitionOrder>,
>;

type RecyclingWorkerQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Drone,
        &'static Transform,
        &'static Health,
        &'static Power,
        &'static WorkerTask,
        Option<&'static CarriedBy>,
    ),
    Without<Building>,
>;

type OilRefineryQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Building,
        &'static Health,
        &'static PowerStatus,
        &'static ProductionPaused,
        &'static mut Inventory,
        &'static mut OilRefineryState,
    ),
    Without<DemolitionOrder>,
>;

type ChemicalPlantQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Building,
        &'static Health,
        &'static PowerStatus,
        &'static ProductionPaused,
        &'static mut Inventory,
        &'static mut ChemicalPlantState,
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
        Option<&'static mut FluidStorage>,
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
    workers_q: RecyclingWorkerQuery,
) {
    let dt = time.delta_secs();
    let stats = &cfg.buildings.recycling_plant;
    let max_workers = stats
        .max_workers
        .clamp(1, BuildingKind::RECYCLING_MAX_SLOTS);
    let batch = stats.scrap_per_batch.max(1.0);
    let units = batch.round().max(1.0) as u32;
    let inputs = [RecipeInput::Exact(ResourceKind::Scrap, batch)];
    let outputs = [
        RecipeOutput::per_unit_chance(ResourceKind::ScrapMetal, units, stats.scrap_metal_chance),
        RecipeOutput::per_unit_chance(ResourceKind::BatteryPack, units, stats.battery_pack_chance),
        RecipeOutput::per_unit_chance(ResourceKind::LightAmmo, units, stats.light_ammo_chance),
        RecipeOutput::per_unit_chance(ResourceKind::CopperWire, units, stats.copper_wire_chance),
        RecipeOutput::per_unit_chance(ResourceKind::Lead, units, stats.lead_chance),
    ];
    let recipe = ProductionRecipe {
        inputs: &inputs,
        outputs: &outputs,
        duration: stats.production_time,
    };

    // Collect live workers/harvesters assigned to SortingScrap slots so we compute exact slot
    // occupancy and active sorting speed in a single pass.
    type SlotOccupant = Option<(Entity, DroneKind, Vec2)>;
    type PlantSlots = [SlotOccupant; BuildingKind::RECYCLING_MAX_SLOTS];
    let mut plant_assignments: std::collections::HashMap<Entity, PlantSlots> =
        std::collections::HashMap::new();
    for (we, drone, wtf, whealth, wpower, wtask, carried) in workers_q.iter() {
        if carried.is_some()
            || whealth.is_destroyed()
            || whealth.is_disabled(&cfg.health)
            || wpower.is_offline()
            || !matches!(drone.kind, DroneKind::Worker | DroneKind::Harvester)
        {
            continue;
        }
        if let WorkerBehavior::SortingScrap { plant, slot } = wtask.state
            && slot < max_workers
        {
            let entry = plant_assignments.entry(plant).or_insert([None; 4]);
            if entry[slot].is_none() {
                entry[slot] = Some((we, drone.kind, wtf.translation.truncate()));
            }
        }
    }

    for (entity, bldg, tf, health, power, paused, mut inv, mut state) in q.iter_mut() {
        if bldg.kind != BuildingKind::RecyclingPlant {
            continue;
        }
        let slot_positions = BuildingKind::recycling_work_slots(tf.translation.truncate(), &cfg);
        state.slots = [None; BuildingKind::RECYCLING_MAX_SLOTS];
        state.active_workers = 0;
        state.active_sort_mult = 0.0;

        if let Some(assigned) = plant_assignments.get(&entity) {
            for (slot_idx, occ) in assigned.iter().enumerate() {
                if let Some((we, dkind, wpos)) = *occ {
                    state.slots[slot_idx] = Some(we);
                    // Only count drones physically occupying their assigned sorting-bay tile
                    if wpos.distance(slot_positions[slot_idx]) <= 12.0 {
                        state.active_workers += 1;
                        let contrib = if dkind == DroneKind::Harvester {
                            stats.harvester_sort_mult
                        } else {
                            stats.worker_sort_mult
                        };
                        state.active_sort_mult += contrib.max(0.0);
                    }
                }
            }
        }

        if paused.0 || state.active_sort_mult <= 0.0 {
            continue;
        }
        let mult = building_prod_mult(health, power, &cfg) * state.active_sort_mult;
        recipe.tick(&mut state.progress, &mut inv, dt, mult, &mut sim_rng);
    }
}

pub fn update_oil_refineries(time: Res<Time>, cfg: Res<GameConfig>, mut q: OilRefineryQuery) {
    let dt = time.delta_secs();
    let stats = &cfg.buildings.oil_refinery;
    let dur = stats.production_time.max(0.05);
    let crude_need = stats.crude_per_batch.max(0.1);
    let diesel_out = stats.diesel_per_batch.max(0.0);
    let sulfur_out = stats.sulfur_per_batch.max(0.0);

    for (bldg, health, power, paused, mut inv, mut state) in q.iter_mut() {
        if bldg.kind != BuildingKind::OilRefinery || paused.0 {
            continue;
        }
        let mult = building_prod_mult(health, power, &cfg);
        if mult <= 0.0 {
            continue;
        }
        let can_run = |st: &OilRefineryState, iv: &Inventory| -> bool {
            st.diesel_pipe_connected
                && st.crude_in >= crude_need
                && (st.diesel_cap - st.diesel_out) >= diesel_out
                && iv.free_space_for(ResourceKind::Sulfur) >= sulfur_out
        };
        if !can_run(&state, &inv) {
            continue;
        }
        state.progress += dt * mult;
        while state.progress >= dur {
            if !can_run(&state, &inv) {
                state.progress = 0.0;
                break;
            }
            state.progress -= dur;
            state.crude_in = (state.crude_in - crude_need).max(0.0);
            state.diesel_out = (state.diesel_out + diesel_out).min(state.diesel_cap);
            inv.add_unfiltered(ResourceKind::Sulfur, sulfur_out);
        }
    }
}

pub fn update_chemical_plants(time: Res<Time>, cfg: Res<GameConfig>, mut q: ChemicalPlantQuery) {
    let dt = time.delta_secs();
    let stats = &cfg.buildings.chemical_plant;
    let dur = stats.production_time.max(0.05);

    for (bldg, health, power, paused, mut inv, mut state) in q.iter_mut() {
        if bldg.kind != BuildingKind::ChemicalPlant {
            continue;
        }
        // Keep input mask and fluid buffers synchronized with the currently selected recipe.
        let desired_recipe = state.effective_recipe();
        inv.input_mask = desired_recipe
            .map(|r| r.solid_input_mask())
            .unwrap_or(ResourceMask::EMPTY);
        state.sync_buffers_for_recipe(desired_recipe);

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

        // Long retooling downtime when switching production at a Chemical Plant.
        if state.selected != state.active {
            if state.switching_to != state.selected {
                state.switching_to = state.selected;
                state.switch_timer =
                    ChemicalPlantState::switch_downtime_for(state.active, state.selected, stats);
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

        let Some(recipe) = state.active else {
            continue;
        };
        match recipe {
            ChemicalRecipe::SulfuricAcid => {
                let water_need = stats.water_per_batch.max(0.1);
                let sulfur_need = stats.sulfur_per_batch.max(0.1);
                let acid_out = stats.sulfuric_acid_per_batch.max(0.0);
                let can_run = |st: &ChemicalPlantState, iv: &Inventory| -> bool {
                    st.output_pipe_connected
                        && st.fluid_in_amount(FluidKind::Water) >= water_need
                        && iv.amount(ResourceKind::Sulfur) >= sulfur_need
                        && (st.fluid_out_cap - st.fluid_out) >= acid_out
                };
                if !can_run(&state, &inv) {
                    continue;
                }
                state.progress += dt * mult;
                while state.progress >= dur {
                    if !can_run(&state, &inv) {
                        state.progress = 0.0;
                        break;
                    }
                    state.progress -= dur;
                    state.take_fluid_in(FluidKind::Water, water_need);
                    inv.take(ResourceKind::Sulfur, sulfur_need);
                    state.fluid_out_kind = Some(FluidKind::SulfuricAcid);
                    state.fluid_out = (state.fluid_out + acid_out).min(state.fluid_out_cap);
                }
            }
            ChemicalRecipe::SodiumHydroxide => {
                let brine_need = stats.naoh_brine_per_batch.max(0.1);
                let naoh_out = stats.naoh_per_batch.max(0.1);
                let can_run = |st: &ChemicalPlantState, iv: &Inventory| -> bool {
                    st.fluid_in_amount(FluidKind::Brine) >= brine_need
                        && iv.free_space_for(ResourceKind::SodiumHydroxide) >= naoh_out
                };
                if !can_run(&state, &inv) {
                    continue;
                }
                state.progress += dt * mult;
                while state.progress >= dur {
                    if !can_run(&state, &inv) {
                        state.progress = 0.0;
                        break;
                    }
                    state.progress -= dur;
                    state.take_fluid_in(FluidKind::Brine, brine_need);
                    inv.add_unfiltered(ResourceKind::SodiumHydroxide, naoh_out);
                }
            }
            ChemicalRecipe::WoodPulp => {
                let wood_need = stats.wood_pulp_wood_per_batch.max(0.1);
                let naoh_need = stats.wood_pulp_naoh_per_batch.max(0.1);
                let pulp_out = stats.wood_pulp_per_batch.max(0.1);
                let can_run = |iv: &Inventory| -> bool {
                    iv.amount(ResourceKind::Wood) >= wood_need
                        && iv.amount(ResourceKind::SodiumHydroxide) >= naoh_need
                        && iv.free_space_for(ResourceKind::WoodPulp) >= pulp_out
                };
                if !can_run(&inv) {
                    continue;
                }
                state.progress += dt * mult;
                while state.progress >= dur {
                    if !can_run(&inv) {
                        state.progress = 0.0;
                        break;
                    }
                    state.progress -= dur;
                    inv.take(ResourceKind::Wood, wood_need);
                    inv.take(ResourceKind::SodiumHydroxide, naoh_need);
                    inv.add_unfiltered(ResourceKind::WoodPulp, pulp_out);
                }
            }
            ChemicalRecipe::Ammonia => {
                let water_need = stats.ammonia_water_per_batch.max(0.1);
                let acid_need = stats.ammonia_acid_per_batch.max(0.1);
                let amm_out = stats.ammonia_per_batch.max(0.0);
                let can_run = |st: &ChemicalPlantState| -> bool {
                    st.output_pipe_connected
                        && st.fluid_in_amount(FluidKind::Water) >= water_need
                        && st.fluid_in_amount(FluidKind::SulfuricAcid) >= acid_need
                        && (st.fluid_out_cap - st.fluid_out) >= amm_out
                };
                if !can_run(&state) {
                    continue;
                }
                state.progress += dt * mult;
                while state.progress >= dur {
                    if !can_run(&state) {
                        state.progress = 0.0;
                        break;
                    }
                    state.progress -= dur;
                    state.take_fluid_in(FluidKind::Water, water_need);
                    state.take_fluid_in(FluidKind::SulfuricAcid, acid_need);
                    state.fluid_out_kind = Some(FluidKind::Ammonia);
                    state.fluid_out = (state.fluid_out + amm_out).min(state.fluid_out_cap);
                }
            }
            ChemicalRecipe::NitricAcid => {
                let amm_need = stats.nitric_acid_ammonia_per_batch.max(0.1);
                let water_need = stats.nitric_acid_water_per_batch.max(0.1);
                let nitric_out = stats.nitric_acid_per_batch.max(0.0);
                let can_run = |st: &ChemicalPlantState| -> bool {
                    st.output_pipe_connected
                        && st.fluid_in_amount(FluidKind::Ammonia) >= amm_need
                        && st.fluid_in_amount(FluidKind::Water) >= water_need
                        && (st.fluid_out_cap - st.fluid_out) >= nitric_out
                };
                if !can_run(&state) {
                    continue;
                }
                state.progress += dt * mult;
                while state.progress >= dur {
                    if !can_run(&state) {
                        state.progress = 0.0;
                        break;
                    }
                    state.progress -= dur;
                    state.take_fluid_in(FluidKind::Ammonia, amm_need);
                    state.take_fluid_in(FluidKind::Water, water_need);
                    state.fluid_out_kind = Some(FluidKind::NitricAcid);
                    state.fluid_out = (state.fluid_out + nitric_out).min(state.fluid_out_cap);
                }
            }
            ChemicalRecipe::SingleBaseGunpowder => {
                let pulp_need = stats.gunpowder_pulp_per_batch.max(0.1);
                let nitric_need = stats.gunpowder_nitric_per_batch.max(0.1);
                let sulf_need = stats.gunpowder_sulfuric_per_batch.max(0.1);
                let gp_out = stats.gunpowder_per_batch.max(0.1);
                let can_run = |st: &ChemicalPlantState, iv: &Inventory| -> bool {
                    iv.amount(ResourceKind::WoodPulp) >= pulp_need
                        && st.fluid_in_amount(FluidKind::NitricAcid) >= nitric_need
                        && st.fluid_in_amount(FluidKind::SulfuricAcid) >= sulf_need
                        && iv.free_space_for(ResourceKind::SingleBaseGunpowder) >= gp_out
                };
                if !can_run(&state, &inv) {
                    continue;
                }
                state.progress += dt * mult;
                while state.progress >= dur {
                    if !can_run(&state, &inv) {
                        state.progress = 0.0;
                        break;
                    }
                    state.progress -= dur;
                    inv.take(ResourceKind::WoodPulp, pulp_need);
                    state.take_fluid_in(FluidKind::NitricAcid, nitric_need);
                    state.take_fluid_in(FluidKind::SulfuricAcid, sulf_need);
                    inv.add_unfiltered(ResourceKind::SingleBaseGunpowder, gp_out);
                }
            }
        }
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

    for (faction, bldg, tf, health, power, paused, mut inv, mut state, mut fluid_opt) in
        q.iter_mut()
    {
        if bldg.kind != BuildingKind::Factory {
            continue;
        }
        // Keep Factory's internal FluidStorage filter synchronized with the currently selected recipe.
        // If retooling to a recipe requiring a different fluid (e.g. BatteryPack [SulfuricAcid] <->
        // Support/Combat Drone [Diesel]), clear incompatible leftover fluid so Tankers can deliver.
        if let Some(ref mut fluid) = fluid_opt {
            let desired_fluid = state
                .effective_recipe()
                .and_then(|r| r.required_fluid(&cfg))
                .map(|(fk, _)| fk);
            fluid.filter = desired_fluid;
            if let Some(cur) = fluid.fluid
                && desired_fluid.is_some_and(|want| want != cur)
            {
                fluid.flush();
            }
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
                let diesel_need = if kind.uses_diesel() {
                    dstats.diesel_cost.max(0.0)
                } else {
                    0.0
                };
                let has_diesel = if diesel_need > 0.0 {
                    fluid_opt
                        .as_ref()
                        .is_some_and(|fl| fl.amount_of(FluidKind::Diesel) >= diesel_need)
                } else {
                    true
                };
                if inv.amount(ResourceKind::Metal) < dstats.metal_cost
                    || inv.amount(ResourceKind::ArmorPlate) < dstats.armor_plate_cost
                    || inv.amount(ResourceKind::BatteryPack) < dstats.battery_pack_cost
                    || !has_diesel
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
                    let initial_power = if diesel_need > 0.0 {
                        if let Some(ref mut fl) = fluid_opt {
                            fl.take(FluidKind::Diesel, diesel_need)
                                .min(dstats.max_power)
                        } else {
                            0.0
                        }
                    } else {
                        dstats.max_power
                    };
                    state.progress = 0.0;
                    let angle = sim_rng.rng.random_range(0.0..std::f32::consts::TAU);
                    let offset =
                        Vec2::from_angle(angle) * (fstats.radius + dstats.body_radius + 8.0);
                    let fpos = tf.translation.truncate();
                    let raw_spawn = clamp_to_map(fpos + offset, &cfg, 20.0);
                    let spawn_pos =
                        nav.nearest_clear_point(raw_spawn, dstats.body_radius, Some(fpos));
                    spawn_drone_with_initial_power(
                        &mut commands,
                        &cfg,
                        *faction,
                        kind,
                        spawn_pos,
                        initial_power,
                    );
                }
            }
            Some(FactoryRecipe::Ammo(ammo_kind)) => {
                if !ammo_kind.is_ammo() {
                    continue;
                }
                let outputs = [RecipeOutput::fixed(ammo_kind, fstats.ammo_per_batch)];
                if ammo_kind == ResourceKind::LightAmmo
                    && fstats.light_ammo_gunpowder_per_batch > 0.0
                {
                    let inputs = [
                        RecipeInput::Exact(ResourceKind::Metal, fstats.metal_per_batch),
                        RecipeInput::Exact(
                            ResourceKind::SingleBaseGunpowder,
                            fstats.light_ammo_gunpowder_per_batch,
                        ),
                    ];
                    let recipe = ProductionRecipe {
                        inputs: &inputs,
                        outputs: &outputs,
                        duration: fstats.production_time,
                    };
                    recipe.tick(&mut state.progress, &mut inv, dt, mult, &mut sim_rng);
                } else {
                    let inputs = [RecipeInput::Exact(
                        ResourceKind::Metal,
                        fstats.metal_per_batch,
                    )];
                    let recipe = ProductionRecipe {
                        inputs: &inputs,
                        outputs: &outputs,
                        duration: fstats.production_time,
                    };
                    recipe.tick(&mut state.progress, &mut inv, dt, mult, &mut sim_rng);
                }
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
            Some(FactoryRecipe::BatteryPack) => {
                let lead_need = fstats.battery_pack_lead_per_batch.max(0.1);
                let acid_need = fstats.battery_pack_acid_per_batch.max(0.1);
                let out_amt = fstats.battery_pack_per_batch.max(1.0);
                let dur = fstats.battery_pack_time.max(0.05);
                let Some(ref mut fluid) = fluid_opt else {
                    continue;
                };
                let can_run = |iv: &Inventory, fl: &FluidStorage| -> bool {
                    iv.amount(ResourceKind::Lead) >= lead_need
                        && fl.amount_of(FluidKind::SulfuricAcid) >= acid_need
                        && iv.free_space_for(ResourceKind::BatteryPack) >= out_amt
                };
                if !can_run(&inv, fluid) {
                    continue;
                }
                state.progress += dt * mult;
                while state.progress >= dur {
                    if !can_run(&inv, fluid) {
                        state.progress = 0.0;
                        break;
                    }
                    state.progress -= dur;
                    inv.take(ResourceKind::Lead, lead_need);
                    fluid.take(FluidKind::SulfuricAcid, acid_need);
                    inv.add_unfiltered(ResourceKind::BatteryPack, out_amt);
                }
            }
        }
    }
}
