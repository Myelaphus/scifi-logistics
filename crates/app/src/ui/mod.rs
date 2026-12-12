pub mod actions;
pub mod hud;
pub mod input;
pub mod selection_panel;

use bevy::prelude::*;
use sim::config::GameConfig;
use sim::core::MatchResetWorld;
pub use sim::core::{MatchClock, MatchRestartRequest};
use sim::types::*;

pub struct UiPlugin;

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SelectionUiTracker>()
            .init_resource::<PendingUiActions>()
            .add_systems(Startup, hud::setup_hud_ui)
            .add_observer(on_match_reset_ui)
            .add_systems(
                Update,
                (
                    hud::update_pointer_over_ui,
                    hud::highlight_hovered_buttons,
                    hud::poll_ui_button_clicks,
                    input::handle_hotkeys,
                    input::handle_world_mouse_input,
                    actions::process_pending_ui_actions,
                    hud::update_top_hud_text,
                    selection_panel::sync_selection_panel,
                    hud::sync_victory_banner,
                )
                    .chain(),
            );
    }
}

#[derive(Component)]
pub(crate) struct BuildToolbarLabel {
    pub hotkey: &'static str,
    pub kind: BuildingKind,
}

#[derive(Resource, Default)]
pub(crate) struct PendingUiActions {
    pub queue: Vec<UiAction>,
}

#[derive(Component)]
pub(crate) struct TopHudText;

#[derive(Component)]
pub(crate) struct SelectionPanelRoot;

#[derive(Component)]
pub(crate) struct SelectionHeaderText;

#[derive(Component)]
pub(crate) struct SelectionBodyText;

#[derive(Component)]
pub(crate) struct SelectionActionsRoot;

#[derive(Component)]
pub(crate) struct VictoryBannerRoot;

#[derive(Component)]
pub(crate) struct VictoryBannerText;

#[derive(Component)]
pub(crate) struct ButtonBaseColor(pub Color);

#[derive(Component, Clone, Debug)]
pub(crate) enum UiAction {
    SelectBuild(BuildingKind),
    CancelPlacement,
    TogglePause,
    CycleSpeed,
    ToggleFogDebug,
    RestartMatch,
    DeployHub,
    QueueHubDrone(DroneKind),
    CancelHubLast,
    ClearHubQueue,
    SetPerimeterFormation(PerimeterFormation),
    SetFactoryRecipe(Option<FactoryRecipe>),
    ToggleBuildingPause,
    ToggleWarehouseFilter(ResourceKind),
    ToggleAmmoDepotFilter(ResourceKind),
    ToggleSupplyCacheFilter(ResourceKind),
    ToggleParkingFilter(DroneKind),
    ToggleSupplyDroneFilter(ResourceKind),
    ToggleArtilleryContinuous,
    StartAssignTransport,
    SetTransportFocus(TransportFocus),
    ClearTransportAssignment,
    StartAssignMiner,
    ClearMinerAssignment,
    QueueDemolition,
    CancelConstruction,
}

#[derive(Resource, Default)]
pub(crate) struct SelectionUiTracker {
    pub last_selected: Option<Entity>,
    pub last_signature: u64,
    pub refresh_timer: f32,
}

fn on_match_reset_ui(
    _trigger: On<MatchResetWorld>,
    cfg: Res<GameConfig>,
    mut tracker: ResMut<SelectionUiTracker>,
    mut build_labels_q: Query<(&BuildToolbarLabel, &mut Text)>,
) {
    tracker.last_signature = u64::MAX;
    for (lbl, mut text) in build_labels_q.iter_mut() {
        let cost = lbl.kind.stats(&cfg).metal_cost as i32;
        **text = format!("[{}] {} ({}m)", lbl.hotkey, lbl.kind.short_tag(), cost);
    }
}
