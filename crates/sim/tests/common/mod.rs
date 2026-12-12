use bevy::prelude::*;
use sim::SimPlugins;
use sim::config::GameConfig;
use std::time::Duration;

/// Builds a pure headless simulation Bevy `App` with deterministic 50ms fixed steps
/// and zero rendering or UI dependencies.
pub fn build_sim_app() -> App {
    build_sim_app_with_step(50)
}

/// Builds a pure headless simulation Bevy `App` advancing by a deterministic fixed delta per `update()`.
pub fn build_sim_app_with_step(step_ms: u64) -> App {
    let cfg = GameConfig::load_from_disk();
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            Duration::from_millis(step_ms),
        ))
        .insert_resource(cfg)
        .add_plugins(SimPlugins);
    app
}
