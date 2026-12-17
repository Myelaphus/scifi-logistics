pub mod camera;
pub mod perf;
pub mod render;
pub mod ui;
pub mod visuals;

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use bevy::prelude::*;
use sim::battle_groups::SectorLineOrientation;
use sim::types::{BuildingKind, RoadChunkSize};

use crate::camera::CameraPlugin;
use crate::perf::AppPerfPlugin;
use crate::render::RenderOverlayPlugin;
use crate::ui::UiPlugin;
use crate::visuals::VisualsPlugin;

/// Generates a fresh, readable non-zero match seed (`1..=u32::MAX`) using OS randomness.
pub fn fresh_random_seed() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(nanos);
    hasher.write_u64(seq);
    let raw = hasher.finish() as u32;
    (raw as u64).max(1)
}

/// Right-side popup menus opened from the bottom taskbar.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RightMenu {
    Buildings,
    Army,
}

/// Which strategic sector line the player is currently drawing via click-and-drag.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SectorAssignMode {
    Hold,
    Retreat,
}

/// Which endpoint of an existing Transport Line is being extended.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TransportLineExtendEnd {
    Start,
    End,
}

/// Start and End grid cells + orders for an existing Transport Line.
#[derive(Clone, Copy, Debug)]
pub struct TransportLineEndpoints {
    pub min_order: usize,
    pub start_cell: (i32, i32),
    pub max_order: usize,
    pub end_cell: (i32, i32),
}

impl TransportLineEndpoints {
    pub fn from_tile(order: usize, cell: (i32, i32)) -> Self {
        Self {
            min_order: order,
            start_cell: cell,
            max_order: order,
            end_cell: cell,
        }
    }

    pub fn include(&mut self, order: usize, cell: (i32, i32)) {
        if order < self.min_order {
            self.min_order = order;
            self.start_cell = cell;
        }
        if order > self.max_order {
            self.max_order = order;
            self.end_cell = cell;
        }
    }
}

/// Active extension state when adding new tiles onto an existing Transport Line.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TransportLineExtend {
    pub line_id: u64,
    pub end: TransportLineExtendEnd,
}

/// Resource tracking what the player has selected and whether they are placing a building.
#[derive(Resource, Default)]
pub struct PlayerControl {
    pub selected: Option<Entity>,
    pub placing: Option<BuildingKind>,
    /// Currently open right-side popup menu (Buildings or Army), if any.
    pub open_menu: Option<RightMenu>,
    /// Start point (snapped to build grid) while drawing a custom trench line.
    pub trench_start: Option<Vec2>,
    /// Locked grid waypoints while drawing a multi-segment Transport Line.
    pub transport_line_points: Vec<(i32, i32)>,
    /// When `Some`, drawn Transport Line tiles extend an existing line instead of creating a new one.
    pub extending_transport_line: Option<TransportLineExtend>,
    /// Locked grid waypoints while drawing a multi-segment Pipe run.
    pub pipe_points: Vec<(i32, i32)>,
    /// Locked chunk origins while drawing a multi-segment Road (2x2 or 4x4 chunks).
    pub road_points: Vec<(i32, i32)>,
    /// Selected chunk size (`2x2` or `4x4`) chosen at the start of Road placement.
    pub road_chunk_size: RoadChunkSize,
    /// Locked grid pole positions while drawing a Power Line chain (constrained by `wire_max_distance`).
    pub power_pole_points: Vec<(i32, i32)>,
    /// Optional existing Power Pole or Power Plant cell anchoring the start of a Power Line chain.
    pub power_pole_anchor_existing: Option<(i32, i32)>,
    /// If Some(transport_entity), the next left-click on a friendly Transport Line assigns that transport.
    pub assigning_transport: Option<Entity>,
    /// If Some(miner_entity), the next left-click on a revealed ore deposit assigns that miner.
    pub assigning_miner: Option<Entity>,
    /// If Some(worker_or_harvester), the next left-click on a friendly Recycling Plant assigns it to sort scrap.
    pub assigning_recycling: Option<Entity>,
    /// If Some(aerial_drone), the player is choosing a Surveillance target location under the cursor.
    pub targeting_surveil: Option<Entity>,
    /// Currently expanded/selected Blue battle group in the Army menu, if any.
    pub selected_battle_group: Option<u32>,
    /// If Some((group_id, mode)), click-and-dragging draws a 1..=3 sector Hold/Retreat line for that battle group.
    pub assigning_sector: Option<(u32, SectorAssignMode)>,
    /// Live contiguous (non-diagonal) sector cells currently being drawn while LMB is held.
    pub sector_line_draft: Vec<(usize, usize)>,
    /// Active single-sector line orientation (`N/S` or `E/W`) toggled via `[R]` while drawing.
    pub single_sector_orientation: SectorLineOrientation,
    /// Active E/W facing flip toggled via `[F]` while drawing a Hold/Retreat sector line.
    pub sector_flip_facing: bool,
    pub cursor_world: Option<Vec2>,
    pub pointer_over_ui: bool,
}

/// Client presentation & interaction plugin bundle (camera, 2D meshes, gizmos, HUD/UI).
pub struct AppPlugins;

impl Plugin for AppPlugins {
    fn build(&self, app: &mut App) {
        app.init_resource::<PlayerControl>().add_plugins((
            AppPerfPlugin,
            VisualsPlugin,
            CameraPlugin,
            RenderOverlayPlugin,
            UiPlugin,
        ));
    }
}
