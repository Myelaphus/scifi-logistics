pub mod camera;
pub mod render;
pub mod ui;
pub mod visuals;

use bevy::prelude::*;
use sim::types::BuildingKind;

use crate::camera::CameraPlugin;
use crate::render::RenderOverlayPlugin;
use crate::ui::UiPlugin;
use crate::visuals::VisualsPlugin;

/// Resource tracking what the player has selected and whether they are placing a building.
#[derive(Resource, Default)]
pub struct PlayerControl {
    pub selected: Option<Entity>,
    pub placing: Option<BuildingKind>,
    /// Start point (snapped to build grid) while drawing a custom trench line.
    pub trench_start: Option<Vec2>,
    /// If Some(transport_entity), the next left-click on a friendly building assigns that transport.
    pub assigning_transport: Option<Entity>,
    /// If Some(miner_entity), the next left-click on a revealed ore deposit assigns that miner.
    pub assigning_miner: Option<Entity>,
    pub cursor_world: Option<Vec2>,
    pub pointer_over_ui: bool,
}

/// Client presentation & interaction plugin bundle (camera, 2D meshes, gizmos, HUD/UI).
pub struct AppPlugins;

impl Plugin for AppPlugins {
    fn build(&self, app: &mut App) {
        app.init_resource::<PlayerControl>().add_plugins((
            VisualsPlugin,
            CameraPlugin,
            RenderOverlayPlugin,
            UiPlugin,
        ));
    }
}
