use bevy::diagnostic::FrameTimeDiagnosticsPlugin;
use bevy::prelude::*;
use scifi_logistics::AppPlugins;
use sim::SimPlugins;
use sim::config::GameConfig;

fn main() {
    let cfg = GameConfig::load_from_disk();

    App::new()
        .insert_resource(cfg)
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
