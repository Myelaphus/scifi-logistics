pub mod actions;
pub mod hud;
pub mod input;
pub mod right_menu;
pub mod selection_panel;

use bevy::prelude::*;
use sim::core::MatchResetWorld;
pub use sim::core::{MatchClock, MatchRestartRequest};
use sim::perf::{PerfScope, perf_begin, perf_end};
use sim::types::*;

use crate::{RightMenu, TransportLineExtendEnd};

pub struct UiPlugin;

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SelectionUiTracker>()
            .init_resource::<RightMenuUiTracker>()
            .init_resource::<PendingUiActions>()
            .add_systems(Startup, hud::setup_hud_ui)
            .add_observer(on_match_reset_ui)
            .add_systems(
                Update,
                (
                    perf_begin(PerfScope::AppUiInput),
                    hud::update_pointer_over_ui,
                    hud::highlight_hovered_buttons,
                    hud::poll_ui_button_clicks,
                    input::handle_hotkeys,
                    input::handle_world_mouse_input,
                    actions::process_pending_ui_actions,
                    perf_end(PerfScope::AppUiInput),
                    perf_begin(PerfScope::AppUiPanels),
                    hud::update_top_hud_text,
                    right_menu::sync_right_menu_panel,
                    selection_panel::sync_selection_panel,
                    hud::sync_victory_banner,
                    perf_end(PerfScope::AppUiPanels),
                )
                    .chain(),
            );
    }
}

#[derive(Resource, Default)]
pub(crate) struct PendingUiActions {
    pub queue: Vec<UiAction>,
}

#[derive(Component)]
pub(crate) struct TopHudText;

#[derive(Component)]
pub(crate) struct AiModeButtonText;

#[derive(Component)]
pub struct TaskbarMenuButton(pub RightMenu);

#[derive(Component)]
pub struct RightMenuPanelRoot;

#[derive(Component)]
pub(crate) struct RightMenuHeaderText;

#[derive(Component)]
pub(crate) struct RightMenuBodyText;

#[derive(Component)]
pub(crate) struct RightMenuContentRoot;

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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum WorkerFocusKind {
    Harvest,
    Transport,
    Construction,
}

#[derive(Component, Clone, Debug)]
pub(crate) enum UiAction {
    ToggleRightMenu(RightMenu),
    CloseRightMenu,
    SelectBuild(BuildingKind),
    CancelPlacement,
    TogglePause,
    CycleSpeed,
    ToggleFogDebug,
    CycleEnemyAi,
    RestartMatch,
    DeployHub,
    QueueHubDrone(DroneKind),
    CancelHubLast,
    ClearHubQueue,
    SetBattleGroupStance(u32, MovementStance),
    SelectBattleGroup(u32),
    StartAssignHoldSector(u32),
    StartAssignRetreatSector(u32),
    ClearHoldSector(u32),
    ClearRetreatSector(u32),
    ToggleHoldOrientation(u32),
    ToggleRetreatOrientation(u32),
    FlipHoldFacing(u32),
    FlipRetreatFacing(u32),
    ToggleBlueSpawner,
    SetFactoryRecipe(Option<FactoryRecipe>),
    SetChemicalRecipe(Option<ChemicalRecipe>),
    SetFluidFilter(Option<FluidKind>),
    FlushFluidTank,
    ToggleBuildingPause,
    ToggleInventoryWhitelist,
    ToggleInventoryWhitelistItem(ResourceKind),
    ToggleInventoryRemovalMark(ResourceKind),
    ToggleWorkerFocus(WorkerFocusKind),
    ToggleSupplyCacheFilter(ResourceKind),
    ToggleParkingFilter(DroneKind),
    ToggleSupplyDroneFilter(ResourceKind),
    ToggleArtilleryContinuous,
    StartAssignTransport,
    ClearTransportAssignment,
    UnassignTransportLine(u64),
    ReverseTransportLine(u64),
    StartExtendTransportLine(u64, TransportLineExtendEnd),
    DemolishTransportLine(u64),
    StartAssignMiner,
    ClearMinerAssignment,
    StartAssignRecycling,
    ClearRecyclingAssignment,
    StartSurveil,
    ToggleDecommission,
    BuildDroneCenterModule {
        slot: usize,
        category: DroneCategory,
    },
    CancelDroneCenterModule {
        slot: usize,
    },
    DemolishDroneCenterModule {
        slot: usize,
    },
    QueueDemolition,
    CancelConstruction,
}

#[derive(Resource, Default)]
pub(crate) struct SelectionUiTracker {
    pub last_selected: Option<Entity>,
    pub last_signature: u64,
    pub refresh_timer: f32,
}

#[derive(Resource)]
pub(crate) struct RightMenuUiTracker {
    pub last_menu: Option<RightMenu>,
    pub last_signature: u64,
    pub refresh_timer: f32,
}

impl Default for RightMenuUiTracker {
    fn default() -> Self {
        Self {
            last_menu: None,
            last_signature: u64::MAX,
            refresh_timer: 0.0,
        }
    }
}

fn on_match_reset_ui(
    _trigger: On<MatchResetWorld>,
    mut tracker: ResMut<SelectionUiTracker>,
    mut menu_tracker: ResMut<RightMenuUiTracker>,
) {
    tracker.last_signature = u64::MAX;
    menu_tracker.last_signature = u64::MAX;
}
