pub mod drone_caps;
pub mod hub;
pub mod production;
pub mod recipes;
pub mod support;

use bevy::prelude::*;

use crate::config::GameConfig;
use crate::core::SimSet;
use crate::fluids::{update_fueling_stations, update_industrial_fluids};
use crate::perf::{PerfScope, perf_begin, perf_end};
use crate::types::{DamageTier, DroneCapState, Health, PowerStatus};

pub struct BuildingsPlugin;

impl Plugin for BuildingsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<DroneCapState>()
            .add_observer(drone_caps::on_match_reset_drone_caps)
            .add_systems(
                FixedUpdate,
                (
                    perf_begin(PerfScope::SimBuildings),
                    drone_caps::update_drone_centers,
                    drone_caps::update_drone_caps_and_overcap,
                    hub::update_hub_vehicle_and_production,
                    update_industrial_fluids,
                    update_fueling_stations,
                    production::update_oil_refineries,
                    production::update_chemical_plants,
                    production::update_smelters,
                    production::update_recycling_plants,
                    production::process_recycling_decommission,
                    production::update_factories,
                    support::update_ammo_depots_and_hub_ammo,
                    support::update_repair_stations,
                    support::complete_finished_constructions,
                    perf_end(PerfScope::SimBuildings),
                )
                    .chain()
                    .in_set(SimSet::Production),
            )
            .add_systems(
                FixedUpdate,
                support::cleanup_destroyed_buildings.in_set(SimSet::Cleanup),
            );
    }
}

pub(crate) fn building_prod_mult(health: &Health, power: &PowerStatus, cfg: &GameConfig) -> f32 {
    let dmg = if health.tier(&cfg.health) == DamageTier::Heavy {
        cfg.health.building_heavy_damage_prod_mult
    } else {
        1.0
    };
    power.efficiency * dmg
}
