use bevy::diagnostic::FrameTimeDiagnosticsPlugin;
use bevy::prelude::*;
use scifi_logistics::{AppPlugins, fresh_random_seed};
use sim::SimPlugins;
use sim::config::GameConfig;
use sim::core::SimRng;

fn parse_seed_arg() -> Option<u64> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--seed"
            && let Some(val) = args.next()
            && let Ok(parsed) = val.parse::<u64>()
        {
            return Some(parsed);
        } else if let Some(rest) = arg.strip_prefix("--seed=")
            && let Ok(parsed) = rest.parse::<u64>()
        {
            return Some(parsed);
        }
    }
    None
}

fn main() {
    let cfg = GameConfig::load_from_disk();
    let seed = parse_seed_arg().unwrap_or_else(fresh_random_seed);

    App::new()
        .insert_resource(cfg)
        .insert_resource(SimRng::from_seed(seed))
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "Sci-Fi Logistics Prototype".into(),
                resolution: (1400, 880).into(),
                ..default()
            }),
            ..default()
        }))
        .add_plugins(FrameTimeDiagnosticsPlugin::default())
        .add_plugins((SimPlugins, AppPlugins))
        .run();
}
