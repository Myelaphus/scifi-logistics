use bevy::prelude::*;
use std::collections::HashSet;

use crate::config::GameConfig;
use crate::core::{MatchResetWorld, SimSet};
use crate::types::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FogCellState {
    Unexplored,
    Shrouded,
    Visible,
}

#[derive(Resource)]
pub struct FogOfWar {
    pub cols: usize,
    pub rows: usize,
    pub cell_size: f32,
    pub map_width: f32,
    pub map_height: f32,
    pub blue: Vec<FogCellState>,
    pub red: Vec<FogCellState>,
    pub debug_reveal_all: bool,
    pub timer: f32,
    /// Incremented whenever the grid is updated or debug reveal toggles (used by render overlay).
    pub version: u64,
    /// Monotonic counters incremented ONLY when at least one cell transitions from `Unexplored`
    /// to `Visible` for that faction (or on `rebuild`), letting per-faction fog-aware NavGrids
    /// skip terrain re-scanning whenever no new map area was uncovered.
    pub blue_explored_version: u64,
    pub red_explored_version: u64,
    /// Enemy buildings ever seen by Blue (stay visible as shrouded silhouettes).
    pub blue_seen_buildings: HashSet<Entity>,
}

impl FogOfWar {
    pub fn new(cfg: &GameConfig) -> Self {
        let cell = cfg.fog_of_war.cell_size;
        let cols = (cfg.map.width / cell).ceil() as usize;
        let rows = (cfg.map.height / cell).ceil() as usize;
        let total = cols * rows;
        Self {
            cols,
            rows,
            cell_size: cell,
            map_width: cfg.map.width,
            map_height: cfg.map.height,
            blue: vec![FogCellState::Unexplored; total],
            red: vec![FogCellState::Unexplored; total],
            debug_reveal_all: false,
            timer: 999.0,
            version: 1,
            blue_explored_version: 1,
            red_explored_version: 1,
            blue_seen_buildings: HashSet::new(),
        }
    }

    pub fn world_to_cell(&self, pos: Vec2) -> (usize, usize) {
        let fx = ((pos.x + self.map_width * 0.5) / self.cell_size).floor() as isize;
        let fy = ((pos.y + self.map_height * 0.5) / self.cell_size).floor() as isize;
        let cx = fx.clamp(0, self.cols as isize - 1) as usize;
        let cy = fy.clamp(0, self.rows as isize - 1) as usize;
        (cx, cy)
    }

    pub fn state_at(&self, faction: Faction, pos: Vec2) -> FogCellState {
        let (cx, cy) = self.world_to_cell(pos);
        let idx = cy * self.cols + cx;
        match faction {
            Faction::Blue => self.blue[idx],
            Faction::Red => self.red[idx],
        }
    }

    pub fn is_visible(&self, faction: Faction, pos: Vec2) -> bool {
        if faction == Faction::Blue && self.debug_reveal_all {
            return true;
        }
        self.state_at(faction, pos) == FogCellState::Visible
    }

    pub fn is_revealed(&self, faction: Faction, pos: Vec2) -> bool {
        if faction == Faction::Blue && self.debug_reveal_all {
            return true;
        }
        self.state_at(faction, pos) != FogCellState::Unexplored
    }

    #[inline]
    pub fn explored_version(&self, faction: Faction) -> u64 {
        match faction {
            Faction::Blue => self.blue_explored_version,
            Faction::Red => self.red_explored_version,
        }
    }

    pub fn rebuild(&mut self, cfg: &GameConfig) {
        let cell = cfg.fog_of_war.cell_size;
        let cols = (cfg.map.width / cell).ceil() as usize;
        let rows = (cfg.map.height / cell).ceil() as usize;
        let total = cols * rows;

        self.cols = cols;
        self.rows = rows;
        self.cell_size = cell;
        self.map_width = cfg.map.width;
        self.map_height = cfg.map.height;
        self.blue = vec![FogCellState::Unexplored; total];
        self.red = vec![FogCellState::Unexplored; total];
        self.blue_seen_buildings.clear();
        self.timer = 999.0;
        self.version = self.version.wrapping_add(1);
        self.blue_explored_version = self.blue_explored_version.wrapping_add(1);
        self.red_explored_version = self.red_explored_version.wrapping_add(1);
    }

    fn grid_mut(&mut self, faction: Faction) -> &mut Vec<FogCellState> {
        match faction {
            Faction::Blue => &mut self.blue,
            Faction::Red => &mut self.red,
        }
    }
}

use crate::perf::{PerfCollector, PerfScope};

pub struct FogPlugin;

impl Plugin for FogPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setup_fog_of_war)
            .add_observer(on_match_reset_fog)
            .add_systems(FixedUpdate, update_fog_of_war.in_set(SimSet::Environment));
    }
}

fn setup_fog_of_war(mut commands: Commands, cfg: Res<GameConfig>) {
    commands.insert_resource(FogOfWar::new(&cfg));
}

fn on_match_reset_fog(
    _trigger: On<MatchResetWorld>,
    cfg: Res<GameConfig>,
    mut fog: ResMut<FogOfWar>,
) {
    fog.rebuild(&cfg);
}

type FogSensorQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Transform,
        &'static VisionRadius,
        Option<&'static Power>,
        Option<&'static Fuel>,
    ),
    Without<EmbarkedIn>,
>;

pub(crate) fn update_fog_of_war(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    mut fog: ResMut<FogOfWar>,
    sensors_q: FogSensorQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimFog));
    fog.timer += time.delta_secs();
    if fog.timer < cfg.fog_of_war.update_interval {
        return;
    }
    fog.timer = 0.0;

    // Demote previously visible cells to shrouded
    for cell in fog.blue.iter_mut() {
        if *cell == FogCellState::Visible {
            *cell = FogCellState::Shrouded;
        }
    }
    for cell in fog.red.iter_mut() {
        if *cell == FogCellState::Visible {
            *cell = FogCellState::Shrouded;
        }
    }

    let cols = fog.cols;
    let rows = fog.rows;
    let cell_size = fog.cell_size;
    let half_w = fog.map_width * 0.5;
    let half_h = fog.map_height * 0.5;

    for (faction, tf, vision, power, fuel) in sensors_q.iter() {
        // Offline / out-of-fuel drones cannot sense the environment (design.txt L92)
        if drone_is_offline(power, fuel) {
            continue;
        }
        let pos = tf.translation.truncate();
        let r = vision.0;
        let r2 = r * r;

        let min_cx = (((pos.x - r + half_w) / cell_size).floor() as isize)
            .clamp(0, cols as isize - 1) as usize;
        let max_cx = (((pos.x + r + half_w) / cell_size).ceil() as isize)
            .clamp(0, cols as isize - 1) as usize;
        let min_cy = (((pos.y - r + half_h) / cell_size).floor() as isize)
            .clamp(0, rows as isize - 1) as usize;
        let max_cy = (((pos.y + r + half_h) / cell_size).ceil() as isize)
            .clamp(0, rows as isize - 1) as usize;

        let mut newly_explored = false;
        let grid = fog.grid_mut(*faction);
        for cy in min_cy..=max_cy {
            let wy = (cy as f32 + 0.5) * cell_size - half_h;
            let dy = wy - pos.y;
            let dy2 = dy * dy;
            for cx in min_cx..=max_cx {
                let wx = (cx as f32 + 0.5) * cell_size - half_w;
                let dx = wx - pos.x;
                if dx * dx + dy2 <= r2 {
                    let slot = &mut grid[cy * cols + cx];
                    if *slot == FogCellState::Unexplored {
                        newly_explored = true;
                    }
                    *slot = FogCellState::Visible;
                }
            }
        }
        if newly_explored {
            match *faction {
                Faction::Blue => {
                    fog.blue_explored_version = fog.blue_explored_version.wrapping_add(1);
                }
                Faction::Red => {
                    fog.red_explored_version = fog.red_explored_version.wrapping_add(1);
                }
            }
        }
    }

    fog.version = fog.version.wrapping_add(1);
}
