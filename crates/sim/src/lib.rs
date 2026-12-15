pub mod battle_groups;
pub mod buildings;
pub mod cliffs;
pub mod combat;
pub mod config;
pub mod core;
pub mod domain;
pub mod enemy_ai;
pub mod flight;
pub mod fluids;
pub mod fog;
pub mod logistics;
pub mod map;
pub mod nav;
pub mod perf;
pub mod power;
pub mod river;
pub mod spatial;
pub mod territory;
pub mod water;

/// Backward-compatible re-export of `domain`.
pub mod types {
    pub use crate::domain::*;
}

use bevy::prelude::*;

use crate::buildings::BuildingsPlugin;
use crate::combat::CombatPlugin;
use crate::core::CoreSimPlugin;
use crate::enemy_ai::EnemyAiPlugin;
use crate::flight::FlightPlugin;
use crate::fluids::FluidsPlugin;
use crate::fog::FogPlugin;
use crate::logistics::LogisticsPlugin;
use crate::map::MapPlugin;
use crate::nav::NavPlugin;
use crate::perf::PerfPlugin;
use crate::power::PowerPlugin;
use crate::spatial::SpatialPlugin;
use crate::territory::TerritoryPlugin;
use crate::water::WaterPlugin;

/// Pure headless simulation plugin bundle (zero rendering, UI, or windowing dependencies).
pub struct SimPlugins;

impl Plugin for SimPlugins {
    fn build(&self, app: &mut App) {
        app.add_plugins((
            CoreSimPlugin,
            PerfPlugin,
            MapPlugin,
            WaterPlugin,
            FluidsPlugin,
            SpatialPlugin,
            NavPlugin,
            FogPlugin,
            PowerPlugin,
            BuildingsPlugin,
            LogisticsPlugin,
            TerritoryPlugin,
            CombatPlugin,
            FlightPlugin,
            EnemyAiPlugin,
        ));
    }
}
