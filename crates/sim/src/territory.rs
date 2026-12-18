use bevy::prelude::*;
use std::collections::{BTreeMap, HashSet, VecDeque};

use crate::battle_groups::{
    BattleGroupMember, BattleGroupsState, PassableSpan, ResolvedSectorLine,
    abandon_revealed_majority_lake_orders, auto_stage_battle_groups_and_reserves,
    clamp_point_to_sector_line, compute_reserve_sector_slots, compute_staggered_row_ts,
    exceeds_column_sector_distance, filter_spans_to_anchor_bank, filter_spans_to_single_river_bank,
    init_battle_groups_resource, nearest_point_on_spans, offset_passable_spans,
    offset_resolved_line, on_match_reset_battle_groups, point_inside_sector_line,
    resolve_effective_spans, sample_ranked_slots_from_spans,
    sample_ranked_slots_from_spans_staggered, sector_cell_for_pos, sector_cell_size,
    sync_battle_groups,
};
use crate::config::GameConfig;
use crate::core::{MatchResetWorld, SimSet};
use crate::fog::{FogCellState, FogOfWar};
use crate::map::clamp_to_map;
use crate::nav::{FactionNavGrids, NavGrid, NavPath};
use crate::perf::{PerfCollector, PerfScope};
use crate::types::*;

/// Distance from the active frontline (or support band) within which an en-route combat unit
/// is considered to have arrived and is folded into the formation's slot layout.
pub const FRONTLINE_JOIN_DIST: f32 = 165.0;

/// Samples `count` centered, evenly spaced points along an open world-space polyline (`(i + 0.5) / count`).
/// Centered midpoint spacing ensures units spread naturally according to the line length without
/// jumping abruptly between endpoints as units join or leave.
fn sample_polyline_centered_slots(pts: &[Vec2], count: usize) -> Vec<Vec2> {
    if count == 0 || pts.is_empty() {
        return Vec::new();
    }
    let ts: Vec<f32> = (0..count)
        .map(|i| (i as f32 + 0.5) / count as f32)
        .collect();
    sample_polyline_at_ts(pts, &ts)
}

/// Samples points along an open polyline at explicit normalized arc-length fractions `t in 0..=1`.
fn sample_polyline_at_ts(pts: &[Vec2], ts: &[f32]) -> Vec<Vec2> {
    if ts.is_empty() || pts.is_empty() {
        return Vec::new();
    }
    if pts.len() == 1 {
        return vec![pts[0]; ts.len()];
    }
    let mut seg_lens = Vec::with_capacity(pts.len() - 1);
    let mut total_len = 0.0_f32;
    for i in 0..(pts.len() - 1) {
        let len = pts[i].distance(pts[i + 1]);
        seg_lens.push(len);
        total_len += len;
    }
    if total_len <= 0.001 {
        return vec![pts[0]; ts.len()];
    }
    ts.iter()
        .map(|&t| sample_polyline_at(pts, &seg_lens, false, t.clamp(0.0, 1.0) * total_len))
        .collect()
}

/// Returns normalized `0..=1` arc-length fractions for `slots` projected onto `pts`.
fn normalized_slot_ts(slots: &[Vec2], pts: &[Vec2]) -> Vec<f32> {
    if slots.is_empty() || pts.len() < 2 {
        return Vec::new();
    }
    let total_len: f32 = pts.windows(2).map(|w| w[0].distance(w[1])).sum();
    if total_len <= 0.001 {
        return Vec::new();
    }
    slots
        .iter()
        .map(|&p| (polyline_arc_param(p, pts) / total_len).clamp(0.0, 1.0))
        .collect()
}

/// Projects `p` onto an open polyline `pts` and returns the arc-length parameter `s` of its
/// closest point along the polyline. Used for order-preserving 1D slot matching (zero crossings).
fn polyline_arc_param(p: Vec2, pts: &[Vec2]) -> f32 {
    if pts.len() < 2 {
        return 0.0;
    }
    let mut best_sq = f32::MAX;
    let mut best_s = 0.0_f32;
    let mut accum = 0.0_f32;
    for seg in pts.windows(2) {
        let a = seg[0];
        let b = seg[1];
        let ab = b - a;
        let len_sq = ab.length_squared();
        let len = len_sq.sqrt();
        let t = if len_sq > 0.0001 {
            ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let closest = a + ab * t;
        let d_sq = p.distance_squared(closest);
        if d_sq < best_sq {
            best_sq = d_sq;
            best_s = accum + t * len;
        }
        accum += len;
    }
    best_s
}

#[derive(Clone, Debug)]
pub struct FactionFrontline {
    pub hub_pos: Option<Vec2>,
    pub front_dir: Vec2,
    pub map_half_w: f32,
    pub map_half_h: f32,
}

impl Default for FactionFrontline {
    fn default() -> Self {
        Self::new()
    }
}

impl FactionFrontline {
    pub fn new() -> Self {
        Self {
            hub_pos: None,
            front_dir: Vec2::X,
            map_half_w: 1755.0,
            map_half_h: 1155.0,
        }
    }

    pub fn init(&mut self, hub_pos: Vec2, faction: Faction, cfg: &GameConfig) {
        self.hub_pos = Some(hub_pos);
        self.front_dir = match faction {
            Faction::Blue => Vec2::X,
            Faction::Red => -Vec2::X,
        };
        let hw = cfg.map.width * 0.5 - 45.0;
        let hh = cfg.map.height * 0.5 - 45.0;
        self.map_half_w = hw;
        self.map_half_h = hh;
    }

    #[inline]
    pub fn normalized_front_dir(&self) -> Vec2 {
        if self.front_dir.length_squared() > 0.001 {
            self.front_dir.normalize()
        } else {
            Vec2::X
        }
    }

    pub fn max_forward_depth(&self) -> f32 {
        let Some(hub) = self.hub_pos else {
            return 1000.0;
        };
        let fwd = self.normalized_front_dir();
        ray_box_distance(hub, fwd, self.map_half_w, self.map_half_h).max(60.0)
    }
}

#[derive(Resource)]
pub struct TerritoryState {
    pub cols: usize,
    pub rows: usize,
    pub cell_size: f32,
    pub map_width: f32,
    pub map_height: f32,
    pub blue_exertion: Vec<f32>,
    pub red_exertion: Vec<f32>,
    pub owners: Vec<Option<Faction>>,
    /// Per-faction fog-perceived territory snapshots: each cell only updates when that faction
    /// has active live vision (`FogCellState::Visible`) over it (never leaking changes through
    /// `Unexplored` or `Shrouded` fog of war).
    pub blue_known_owners: Vec<Option<Faction>>,
    pub red_known_owners: Vec<Option<Faction>>,
    /// Incremented whenever a faction's perceived enemy territory changes (used to invalidate
    /// macro pathfinding corridor caches without triggering mass repaths).
    pub blue_enemy_known_version: u64,
    pub red_enemy_known_version: u64,
    pub pocket_decay: Vec<f32>,
    /// Ground-truth border segments (used when `FogOfWar::debug_reveal_all` is enabled).
    pub blue_border_segments: Vec<(Vec2, Vec2)>,
    pub red_border_segments: Vec<(Vec2, Vec2)>,
    /// Fog-fair border segments perceived by Blue (strictly derived from `blue_known_owners`).
    pub blue_known_blue_border_segments: Vec<(Vec2, Vec2)>,
    pub blue_known_red_border_segments: Vec<(Vec2, Vec2)>,
    /// Per-faction border dirty flags so unchanged grids skip `extract_border_segments` entirely.
    blue_owners_border_dirty: bool,
    red_owners_border_dirty: bool,
    blue_known_blue_border_dirty: bool,
    blue_known_red_border_dirty: bool,
    /// Reusable scratch buffers for `decay_isolated_pockets` (eliminates per-tick heap allocs).
    bfs_connected: Vec<bool>,
    bfs_visited: Vec<bool>,
    bfs_queue: VecDeque<(usize, usize)>,
    dimples_scratch: Vec<(usize, Faction)>,
    pub blue_front: FactionFrontline,
    pub red_front: FactionFrontline,
    pub timer: f32,
}

impl TerritoryState {
    pub fn new(cfg: &GameConfig) -> Self {
        let cell = cfg.territory.cell_size;
        let cols = (cfg.map.width / cell).ceil() as usize;
        let rows = (cfg.map.height / cell).ceil() as usize;
        let total = cols * rows;
        let blue_front = FactionFrontline::new();
        let red_front = FactionFrontline::new();
        Self {
            cols,
            rows,
            cell_size: cell,
            map_width: cfg.map.width,
            map_height: cfg.map.height,
            blue_exertion: vec![0.0; total],
            red_exertion: vec![0.0; total],
            owners: vec![None; total],
            blue_known_owners: vec![None; total],
            red_known_owners: vec![None; total],
            blue_enemy_known_version: 1,
            red_enemy_known_version: 1,
            pocket_decay: vec![0.0; total],
            blue_border_segments: Vec::new(),
            red_border_segments: Vec::new(),
            blue_known_blue_border_segments: Vec::new(),
            blue_known_red_border_segments: Vec::new(),
            blue_owners_border_dirty: true,
            red_owners_border_dirty: true,
            blue_known_blue_border_dirty: true,
            blue_known_red_border_dirty: true,
            bfs_connected: vec![false; total],
            bfs_visited: vec![false; total],
            bfs_queue: VecDeque::with_capacity(256),
            dimples_scratch: Vec::with_capacity(32),
            blue_front,
            red_front,
            timer: 999.0,
        }
    }

    pub fn rebuild(&mut self, cfg: &GameConfig) {
        *self = Self::new(cfg);
    }

    #[allow(dead_code)]
    pub fn owner_at(&self, pos: Vec2) -> Option<Faction> {
        let cx = (((pos.x + self.map_width * 0.5) / self.cell_size).floor() as isize)
            .clamp(0, self.cols as isize - 1) as usize;
        let cy = (((pos.y + self.map_height * 0.5) / self.cell_size).floor() as isize)
            .clamp(0, self.rows as isize - 1) as usize;
        self.owners[cy * self.cols + cx]
    }

    #[inline]
    pub fn known_owners(&self, faction: Faction) -> &[Option<Faction>] {
        match faction {
            Faction::Blue => &self.blue_known_owners,
            Faction::Red => &self.red_known_owners,
        }
    }

    #[allow(dead_code)]
    pub fn known_owner_at(&self, faction: Faction, pos: Vec2) -> Option<Faction> {
        let cx = (((pos.x + self.map_width * 0.5) / self.cell_size).floor() as isize)
            .clamp(0, self.cols as isize - 1) as usize;
        let cy = (((pos.y + self.map_height * 0.5) / self.cell_size).floor() as isize)
            .clamp(0, self.rows as isize - 1) as usize;
        self.known_owners(faction)[cy * self.cols + cx]
    }

    /// Copies ground-truth `owners` into both factions' perceived snapshots (helper for synthetic
    /// tests that paint `owners` directly without stepping `FogOfWar`).
    pub fn sync_known_from_owners(&mut self) {
        self.blue_known_owners.clone_from(&self.owners);
        self.red_known_owners.clone_from(&self.owners);
        self.blue_enemy_known_version = self.blue_enemy_known_version.wrapping_add(1);
        self.red_enemy_known_version = self.red_enemy_known_version.wrapping_add(1);
        self.blue_owners_border_dirty = true;
        self.red_owners_border_dirty = true;
        self.blue_known_blue_border_dirty = true;
        self.blue_known_red_border_dirty = true;
    }

    #[inline]
    fn mark_owners_dirty(&mut self, prev: Option<Faction>, next: Option<Faction>) {
        if prev == next {
            return;
        }
        if prev == Some(Faction::Blue) || next == Some(Faction::Blue) {
            self.blue_owners_border_dirty = true;
        }
        if prev == Some(Faction::Red) || next == Some(Faction::Red) {
            self.red_owners_border_dirty = true;
        }
    }

    #[inline]
    fn mark_blue_known_dirty(&mut self, prev: Option<Faction>, next: Option<Faction>) {
        if prev == next {
            return;
        }
        if prev == Some(Faction::Blue) || next == Some(Faction::Blue) {
            self.blue_known_blue_border_dirty = true;
        }
        if prev == Some(Faction::Red) || next == Some(Faction::Red) {
            self.blue_known_red_border_dirty = true;
        }
    }

    fn sector_territory_fractions_in_grid(
        &self,
        grid: &[Option<Faction>],
        cell: (usize, usize),
        cfg: &GameConfig,
    ) -> (f32, f32) {
        let sz = crate::battle_groups::sector_cell_size(cfg);
        let center = crate::battle_groups::sector_cell_center(cell, cfg);
        let hw = self.map_width * 0.5;
        let hh = self.map_height * 0.5;
        let min_cx = (((center.x - sz.x * 0.5 + hw) / self.cell_size).floor() as isize)
            .clamp(0, self.cols as isize - 1) as usize;
        let max_cx = (((center.x + sz.x * 0.5 + hw) / self.cell_size).ceil() as isize - 1)
            .clamp(min_cx as isize, self.cols as isize - 1) as usize;
        let min_cy = (((center.y - sz.y * 0.5 + hh) / self.cell_size).floor() as isize)
            .clamp(0, self.rows as isize - 1) as usize;
        let max_cy = (((center.y + sz.y * 0.5 + hh) / self.cell_size).ceil() as isize - 1)
            .clamp(min_cy as isize, self.rows as isize - 1) as usize;
        let mut total = 0usize;
        let mut blue = 0usize;
        let mut red = 0usize;
        for cy in min_cy..=max_cy {
            for cx in min_cx..=max_cx {
                total += 1;
                match grid[cy * self.cols + cx] {
                    Some(Faction::Blue) => blue += 1,
                    Some(Faction::Red) => red += 1,
                    None => {}
                }
            }
        }
        if total == 0 {
            (0.0, 0.0)
        } else {
            (blue as f32 / total as f32, red as f32 / total as f32)
        }
    }

    /// Returns ground-truth `(blue_fraction, red_fraction)` of territory cells inside sector `cell`.
    pub fn sector_territory_fractions(&self, cell: (usize, usize), cfg: &GameConfig) -> (f32, f32) {
        self.sector_territory_fractions_in_grid(&self.owners, cell, cfg)
    }

    /// Returns fog-fair `(blue_fraction, red_fraction)` of territory cells inside sector `cell`
    /// as perceived by `faction` (only reflecting cells seen while `FogCellState::Visible`).
    pub fn sector_territory_fractions_for(
        &self,
        faction: Faction,
        cell: (usize, usize),
        cfg: &GameConfig,
    ) -> (f32, f32) {
        self.sector_territory_fractions_in_grid(self.known_owners(faction), cell, cfg)
    }

    /// Suggests whether a horizontal (E/W) sector line placed across `cells` should face North
    /// (`true`, `+Y`) or South (`false`, `-Y`) by sampling territory ownership immediately North
    /// and South of the sector centerlines.
    ///
    /// Prefers facing toward enemy-owned (or unclaimed) territory and away from friendly territory;
    /// falls back to facing toward `enemy_hub_pos.y` when both sides are tied.
    pub fn suggest_ew_facing_north(
        &self,
        faction: Faction,
        cells: &[(usize, usize)],
        enemy_hub_pos: Option<Vec2>,
        cfg: &GameConfig,
    ) -> bool {
        if cells.is_empty() {
            return true;
        }
        let sz = crate::battle_groups::sector_cell_size(cfg);
        let hw = self.map_width * 0.5;
        let hh = self.map_height * 0.5;
        let enemy = faction.enemy();

        let known = self.known_owners(faction);
        let sample_band = |x0: f32, x1: f32, y0: f32, y1: f32| -> (usize, usize, usize) {
            let cy0 = y0.max(-hh);
            let cy1 = y1.min(hh);
            let cx0 = x0.max(-hw);
            let cx1 = x1.min(hw);
            if cy1 <= cy0 + 1.0 || cx1 <= cx0 + 1.0 {
                return (0, 0, 0);
            }
            let min_cx = (((cx0 + hw) / self.cell_size).floor() as isize)
                .clamp(0, self.cols as isize - 1) as usize;
            let max_cx = (((cx1 + hw) / self.cell_size).ceil() as isize - 1)
                .clamp(min_cx as isize, self.cols as isize - 1) as usize;
            let min_cy = (((cy0 + hh) / self.cell_size).floor() as isize)
                .clamp(0, self.rows as isize - 1) as usize;
            let max_cy = (((cy1 + hh) / self.cell_size).ceil() as isize - 1)
                .clamp(min_cy as isize, self.rows as isize - 1) as usize;
            let mut total = 0usize;
            let mut friendly = 0usize;
            let mut hostile = 0usize;
            for cy in min_cy..=max_cy {
                for cx in min_cx..=max_cx {
                    total += 1;
                    match known[cy * self.cols + cx] {
                        Some(f) if f == faction => friendly += 1,
                        Some(f) if f == enemy => hostile += 1,
                        _ => {}
                    }
                }
            }
            (total, friendly, hostile)
        };

        let mut north_total = 0usize;
        let mut north_friendly = 0usize;
        let mut north_enemy = 0usize;
        let mut south_total = 0usize;
        let mut south_friendly = 0usize;
        let mut south_enemy = 0usize;

        for &cell in cells {
            let center = crate::battle_groups::sector_cell_center(cell, cfg);
            let x0 = center.x - sz.x * 0.5;
            let x1 = center.x + sz.x * 0.5;
            let (nt, nf, ne) = sample_band(x0, x1, center.y + sz.y * 0.05, center.y + sz.y);
            north_total += nt;
            north_friendly += nf;
            north_enemy += ne;
            let (st, sf, se) = sample_band(x0, x1, center.y - sz.y, center.y - sz.y * 0.05);
            south_total += st;
            south_friendly += sf;
            south_enemy += se;
        }

        let north_score = if north_total > 0 {
            let t = north_total as f32;
            1.5 * (north_enemy as f32 / t) - (north_friendly as f32 / t)
        } else {
            -2.0
        };
        let south_score = if south_total > 0 {
            let t = south_total as f32;
            1.5 * (south_enemy as f32 / t) - (south_friendly as f32 / t)
        } else {
            -2.0
        };

        if (north_score - south_score).abs() > 0.05 {
            north_score > south_score
        } else {
            let mean_y = cells
                .iter()
                .map(|&c| crate::battle_groups::sector_cell_center(c, cfg).y)
                .sum::<f32>()
                / cells.len() as f32;
            let ref_y = enemy_hub_pos.map(|p| p.y).unwrap_or(0.0);
            mean_y <= ref_y
        }
    }

    pub fn front(&self, faction: Faction) -> &FactionFrontline {
        match faction {
            Faction::Blue => &self.blue_front,
            Faction::Red => &self.red_front,
        }
    }

    pub fn front_mut(&mut self, faction: Faction) -> &mut FactionFrontline {
        match faction {
            Faction::Blue => &mut self.blue_front,
            Faction::Red => &mut self.red_front,
        }
    }

    /// Stamps initial unclaimed territory once when a Hub deploys into Building mode.
    /// Does not overwrite cells already owned by either faction, and is never re-stamped
    /// on subsequent ticks so enemy territory can only revert if recaptured by enemy units.
    pub fn claim_initial_hub_territory(&mut self, hub_pos: Vec2, faction: Faction, radius: f32) {
        let cols = self.cols;
        let rows = self.rows;
        let cell = self.cell_size;
        let hw = self.map_width * 0.5;
        let hh = self.map_height * 0.5;
        let min_cx = (((hub_pos.x - radius + hw) / cell).floor() as isize)
            .clamp(0, cols as isize - 1) as usize;
        let max_cx = (((hub_pos.x + radius + hw) / cell).ceil() as isize)
            .clamp(0, cols as isize - 1) as usize;
        let min_cy = (((hub_pos.y - radius + hh) / cell).floor() as isize)
            .clamp(0, rows as isize - 1) as usize;
        let max_cy = (((hub_pos.y + radius + hh) / cell).ceil() as isize)
            .clamp(0, rows as isize - 1) as usize;
        for cy in min_cy..=max_cy {
            let y0 = (cy as f32 * cell - hh).clamp(-hh, hh);
            let y1 = (y0 + cell).clamp(-hh, hh);
            let wy = (y0 + y1) * 0.5;
            for cx in min_cx..=max_cx {
                let x0 = (cx as f32 * cell - hw).clamp(-hw, hw);
                let x1 = (x0 + cell).clamp(-hw, hw);
                let wx = (x0 + x1) * 0.5;
                if Vec2::new(wx - hub_pos.x, wy - hub_pos.y).length_squared() < radius * radius {
                    let idx = cy * cols + cx;
                    if self.owners[idx].is_none() {
                        self.owners[idx] = Some(faction);
                        self.mark_owners_dirty(None, Some(faction));
                    }
                }
            }
        }
    }

    /// Decays disconnected territory pockets that are cut off from their faction's Hub
    /// AND have no active friendly Light Combat drones defending them.
    /// Pockets bordered by enemy territory are absorbed by the encircling enemy; otherwise
    /// they revert to unclaimed. Connected or defended territory never decays.
    pub fn decay_isolated_pockets(&mut self, step_dt: f32, decay_time: f32) {
        let cols = self.cols;
        let rows = self.rows;
        let total = cols * rows;
        let hw = self.map_width * 0.5;
        let hh = self.map_height * 0.5;
        let cell = self.cell_size;

        if self.bfs_connected.len() != total {
            self.bfs_connected.resize(total, false);
        }
        if self.bfs_visited.len() != total {
            self.bfs_visited.resize(total, false);
        }

        for faction in [Faction::Blue, Faction::Red] {
            self.bfs_connected.fill(false);
            self.bfs_queue.clear();

            // Seed 1: faction's deployed Hub cell (if still owned by this faction)
            if let Some(hub_pos) = self.front(faction).hub_pos {
                let hcx = (((hub_pos.x + hw) / cell).floor() as isize).clamp(0, cols as isize - 1)
                    as usize;
                let hcy = (((hub_pos.y + hh) / cell).floor() as isize).clamp(0, rows as isize - 1)
                    as usize;
                let hidx = hcy * cols + hcx;
                if self.owners[hidx] == Some(faction) {
                    self.bfs_connected[hidx] = true;
                    self.bfs_queue.push_back((hcx, hcy));
                }
            }

            // Seed 2: any cell currently defended by active friendly Light Combat drone exertion
            {
                let exertion = match faction {
                    Faction::Blue => &self.blue_exertion,
                    Faction::Red => &self.red_exertion,
                };
                for cy in 0..rows {
                    let row_off = cy * cols;
                    for cx in 0..cols {
                        let idx = row_off + cx;
                        if !self.bfs_connected[idx]
                            && self.owners[idx] == Some(faction)
                            && exertion[idx] > 0.18
                        {
                            self.bfs_connected[idx] = true;
                            self.bfs_queue.push_back((cx, cy));
                        }
                    }
                }
            }

            // Flood-fill all cells connected to Hub or active defenders
            while let Some((cx, cy)) = self.bfs_queue.pop_front() {
                for (dx, dy) in [(-1isize, 0), (1, 0), (0, -1), (0, 1)] {
                    let nx = cx as isize + dx;
                    let ny = cy as isize + dy;
                    if nx < 0 || ny < 0 || nx >= cols as isize || ny >= rows as isize {
                        continue;
                    }
                    let (ux, uy) = (nx as usize, ny as usize);
                    let nidx = uy * cols + ux;
                    if !self.bfs_connected[nidx] && self.owners[nidx] == Some(faction) {
                        self.bfs_connected[nidx] = true;
                        self.bfs_queue.push_back((ux, uy));
                    }
                }
            }

            // Reset decay timer on all connected/defended cells and check whether any
            // disconnected cells exist at all (fast-path skips the component pass on ~99% of ticks).
            let mut has_disconnected = false;
            for idx in 0..total {
                if self.owners[idx] == Some(faction) {
                    if self.bfs_connected[idx] {
                        self.pocket_decay[idx] = 0.0;
                    } else {
                        has_disconnected = true;
                    }
                }
            }
            if !has_disconnected {
                continue;
            }

            // Group disconnected, undefended cells into components and decay them
            self.bfs_visited.fill(false);
            let mut comp: Vec<usize> = Vec::new();
            for sy in 0..rows {
                for sx in 0..cols {
                    let sidx = sy * cols + sx;
                    if self.owners[sidx] != Some(faction)
                        || self.bfs_connected[sidx]
                        || self.bfs_visited[sidx]
                    {
                        continue;
                    }
                    comp.clear();
                    let mut touches_enemy = false;
                    self.bfs_queue.clear();
                    self.bfs_visited[sidx] = true;
                    self.bfs_queue.push_back((sx, sy));

                    while let Some((cx, cy)) = self.bfs_queue.pop_front() {
                        let cidx = cy * cols + cx;
                        comp.push(cidx);
                        for (dx, dy) in [(-1isize, 0), (1, 0), (0, -1), (0, 1)] {
                            let nx = cx as isize + dx;
                            let ny = cy as isize + dy;
                            if nx < 0 || ny < 0 || nx >= cols as isize || ny >= rows as isize {
                                continue;
                            }
                            let (ux, uy) = (nx as usize, ny as usize);
                            let nidx = uy * cols + ux;
                            if self.owners[nidx] == Some(faction.enemy()) {
                                touches_enemy = true;
                            } else if self.owners[nidx] == Some(faction)
                                && !self.bfs_connected[nidx]
                                && !self.bfs_visited[nidx]
                            {
                                self.bfs_visited[nidx] = true;
                                self.bfs_queue.push_back((ux, uy));
                            }
                        }
                    }

                    let collapse_to = if touches_enemy {
                        Some(faction.enemy())
                    } else {
                        None
                    };
                    for &idx in &comp {
                        self.pocket_decay[idx] += step_dt;
                        if self.pocket_decay[idx] >= decay_time {
                            let prev = self.owners[idx];
                            self.owners[idx] = collapse_to;
                            self.pocket_decay[idx] = 0.0;
                            self.mark_owners_dirty(prev, collapse_to);
                        }
                    }
                }
            }
        }

        // Clean up decay timers on unclaimed cells and seal stray 1-cell unclaimed dimples
        // completely enclosed by a single faction (zero-allocation without cloning `self.owners`).
        self.dimples_scratch.clear();
        for cy in 0..rows {
            let row_off = cy * cols;
            for cx in 0..cols {
                let idx = row_off + cx;
                if self.owners[idx].is_some() {
                    continue;
                }
                self.pocket_decay[idx] = 0.0;
                let mut enclosing: Option<Faction> = None;
                let mut all_same = true;
                for (dx, dy) in [(-1isize, 0), (1, 0), (0, -1), (0, 1)] {
                    let nx = cx as isize + dx;
                    let ny = cy as isize + dy;
                    if nx < 0 || ny < 0 || nx >= cols as isize || ny >= rows as isize {
                        continue;
                    }
                    let n_owner = self.owners[ny as usize * cols + nx as usize];
                    match (enclosing, n_owner) {
                        (_, None) => {
                            all_same = false;
                            break;
                        }
                        (None, Some(f)) => enclosing = Some(f),
                        (Some(prev), Some(f)) if prev != f => {
                            all_same = false;
                            break;
                        }
                        _ => {}
                    }
                }
                if all_same && let Some(f) = enclosing {
                    self.dimples_scratch.push((idx, f));
                }
            }
        }
        for i in 0..self.dimples_scratch.len() {
            let (idx, f) = self.dimples_scratch[i];
            let prev = self.owners[idx];
            self.owners[idx] = Some(f);
            self.mark_owners_dirty(prev, Some(f));
        }
    }
}

pub struct TerritoryPlugin;

impl Plugin for TerritoryPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Startup,
            (init_territory_resource, init_battle_groups_resource),
        )
        .add_observer(on_match_reset_territory)
        .add_observer(on_match_reset_battle_groups)
        .add_systems(
            FixedUpdate,
            (
                sync_battle_groups,
                abandon_revealed_majority_lake_orders,
                update_territory_and_frontline.after(crate::fog::update_fog_of_war),
                auto_stage_battle_groups_and_reserves,
                assign_combat_positions,
            )
                .chain()
                .in_set(SimSet::Environment),
        );
    }
}

fn init_territory_resource(mut commands: Commands, cfg: Res<GameConfig>) {
    commands.insert_resource(TerritoryState::new(&cfg));
}

fn on_match_reset_territory(
    _trigger: On<MatchResetWorld>,
    cfg: Res<GameConfig>,
    mut territory: ResMut<TerritoryState>,
) {
    territory.rebuild(&cfg);
}

fn ray_box_distance(origin: Vec2, dir: Vec2, half_w: f32, half_h: f32) -> f32 {
    let mut t_max = f32::MAX;
    if dir.x.abs() > 0.0001 {
        let tx = if dir.x > 0.0 {
            (half_w - origin.x) / dir.x
        } else {
            (-half_w - origin.x) / dir.x
        };
        if tx > 0.0 {
            t_max = t_max.min(tx);
        }
    }
    if dir.y.abs() > 0.0001 {
        let ty = if dir.y > 0.0 {
            (half_h - origin.y) / dir.y
        } else {
            (-half_h - origin.y) / dir.y
        };
        if ty > 0.0 {
            t_max = t_max.min(ty);
        }
    }
    t_max
}

type TerritoryUpdateCombatQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static Health,
        Option<&'static Power>,
        Option<&'static Fuel>,
        &'static CombatUnit,
        Has<OverCapDisabled>,
    ),
    Without<EmbarkedIn>,
>;

fn update_territory_and_frontline(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    fog: Option<Res<FogOfWar>>,
    mut territory: ResMut<TerritoryState>,
    hubs_q: Query<(&Faction, &Transform, &HubState, &Health)>,
    combat_q: TerritoryUpdateCombatQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimTerritory));
    let dt_step = time.delta_secs();
    territory.timer += dt_step;
    if territory.timer < cfg.territory.update_interval {
        return;
    }
    let step_dt = territory.timer;
    territory.timer = 0.0;

    // 1. Initialize frontlines and one-time initial Hub territory when Hubs enter building mode
    let mut blue_hub: Option<Vec2> = None;
    let mut red_hub: Option<Vec2> = None;
    for (faction, tf, hstate, health) in hubs_q.iter() {
        if hstate.mode == HubMode::Building && !health.is_destroyed() {
            let pos = tf.translation.truncate();
            match faction {
                Faction::Blue => {
                    blue_hub = Some(pos);
                    if territory.blue_front.hub_pos.is_none() {
                        territory.blue_front.init(pos, Faction::Blue, &cfg);
                        territory.claim_initial_hub_territory(
                            pos,
                            Faction::Blue,
                            cfg.territory.hub_initial_radius,
                        );
                    }
                }
                Faction::Red => {
                    red_hub = Some(pos);
                    if territory.red_front.hub_pos.is_none() {
                        territory.red_front.init(pos, Faction::Red, &cfg);
                        territory.claim_initial_hub_territory(
                            pos,
                            Faction::Red,
                            cfg.territory.hub_initial_radius,
                        );
                    }
                }
            }
        }
    }

    // Collect active Light Combat drone positions per faction
    let mut blue_lights: Vec<Vec2> = Vec::new();
    let mut red_lights: Vec<Vec2> = Vec::new();

    for (faction, drone, tf, health, power, fuel, combat, over_cap) in combat_q.iter() {
        if over_cap
            || health.is_disabled(&cfg.health)
            || health.is_destroyed()
            || drone_is_offline(power, fuel)
        {
            continue;
        }
        if drone.kind == DroneKind::LightCombat && combat.ready_to_deploy {
            let pos = tf.translation.truncate();
            if *faction == Faction::Blue {
                blue_lights.push(pos);
            } else {
                red_lights.push(pos);
            }
        }
    }

    // 2. Recompute 2D territorial exertion grid from active Light Combat Drones only.
    //    Hub initial territory is claimed once on deploy; once captured, cells only revert
    //    if physically retaken by enemy combat units.
    territory.blue_exertion.fill(0.0);
    territory.red_exertion.fill(0.0);

    let cols = territory.cols;
    let rows = territory.rows;
    let cell = territory.cell_size;
    let hw = territory.map_width * 0.5;
    let hh = territory.map_height * 0.5;

    let stamp_circle = |grid: &mut Vec<f32>, center: Vec2, radius: f32, strength: f32| {
        let radius_sq = radius * radius;
        let inv_radius_sq = if radius_sq > 0.0 {
            1.0 / radius_sq
        } else {
            0.0
        };
        let min_cx = (((center.x - radius + hw) / cell).floor() as isize)
            .clamp(0, cols as isize - 1) as usize;
        let max_cx = (((center.x + radius + hw) / cell).ceil() as isize).clamp(0, cols as isize - 1)
            as usize;
        let min_cy = (((center.y - radius + hh) / cell).floor() as isize)
            .clamp(0, rows as isize - 1) as usize;
        let max_cy = (((center.y + radius + hh) / cell).ceil() as isize).clamp(0, rows as isize - 1)
            as usize;
        for cy in min_cy..=max_cy {
            let wy = (cy as f32 + 0.5) * cell - hh;
            let dy = wy - center.y;
            let dy_sq = dy * dy;
            let row_off = cy * cols;
            for cx in min_cx..=max_cx {
                let wx = (cx as f32 + 0.5) * cell - hw;
                let dx = wx - center.x;
                let d_sq = dx * dx + dy_sq;
                if d_sq < radius_sq {
                    let falloff = 1.0 - d_sq * inv_radius_sq;
                    grid[row_off + cx] += strength * falloff;
                }
            }
        }
    };

    for &p in &blue_lights {
        stamp_circle(
            &mut territory.blue_exertion,
            p,
            cfg.territory.light_drone_exertion_radius,
            cfg.territory.light_drone_exertion,
        );
    }
    for &p in &red_lights {
        stamp_circle(
            &mut territory.red_exertion,
            p,
            cfg.territory.light_drone_exertion_radius,
            cfg.territory.light_drone_exertion,
        );
    }

    // Resolve cell ownership persistently: once claimed, territory never reverts to unclaimed
    // and only changes if captured by enemy exertion. Territory beyond the initial Hub circle
    // is captured exclusively by Light Combat drone exertion (never synthetically from formation radii).
    for idx in 0..(cols * rows) {
        let b = territory.blue_exertion[idx];
        let r = territory.red_exertion[idx];
        let next = if b > r + 0.08 && b > 0.18 {
            Some(Faction::Blue)
        } else if r > b + 0.08 && r > 0.18 {
            Some(Faction::Red)
        } else {
            continue;
        };
        let prev = territory.owners[idx];
        if prev != next {
            territory.owners[idx] = next;
            territory.mark_owners_dirty(prev, next);
        }
    }

    // Decay disconnected, undefended pockets (e.g. tiny edge slivers left behind an enemy advance)
    territory.decay_isolated_pockets(step_dt, cfg.territory.pocket_decay_time);

    // 3. Update each faction's enemy-facing direction
    for (faction, enemy_hub) in [(Faction::Blue, red_hub), (Faction::Red, blue_hub)] {
        let front = territory.front_mut(faction);
        let Some(hub) = front.hub_pos else {
            continue;
        };
        if let Some(eh) = enemy_hub {
            let to_e = eh - hub;
            if to_e.length_squared() > 1.0 {
                front.front_dir = to_e.normalize();
            }
        }
    }

    // 3b. Update per-faction fog-perceived territory snapshots strictly from live vision
    //     (`FogCellState::Visible`, ignoring `debug_reveal_all` so toggling F never pollutes
    //     perceived intel). Skip `FogOfWar::state_at` entirely on already-synced cells (~98% of grid).
    let mut blue_enemy_changed = false;
    let mut red_enemy_changed = false;
    let fog_ref = fog.as_deref();
    for cy in 0..rows {
        let wy = (cy as f32 + 0.5) * cell - hh;
        let row_off = cy * cols;
        for cx in 0..cols {
            let idx = row_off + cx;
            let owner = territory.owners[idx];
            let prev_blue = territory.blue_known_owners[idx];
            let prev_red = territory.red_known_owners[idx];
            if prev_blue == owner && prev_red == owner {
                continue;
            }
            let wx = (cx as f32 + 0.5) * cell - hw;
            let pos = Vec2::new(wx, wy);

            if prev_blue != owner {
                let own_fill = owner == Some(Faction::Blue) && prev_blue.is_none();
                if own_fill
                    || fog_ref
                        .is_none_or(|f| f.state_at(Faction::Blue, pos) == FogCellState::Visible)
                {
                    if (prev_blue == Some(Faction::Red)) != (owner == Some(Faction::Red)) {
                        blue_enemy_changed = true;
                    }
                    territory.blue_known_owners[idx] = owner;
                    territory.mark_blue_known_dirty(prev_blue, owner);
                }
            }

            if prev_red != owner {
                let own_fill = owner == Some(Faction::Red) && prev_red.is_none();
                if own_fill
                    || fog_ref
                        .is_none_or(|f| f.state_at(Faction::Red, pos) == FogCellState::Visible)
                {
                    if (prev_red == Some(Faction::Blue)) != (owner == Some(Faction::Blue)) {
                        red_enemy_changed = true;
                    }
                    territory.red_known_owners[idx] = owner;
                }
            }
        }
    }
    if blue_enemy_changed {
        territory.blue_enemy_known_version = territory.blue_enemy_known_version.wrapping_add(1);
    }
    if red_enemy_changed {
        territory.red_enemy_known_version = territory.red_enemy_known_version.wrapping_add(1);
    }

    // 4. Dirty-gated, zero-reallocation border extraction: only rebuild each border polyline
    //    when its corresponding ownership grid actually changed.
    let TerritoryState {
        ref owners,
        ref blue_known_owners,
        ref mut blue_border_segments,
        ref mut red_border_segments,
        ref mut blue_known_blue_border_segments,
        ref mut blue_known_red_border_segments,
        ref mut blue_owners_border_dirty,
        ref mut red_owners_border_dirty,
        ref mut blue_known_blue_border_dirty,
        ref mut blue_known_red_border_dirty,
        ..
    } = *territory;

    if *blue_owners_border_dirty {
        extract_border_segments_into(
            owners,
            cols,
            rows,
            cell,
            hw,
            hh,
            Faction::Blue,
            blue_border_segments,
        );
        *blue_owners_border_dirty = false;
    }
    if *red_owners_border_dirty {
        extract_border_segments_into(
            owners,
            cols,
            rows,
            cell,
            hw,
            hh,
            Faction::Red,
            red_border_segments,
        );
        *red_owners_border_dirty = false;
    }
    if *blue_known_blue_border_dirty {
        extract_border_segments_into(
            blue_known_owners,
            cols,
            rows,
            cell,
            hw,
            hh,
            Faction::Blue,
            blue_known_blue_border_segments,
        );
        *blue_known_blue_border_dirty = false;
    }
    if *blue_known_red_border_dirty {
        extract_border_segments_into(
            blue_known_owners,
            cols,
            rows,
            cell,
            hw,
            hh,
            Faction::Red,
            blue_known_red_border_segments,
        );
        *blue_known_red_border_dirty = false;
    }
}

#[allow(clippy::too_many_arguments)]
fn extract_border_segments_into(
    owners: &[Option<Faction>],
    cols: usize,
    rows: usize,
    cell: f32,
    hw: f32,
    hh: f32,
    faction: Faction,
    segs: &mut Vec<(Vec2, Vec2)>,
) {
    segs.clear();
    let owned = |cx: usize, cy: usize| -> bool { owners[cy * cols + cx] == Some(faction) };

    // 1. Merge contiguous horizontal border runs (bottom and top edges per row)
    for cy in 0..rows {
        let y0 = (cy as f32 * cell - hh).clamp(-hh, hh);
        let y1 = (y0 + cell).clamp(-hh, hh);
        if y1 <= y0 + 0.01 {
            continue;
        }
        // Bottom edge (skip outer map edge `cy == 0`)
        if cy > 0 {
            let mut run_start: Option<f32> = None;
            let mut run_end = 0.0_f32;
            for cx in 0..cols {
                let x0 = (cx as f32 * cell - hw).clamp(-hw, hw);
                let x1 = (x0 + cell).clamp(-hw, hw);
                let edge = x1 > x0 + 0.01 && owned(cx, cy) && !owned(cx, cy - 1);
                if edge {
                    if run_start.is_none() {
                        run_start = Some(x0);
                    }
                    run_end = x1;
                } else if let Some(xs) = run_start.take() {
                    segs.push((Vec2::new(xs, y0), Vec2::new(run_end, y0)));
                }
            }
            if let Some(xs) = run_start {
                segs.push((Vec2::new(xs, y0), Vec2::new(run_end, y0)));
            }
        }
        // Top edge (skip outer map edge `cy + 1 == rows`)
        if cy + 1 < rows {
            let mut run_start: Option<f32> = None;
            let mut run_end = 0.0_f32;
            for cx in 0..cols {
                let x0 = (cx as f32 * cell - hw).clamp(-hw, hw);
                let x1 = (x0 + cell).clamp(-hw, hw);
                let edge = x1 > x0 + 0.01 && owned(cx, cy) && !owned(cx, cy + 1);
                if edge {
                    if run_start.is_none() {
                        run_start = Some(x0);
                    }
                    run_end = x1;
                } else if let Some(xs) = run_start.take() {
                    segs.push((Vec2::new(xs, y1), Vec2::new(run_end, y1)));
                }
            }
            if let Some(xs) = run_start {
                segs.push((Vec2::new(xs, y1), Vec2::new(run_end, y1)));
            }
        }
    }

    // 2. Merge contiguous vertical border runs (left and right edges per column)
    for cx in 0..cols {
        let x0 = (cx as f32 * cell - hw).clamp(-hw, hw);
        let x1 = (x0 + cell).clamp(-hw, hw);
        if x1 <= x0 + 0.01 {
            continue;
        }
        // Left edge (skip outer map edge `cx == 0`)
        if cx > 0 {
            let mut run_start: Option<f32> = None;
            let mut run_end = 0.0_f32;
            for cy in 0..rows {
                let y0 = (cy as f32 * cell - hh).clamp(-hh, hh);
                let y1 = (y0 + cell).clamp(-hh, hh);
                let edge = y1 > y0 + 0.01 && owned(cx, cy) && !owned(cx - 1, cy);
                if edge {
                    if run_start.is_none() {
                        run_start = Some(y0);
                    }
                    run_end = y1;
                } else if let Some(ys) = run_start.take() {
                    segs.push((Vec2::new(x0, ys), Vec2::new(x0, run_end)));
                }
            }
            if let Some(ys) = run_start {
                segs.push((Vec2::new(x0, ys), Vec2::new(x0, run_end)));
            }
        }
        // Right edge (skip outer map edge `cx + 1 == cols`)
        if cx + 1 < cols {
            let mut run_start: Option<f32> = None;
            let mut run_end = 0.0_f32;
            for cy in 0..rows {
                let y0 = (cy as f32 * cell - hh).clamp(-hh, hh);
                let y1 = (y0 + cell).clamp(-hh, hh);
                let edge = y1 > y0 + 0.01 && owned(cx, cy) && !owned(cx + 1, cy);
                if edge {
                    if run_start.is_none() {
                        run_start = Some(y0);
                    }
                    run_end = y1;
                } else if let Some(ys) = run_start.take() {
                    segs.push((Vec2::new(x1, ys), Vec2::new(x1, run_end)));
                }
            }
            if let Some(ys) = run_start {
                segs.push((Vec2::new(x1, ys), Vec2::new(x1, run_end)));
            }
        }
    }
}

#[cfg(test)]
fn extract_border_segments(
    owners: &[Option<Faction>],
    cols: usize,
    rows: usize,
    cell: f32,
    hw: f32,
    hh: f32,
    faction: Faction,
) -> Vec<(Vec2, Vec2)> {
    let mut segs = Vec::new();
    extract_border_segments_into(owners, cols, rows, cell, hw, hh, faction, &mut segs);
    segs
}

/// Assigns target positions along the dynamic perimeter (Light), behind it (Heavy),
/// and rear firing sectors (Artillery), plus auto-trench occupation and initial ammo loading.
type TerritoryCombatQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static mut Transform,
        &'static Health,
        (Option<&'static Power>, Option<&'static Fuel>),
        &'static mut CombatUnit,
        (
            Option<&'static CarriedBy>,
            Has<EmbarkedIn>,
            Option<&'static mut TroopCarrier>,
            Option<&'static EmbarkedTroops>,
        ),
        (Has<UnlimitedSupplies>, Has<UnlimitedPower>),
        (
            Has<MarkedForDecommission>,
            Has<OverCapDisabled>,
            Option<&'static BattleGroupMember>,
        ),
    ),
>;

type ApcLoadingQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static Health,
        &'static WorkerTask,
    ),
    Without<CombatUnit>,
>;

type DepotSupplyQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static Inventory,
        Option<&'static FluidStorage>,
    ),
    Without<CombatUnit>,
>;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct BgFormationKey {
    faction: Faction,
    gid: u32,
    layout_version: u64,
    nav_version: u64,
    stance: MovementStance,
    has_active_cells: bool,
    hub_q: (i32, i32),
    enemy_hub_q: Option<(i32, i32)>,
}

struct CachedBgFormation {
    key: BgFormationKey,
    active_res: ResolvedSectorLine,
    light_spans: Vec<PassableSpan>,
    used_pullback: bool,
    light_ranks_n: usize,
    light_ranks: Vec<Vec<(Vec2, Vec2)>>,
    ifv_extra_back_q: i32,
    ifv_poly: Vec<Vec2>,
    ifv_spans: Vec<PassableSpan>,
    ifv_slots_n: usize,
    ifv_rank_count: usize,
    ifv_slots: Vec<Vec2>,
    ifv_slot_ts: Vec<f32>,
    heavy_extra_back_q: i32,
    heavy_poly: Vec<Vec2>,
    heavy_spans: Vec<PassableSpan>,
    heavy_slots_n: usize,
    heavy_rank_count: usize,
    heavy_slots: Vec<Vec2>,
    heavy_slot_ts: Vec<f32>,
    arty_extra_back_q: i32,
    arty_poly: Vec<Vec2>,
    aim_poly: Vec<Vec2>,
    arty_spans: Vec<PassableSpan>,
    arty_slots_n: usize,
    arty_slots: Vec<(Vec2, Vec2)>,
    arty_slot_ts: Vec<f32>,
}

struct BgTransitUpdate {
    faction: Faction,
    gid: u32,
    in_column_march: bool,
    mounting_for_column: bool,
    mount_wait_timer: f32,
    commander_formation_mult: f32,
    column_heading: Option<Vec2>,
    column_slot_order: Option<Vec<Entity>>,
}

#[derive(Default)]
struct CombatSlotCache {
    entries: std::collections::HashMap<(Faction, u32), CachedBgFormation>,
}

#[allow(clippy::too_many_arguments)]
fn assign_combat_positions(
    mut commands: Commands,
    time: Option<Res<Time>>,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    territory: Res<TerritoryState>,
    mut battle_groups: Option<ResMut<BattleGroupsState>>,
    global_nav: Res<NavGrid>,
    faction_nav: Option<Res<FactionNavGrids>>,
    mut slot_cache: Local<CombatSlotCache>,
    hubs_q: Query<(&Faction, &Transform, &HubState, &Inventory), Without<CombatUnit>>,
    mut trenches_q: Query<
        (Entity, &Faction, &Building, &Transform, &mut TrenchState),
        Without<CombatUnit>,
    >,
    depots_q: DepotSupplyQuery,
    apc_loading_q: ApcLoadingQuery,
    cmdr_nav_q: Query<&NavPath, With<CombatUnit>>,
    mut combat_q: TerritoryCombatQuery,
) {
    let _perf = perf
        .as_deref()
        .map(|p| p.scope(PerfScope::SimCombatPositions));
    let dt = time.as_deref().map_or(1.0 / 60.0, |t| t.delta_secs());
    let mut transit_updates: Vec<BgTransitUpdate> = Vec::new();
    // Prune dead/disabled/embarked occupants from trenches
    let mut active_combat_set: HashSet<Entity> = HashSet::new();
    for (e, _, _, _, h, _, _, (carried, embarked, _, _), _, (marked_decomm, over_cap, _)) in
        combat_q.iter()
    {
        if !h.is_destroyed()
            && !h.is_disabled(&cfg.health)
            && carried.is_none()
            && !embarked
            && !marked_decomm
            && !over_cap
        {
            active_combat_set.insert(e);
        }
    }
    for (_, _, _, _, mut tstate) in trenches_q.iter_mut() {
        tstate.occupants.retain(|e| active_combat_set.contains(e));
    }

    for faction in [Faction::Blue, Faction::Red] {
        let nav: &NavGrid = faction_nav
            .as_deref()
            .map_or(&*global_nav, |fnv| fnv.for_faction(faction));
        let front = territory.front(faction);
        let enemy_hub_pos = territory.front(faction.enemy()).hub_pos;
        let Some(hub_pos) = front.hub_pos else {
            continue;
        };

        // Gather ammo depots, supply caches & hub for initial pre-deployment ammo loading (design.txt L95)
        let ammo_sources: Vec<(Vec2, ResourceKind)> = depots_q
            .iter()
            .filter(|(f, b, _, _, _)| {
                **f == faction
                    && matches!(b.kind, BuildingKind::AmmoDepot | BuildingKind::SupplyCache)
            })
            .flat_map(|(_, _, tf, inv, _)| {
                let p = tf.translation.truncate();
                ResourceKind::ACTIVE_AMMO_TYPES
                    .iter()
                    .filter(move |&&ak| inv.amount(ak) >= 1.0)
                    .map(move |&ak| (p, ak))
            })
            .chain(
                hubs_q
                    .iter()
                    .filter(|(f, _, hs, _)| **f == faction && hs.mode == HubMode::Building)
                    .flat_map(|(_, tf, _, inv)| {
                        let p = tf.translation.truncate();
                        ResourceKind::ACTIVE_AMMO_TYPES
                            .iter()
                            .filter(move |&&ak| inv.amount(ak) >= 1.0)
                            .map(move |&ak| (p, ak))
                    }),
            )
            .collect();

        // Also collect friendly AmmoDepot / SupplyCache positions as preferred staging anchors when ammo is empty
        let depot_positions: Vec<Vec2> = depots_q
            .iter()
            .filter(|(f, b, _, _, _)| {
                **f == faction
                    && matches!(b.kind, BuildingKind::AmmoDepot | BuildingKind::SupplyCache)
            })
            .map(|(_, _, tf, _, _)| tf.translation.truncate())
            .collect();

        // Collect all 4 traversable refueling bay positions from fueled friendly FuelingStations
        let mut fuel_bay_positions: Vec<Vec2> = Vec::new();
        for (f, b, tf, _, fluid_opt) in depots_q.iter() {
            if *f == faction
                && b.kind == BuildingKind::FuelingStation
                && fluid_opt.is_some_and(|fl| fl.amount_of(FluidKind::Diesel) >= 1.0)
            {
                fuel_bay_positions.extend(BuildingKind::fueling_bay_slots(
                    tf.translation.truncate(),
                    &cfg,
                ));
            }
        }

        // Collect active APCs currently staging/loading for a BG of this faction
        let mut loading_apcs_by_bg: std::collections::HashMap<u32, Vec<Vec2>> =
            std::collections::HashMap::new();
        for (af, ad, atf, ah, awt) in apc_loading_q.iter() {
            if *af == faction
                && ad.kind == DroneKind::Apc
                && !ah.is_destroyed()
                && !ah.is_disabled(&cfg.health)
                && let WorkerBehavior::ApcLoading { bg_id, .. } = awt.state
            {
                loading_apcs_by_bg
                    .entry(bg_id)
                    .or_default()
                    .push(atf.translation.truncate());
            }
        }

        type GroupLightEntry = (Entity, Vec2, Option<Entity>, bool, bool, Option<u8>);
        type GroupIfvEntry = (Entity, Vec2, bool, bool, Vec<Entity>, Option<u8>, usize);
        // Collect deployed units by Battle Group (or synthetic group 0 if BattleGroupsState is absent):
        #[derive(Default)]
        struct GroupBucket {
            lights: Vec<GroupLightEntry>,
            ifvs: Vec<GroupIfvEntry>,
            heavies: Vec<(Entity, Vec2, bool, bool)>,
            artys: Vec<(Entity, Vec2, bool, bool)>,
            commander: Option<(Entity, Vec2, bool)>,
        }
        let mut group_buckets: BTreeMap<u32, GroupBucket> = BTreeMap::new();
        let mut waiting_ammo: Vec<(Entity, Vec2, ResourceKind, f32)> = Vec::new();
        let mut reserve_at_home: Vec<(Entity, DroneKind, Vec2, f32)> = Vec::new();
        let mut seeking_fuel: Vec<(Entity, Vec2)> = Vec::new();

        for (
            e,
            f,
            d,
            tf,
            h,
            (p, fl),
            mut c,
            (carried, embarked, carrier_opt, embarked_troops_opt),
            (unlimited_supplies, unlimited_power),
            (marked_decomm, over_cap, bg_mem),
        ) in combat_q.iter_mut()
        {
            if *f != faction {
                continue;
            }
            if embarked {
                // Embarked LCDs travel inside their IFV/APC and do not receive ground move targets
                c.on_frontline = false;
                c.trench = None;
                c.move_target = None;
                continue;
            }
            if marked_decomm
                || over_cap
                || h.is_disabled(&cfg.health)
                || h.is_destroyed()
                || drone_is_offline(p, fl)
                || carried.is_some()
            {
                c.on_frontline = false;
                c.joined_bg_formation = false;
                c.awaiting_apc_pickup = false;
                c.trench = None;
                c.move_target = None;
                continue;
            }
            let pos = tf.translation.truncate();
            // Low-fuel Diesel combat units route to an open FuelingStation bay when one has Diesel
            if !(unlimited_supplies || unlimited_power)
                && d.kind.uses_diesel()
                && !fuel_bay_positions.is_empty()
                && let Some(fuel) = fl
                && (fuel.fraction() <= 0.30 || (c.resupplying && fuel.fraction() < 0.95))
            {
                c.on_frontline = false;
                c.joined_bg_formation = false;
                seeking_fuel.push((e, pos));
                continue;
            }
            // Pre-deployment ammo fetch (design.txt L95)
            if !c.ready_to_deploy {
                if c.ammo >= c.max_ammo * 0.5 {
                    c.ready_to_deploy = true;
                } else {
                    c.on_frontline = false;
                    c.joined_bg_formation = false;
                    c.awaiting_apc_pickup = false;
                    waiting_ammo.push((e, pos, c.ammo_kind, d.kind.stats(&cfg).body_radius));
                    continue;
                }
            }

            // Excess combat units not assigned to any battle group (e.g. units waiting for a
            // Commander to form a new BG, or excess units at max_groups) idle calmly around the Hub.
            if battle_groups.is_some() && bg_mem.is_none() {
                c.on_frontline = false;
                c.joined_bg_formation = false;
                c.awaiting_apc_pickup = false;
                c.trench = None;
                reserve_at_home.push((e, d.kind, pos, d.kind.stats(&cfg).body_radius));
                continue;
            }

            let gid = bg_mem.map(|m| m.group_id).unwrap_or(0);
            let bucket = group_buckets.entry(gid).or_default();
            match d.kind {
                DroneKind::LightCombat => {
                    bucket.lights.push((
                        e,
                        pos,
                        c.trench,
                        c.on_frontline,
                        c.joined_bg_formation,
                        c.squad_id,
                    ));
                }
                DroneKind::Ifv => {
                    let passengers = embarked_troops_opt
                        .map(|et| et.entities().to_vec())
                        .unwrap_or_default();
                    let (assigned_sq, cap) = carrier_opt
                        .map(|tc| (tc.assigned_squad, tc.capacity))
                        .unwrap_or((None, cfg.drones.ifv.troop_capacity.max(8)));
                    bucket.ifvs.push((
                        e,
                        pos,
                        c.on_frontline,
                        c.joined_bg_formation,
                        passengers,
                        assigned_sq,
                        cap,
                    ));
                }
                DroneKind::HeavyCombat => {
                    bucket
                        .heavies
                        .push((e, pos, c.on_frontline, c.joined_bg_formation));
                }
                DroneKind::Artillery => {
                    bucket
                        .artys
                        .push((e, pos, c.on_frontline, c.joined_bg_formation));
                }
                DroneKind::Commander => {
                    c.joined_bg_formation = true;
                    bucket.commander = Some((e, pos, c.on_frontline));
                }
                _ => {}
            }
        }

        // Assign each low-fuel combat unit to a distinct open FuelingStation bay
        if !seeking_fuel.is_empty() {
            seeking_fuel.sort_by_key(|(e, _)| e.index());
            let mut used_bays = vec![false; fuel_bay_positions.len()];
            for (e, pos) in seeking_fuel {
                let best_bay = fuel_bay_positions
                    .iter()
                    .enumerate()
                    .filter(|(idx, _)| !used_bays[*idx])
                    .min_by(|(_, a), (_, b)| pos.distance(**a).total_cmp(&pos.distance(**b)))
                    .or_else(|| {
                        fuel_bay_positions
                            .iter()
                            .enumerate()
                            .min_by(|(_, a), (_, b)| {
                                pos.distance(**a).total_cmp(&pos.distance(**b))
                            })
                    });
                if let Some((idx, &bay_pos)) = best_bay {
                    used_bays[idx] = true;
                    if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                        if pos.distance(bay_pos) <= 8.0 {
                            c.move_target = None;
                        } else {
                            c.move_target = Some(bay_pos);
                        }
                    }
                }
            }
        }

        // Assign each un-armed combat drone its own unique, non-overlapping ring slot around
        // its ammo source (inside service_radius) or around its staging anchor (when no ammo exists).
        if !waiting_ammo.is_empty() {
            waiting_ammo.sort_by_key(|(e, _, _, _)| e.index());
            let mut slot_index_by_anchor: std::collections::HashMap<(i32, i32), usize> =
                std::collections::HashMap::new();

            for (e, pos, ammo_kind, body_r) in waiting_ammo {
                let live_source = ammo_sources
                    .iter()
                    .filter(|(_, ak)| *ak == ammo_kind)
                    .min_by(|a, b| pos.distance(a.0).total_cmp(&pos.distance(b.0)))
                    .map(|(p, _)| *p);

                let (anchor, has_ammo) = if let Some(sp) = live_source {
                    (sp, true)
                } else if let Some(&dp) = depot_positions
                    .iter()
                    .min_by(|a, b| pos.distance(**a).total_cmp(&pos.distance(**b)))
                {
                    (dp, false)
                } else {
                    (hub_pos, false)
                };

                let key = (
                    (anchor.x / 20.0).round() as i32,
                    (anchor.y / 20.0).round() as i32,
                );
                let idx = *slot_index_by_anchor.entry(key).or_insert(0);
                *slot_index_by_anchor.get_mut(&key).unwrap() += 1;

                // Concentric rings around the anchor:
                // - When ammo is present: ring 0 sits at r=72 (inside service_radius=95, outside building)
                // - When no ammo exists: calm spaced staging rings starting at r=110 with wide spacing
                let base_r = if has_ammo { 72.0 } else { 112.0 };
                let ring_step = 38.0;
                let (ring, pos_in_ring, ring_cap) = concentric_ring_slot(idx, 10, 6);
                let r = base_r + ring as f32 * ring_step;
                let angle = (pos_in_ring as f32 / ring_cap as f32) * std::f32::consts::TAU
                    + ring as f32 * 0.35;
                let raw_slot =
                    clamp_to_map(anchor + Vec2::from_angle(angle) * r, &cfg, body_r + 12.0);
                let slot = nav.nearest_clear_point(raw_slot, body_r, Some(pos));

                if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                    // Once settled near our unique staging slot, clear move_target so we idle calmly!
                    if pos.distance(slot) <= 14.0 {
                        c.move_target = None;
                    } else {
                        c.move_target = Some(slot);
                    }
                }
            }
        }

        // Stage unassigned reserve combat units (excess Light/IFV/Heavy/Artillery waiting for a
        // new battle group or an open slot) neatly in rows grouped by unit type inside their
        // faction's dedicated unobstructed Reserve sector (falling back to Hub rings only if no
        // open reserve sector exists).
        if !reserve_at_home.is_empty() {
            if let Some(res_cell) = battle_groups
                .as_deref()
                .and_then(|bgs| bgs.reserve_sector(faction))
            {
                let pos_by_entity: std::collections::HashMap<Entity, Vec2> =
                    reserve_at_home.iter().map(|&(e, _, p, _)| (e, p)).collect();
                let slots = compute_reserve_sector_slots(
                    res_cell,
                    front.normalized_front_dir(),
                    &reserve_at_home,
                    nav,
                    &cfg,
                );
                for (e, slot) in slots {
                    let pos = pos_by_entity.get(&e).copied().unwrap_or(slot);
                    if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                        if pos.distance(slot) <= 10.0 {
                            c.move_target = None;
                        } else {
                            c.move_target = Some(slot);
                        }
                    }
                }
            } else {
                reserve_at_home.sort_by_key(|(e, _, _, _)| e.index());
                for (idx, (e, _, pos, body_r)) in reserve_at_home.into_iter().enumerate() {
                    let (ring, pos_in_ring, ring_cap) = concentric_ring_slot(idx, 10, 6);
                    let r = 120.0 + ring as f32 * 44.0;
                    let angle = (pos_in_ring as f32 / ring_cap as f32) * std::f32::consts::TAU
                        + ring as f32 * 0.35;
                    let raw_slot =
                        clamp_to_map(hub_pos + Vec2::from_angle(angle) * r, &cfg, body_r + 12.0);
                    let slot = nav.nearest_clear_point(raw_slot, body_r, Some(pos));
                    if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                        if pos.distance(slot) <= 14.0 {
                            c.move_target = None;
                        } else {
                            c.move_target = Some(slot);
                        }
                    }
                }
            }
        }

        // Per-Battle-Group deployment:
        // Each group deploys according to its own `MovementStance` and assigned Hold/Retreat
        // sector lines (falling back to a default Hub defensive line when no Hold line is set,
        // or staging back at the Hub when retreating without a Retreat line).
        if !group_buckets.is_empty() {
            let fwd = front.normalized_front_dir();
            let light_r = cfg.drones.light_combat.body_radius;
            let ifv_r = cfg.drones.ifv.body_radius;
            let ifv_offset = -cfg.territory.ifv_offset_behind;
            let heavy_r = cfg.drones.heavy_combat.body_radius;
            let heavy_offset = -cfg.territory.heavy_offset_behind;
            let arty_r = cfg.drones.artillery.body_radius;
            let cmdr_r = cfg.drones.commander.body_radius;
            let arty_range = cfg.weapons.heavy_cannon.range;
            let desired_behind = cfg.territory.artillery_offset_behind.min(arty_range * 0.58);
            let target_beyond = (arty_range - desired_behind) * 0.55;
            const RALLY_TO_COMMANDER_DIST: f32 = 175.0;

            let trench_list: Vec<(Entity, Vec2, usize)> = trenches_q
                .iter()
                .filter(|(_, f, b, _, _)| **f == faction && b.kind == BuildingKind::Trench)
                .map(|(e, _, _, tf, ts)| (e, tf.translation.truncate(), ts.occupants.len()))
                .collect();
            let mut trench_counts: std::collections::HashMap<Entity, usize> =
                trench_list.iter().map(|&(e, _, c)| (e, c)).collect();
            let max_occ = cfg.buildings.trench.max_occupancy.max(1);

            let faction_hold_front = battle_groups.as_deref().and_then(|bgs| {
                bgs.build_faction_hold_front_with_nav(faction, enemy_hub_pos, fwd, Some(nav), &cfg)
            });

            for (gid, bucket) in group_buckets {
                let mut grp_lights = bucket.lights;
                let mut grp_ifvs = bucket.ifvs;
                let mut grp_heavies = bucket.heavies;
                let mut grp_artys = bucket.artys;
                let grp_commander = bucket.commander;
                let group_opt = battle_groups
                    .as_deref()
                    .and_then(|bgs| bgs.group(faction, gid));
                let stance = group_opt.map(|g| g.stance).unwrap_or(MovementStance::Hold);
                let active_cells: &[(usize, usize)] = match (stance, group_opt) {
                    (MovementStance::Retreat, Some(g)) if g.has_retreat_sector_line() => {
                        g.retreat_sector_line.as_slice()
                    }
                    (MovementStance::Hold, Some(g)) if g.has_hold_sector_line() => {
                        g.hold_sector_line.as_slice()
                    }
                    _ => &[],
                };
                let is_hostile = |p: Vec2| {
                    faction_hold_front
                        .as_ref()
                        .is_some_and(|hf| hf.is_beyond(p))
                };
                let light_sector_pad = light_r + 8.0;
                let ifv_sector_pad = ifv_r + 10.0;
                let heavy_sector_pad = heavy_r + 10.0;
                let arty_sector_pad = arty_r + 10.0;
                let cmdr_sector_pad = cmdr_r + 12.0;
                let is_forbidden_light = |p: Vec2| {
                    is_hostile(p)
                        || !point_inside_sector_line(p, active_cells, light_sector_pad, &cfg)
                };
                let is_forbidden_ifv = |p: Vec2| {
                    is_hostile(p)
                        || !point_inside_sector_line(p, active_cells, ifv_sector_pad, &cfg)
                };
                let is_forbidden_heavy = |p: Vec2| {
                    is_hostile(p)
                        || !point_inside_sector_line(p, active_cells, heavy_sector_pad, &cfg)
                };
                let is_forbidden_arty = |p: Vec2| {
                    is_hostile(p)
                        || !point_inside_sector_line(p, active_cells, arty_sector_pad, &cfg)
                };

                // Headless BG (Commander destroyed, or replacement Commander still en route to the
                // sector): surviving members hold in place and defend themselves while the
                // replacement Commander routes directly into the BG's sector.
                let awaiting_cmdr = group_opt.is_some_and(|g| g.awaiting_commander_arrival);
                let headless_no_cmdr =
                    group_opt.is_some_and(|g| g.had_commander) && grp_commander.is_none();
                if awaiting_cmdr || headless_no_cmdr {
                    let mut sum_pos = Vec2::ZERO;
                    let mut cnt = 0usize;
                    for (e, pos, _, _, _, _) in &grp_lights {
                        sum_pos += *pos;
                        cnt += 1;
                        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(*e) {
                            c.move_target = None;
                        }
                    }
                    for (e, pos, _, _, passengers, _, _) in &grp_ifvs {
                        sum_pos += *pos;
                        cnt += 1;
                        if !passengers.is_empty() {
                            dismount_ifv_passengers(
                                &mut commands,
                                *e,
                                *pos,
                                fwd,
                                passengers,
                                nav,
                                &is_hostile,
                                &cfg,
                                &mut combat_q,
                            );
                        }
                        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(*e) {
                            c.move_target = None;
                        }
                    }
                    for (e, pos, _, _) in &grp_heavies {
                        sum_pos += *pos;
                        cnt += 1;
                        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(*e) {
                            c.move_target = None;
                        }
                    }
                    for (e, pos, _, _) in &grp_artys {
                        sum_pos += *pos;
                        cnt += 1;
                        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(*e) {
                            c.move_target = None;
                        }
                    }
                    if let Some((ce, cpos, _)) = grp_commander {
                        let replace_dest = if !active_cells.is_empty()
                            && let Some(bgs) = battle_groups.as_deref()
                            && let Some(res) = bgs.resolve_group_line_with_nav(
                                faction,
                                gid,
                                stance == MovementStance::Retreat,
                                enemy_hub_pos,
                                fwd,
                                Some(nav),
                                &cfg,
                            ) {
                            let (lspans, pulled) = resolve_effective_spans(
                                &res.points,
                                &res,
                                active_cells,
                                Some(hub_pos),
                                nav,
                                light_r,
                                &is_hostile,
                                24.0,
                                &cfg,
                            );
                            let bank_anchor = lspans
                                .iter()
                                .max_by(|a, b| a.length.total_cmp(&b.length))
                                .map(|s| s.sample_at(s.length * 0.5).0)
                                .unwrap_or(hub_pos);
                            compute_commander_dest(
                                &res,
                                active_cells,
                                &lspans,
                                pulled,
                                bank_anchor,
                                desired_behind + cfg.territory.commander_behind_artillery,
                                0.5,
                                cmdr_r,
                                nav,
                                &is_hostile,
                                true,
                                &cfg,
                            )
                        } else if cnt > 0 {
                            let centroid = sum_pos / cnt as f32;
                            nav.nearest_clear_point_filtered(
                                clamp_to_map(centroid, &cfg, cmdr_r + 12.0),
                                cmdr_r,
                                Some(cpos),
                                &is_hostile,
                            )
                        } else {
                            nav.nearest_clear_point(hub_pos, cmdr_r, Some(cpos))
                        };
                        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(ce) {
                            c.on_frontline = false;
                            if cpos.distance(replace_dest) <= 14.0 {
                                c.move_target = None;
                            } else {
                                c.move_target = Some(replace_dest);
                            }
                        }
                    }
                    continue;
                }

                // Retreating with no custom Retreat sector line -> fall back calmly to home Hub
                // (anchored on the Commander when present so the BG retreats as a group).
                if stance == MovementStance::Retreat
                    && group_opt.is_none_or(|g| !g.has_retreat_sector_line())
                {
                    if let Some((ce, cpos, _)) = grp_commander {
                        let cmdr_hub_slot = nav.nearest_clear_point(
                            clamp_to_map(hub_pos + Vec2::new(100.0, 0.0), &cfg, cmdr_r + 12.0),
                            cmdr_r,
                            Some(cpos),
                        );
                        if cpos.distance(cmdr_hub_slot) > 200.0 {
                            // Partition joined vs unjoined reinforcements; unjoined rally to Commander
                            let mut joined_l = Vec::new();
                            let mut joined_ifv = Vec::new();
                            let mut joined_h = Vec::new();
                            let mut joined_a = Vec::new();
                            let mut rallying = Vec::new();
                            for (e, pos, cur_trench, _, joined, sq) in grp_lights {
                                if let Some(old_te) = cur_trench
                                    && let Ok((_, _, _, _, mut ts)) = trenches_q.get_mut(old_te)
                                {
                                    ts.occupants.retain(|&u| u != e);
                                }
                                if joined || pos.distance(cpos) <= RALLY_TO_COMMANDER_DIST {
                                    if !joined
                                        && let Ok((_, _, _, _, _, _, mut c, _, _, _)) =
                                            combat_q.get_mut(e)
                                    {
                                        c.joined_bg_formation = true;
                                        c.awaiting_apc_pickup = false;
                                    }
                                    joined_l.push((e, pos, sq));
                                } else {
                                    rallying.push((e, pos, light_r));
                                }
                            }
                            for (e, pos, _, joined, passengers, assigned_sq, cap) in grp_ifvs {
                                if joined || pos.distance(cpos) <= RALLY_TO_COMMANDER_DIST {
                                    if !joined
                                        && let Ok((_, _, _, _, _, _, mut c, _, _, _)) =
                                            combat_q.get_mut(e)
                                    {
                                        c.joined_bg_formation = true;
                                    }
                                    joined_ifv.push((e, pos, passengers, assigned_sq, cap));
                                } else {
                                    rallying.push((e, pos, ifv_r));
                                }
                            }
                            for (e, pos, _, joined) in grp_heavies {
                                if joined || pos.distance(cpos) <= RALLY_TO_COMMANDER_DIST {
                                    if !joined
                                        && let Ok((_, _, _, _, _, _, mut c, _, _, _)) =
                                            combat_q.get_mut(e)
                                    {
                                        c.joined_bg_formation = true;
                                    }
                                    joined_h.push((e, pos));
                                } else {
                                    rallying.push((e, pos, heavy_r));
                                }
                            }
                            for (e, pos, _, joined) in grp_artys {
                                if joined || pos.distance(cpos) <= RALLY_TO_COMMANDER_DIST {
                                    if !joined
                                        && let Ok((_, _, _, _, _, _, mut c, _, _, _)) =
                                            combat_q.get_mut(e)
                                    {
                                        c.joined_bg_formation = true;
                                    }
                                    joined_a.push((e, pos));
                                } else {
                                    rallying.push((e, pos, arty_r));
                                }
                            }
                            assign_rally_to_commander(
                                &mut rallying,
                                cpos,
                                nav,
                                &is_hostile,
                                &cfg,
                                &mut combat_q,
                            );
                            let hub_cell = [sector_cell_for_pos(hub_pos, &cfg)];
                            let was_col = group_opt.is_some_and(|g| g.in_column_march);
                            let was_mounting = group_opt.is_some_and(|g| g.mounting_for_column);
                            let prev_mount_wait = group_opt.map_or(0.0, |g| g.mount_wait_timer);
                            let prev_form_mult =
                                group_opt.map_or(1.0, |g| g.commander_formation_mult);
                            let use_col = should_use_column_march(
                                was_col || was_mounting,
                                cpos,
                                &hub_cell,
                                &cfg,
                            );
                            if use_col {
                                if !was_col
                                    && run_pre_column_ifv_mounting(
                                        &mut commands,
                                        ce,
                                        cpos,
                                        dt,
                                        prev_mount_wait,
                                        &mut joined_l,
                                        &mut joined_ifv,
                                        &joined_h,
                                        &joined_a,
                                        light_r,
                                        ifv_r,
                                        &mut combat_q,
                                    )
                                {
                                    transit_updates.push(BgTransitUpdate {
                                        faction,
                                        gid,
                                        in_column_march: false,
                                        mounting_for_column: true,
                                        mount_wait_timer: prev_mount_wait + dt,
                                        commander_formation_mult: 0.0,
                                        column_heading: None,
                                        column_slot_order: None,
                                    });
                                    continue;
                                }
                                if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(ce)
                                {
                                    c.on_frontline = false;
                                    c.move_target = Some(cmdr_hub_slot);
                                }
                                let raw_fwd = column_heading_from_path(
                                    cpos,
                                    cmdr_hub_slot,
                                    cmdr_nav_q.get(ce).ok(),
                                    fwd,
                                );
                                let col_fwd = smooth_column_heading(
                                    group_opt.and_then(|g| g.column_heading),
                                    raw_fwd,
                                );
                                let existing_order = group_opt
                                    .map(|g| g.column_slot_order.as_slice())
                                    .unwrap_or(&[]);
                                let mut col_ifvs: Vec<(Entity, Vec2)> =
                                    joined_ifv.iter().map(|&(e, p, ..)| (e, p)).collect();
                                let (form_mult, new_order) = assign_anchored_column_formation(
                                    cpos,
                                    cmdr_hub_slot,
                                    col_fwd,
                                    desired_behind,
                                    prev_form_mult,
                                    existing_order,
                                    &mut joined_l,
                                    &mut col_ifvs,
                                    &mut joined_h,
                                    &mut joined_a,
                                    light_r,
                                    ifv_r,
                                    heavy_r,
                                    arty_r,
                                    nav,
                                    &is_hostile,
                                    &cfg,
                                    &mut combat_q,
                                );
                                transit_updates.push(BgTransitUpdate {
                                    faction,
                                    gid,
                                    in_column_march: true,
                                    mounting_for_column: false,
                                    mount_wait_timer: 0.0,
                                    commander_formation_mult: form_mult,
                                    column_heading: Some(col_fwd),
                                    column_slot_order: Some(new_order),
                                });
                            } else {
                                for (ie, ipos, passengers, _, _) in &joined_ifv {
                                    if !passengers.is_empty() {
                                        dismount_ifv_passengers(
                                            &mut commands,
                                            *ie,
                                            *ipos,
                                            fwd,
                                            passengers,
                                            nav,
                                            &is_hostile,
                                            &cfg,
                                            &mut combat_q,
                                        );
                                    }
                                }
                                if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(ce)
                                {
                                    c.on_frontline = false;
                                    c.move_target = Some(cmdr_hub_slot);
                                }
                                let mut tr_ifvs: Vec<(Entity, Vec2)> =
                                    joined_ifv.iter().map(|&(e, p, ..)| (e, p)).collect();
                                let form_mult = assign_anchored_transit_formation(
                                    cpos,
                                    cmdr_hub_slot,
                                    fwd,
                                    360.0,
                                    desired_behind,
                                    prev_form_mult,
                                    &mut joined_l,
                                    &mut tr_ifvs,
                                    &mut joined_h,
                                    &mut joined_a,
                                    light_r,
                                    ifv_r,
                                    heavy_r,
                                    arty_r,
                                    nav,
                                    &is_hostile,
                                    &cfg,
                                    &mut combat_q,
                                );
                                transit_updates.push(BgTransitUpdate {
                                    faction,
                                    gid,
                                    in_column_march: false,
                                    mounting_for_column: false,
                                    mount_wait_timer: 0.0,
                                    commander_formation_mult: form_mult,
                                    column_heading: None,
                                    column_slot_order: Some(Vec::new()),
                                });
                            }
                            continue;
                        } else {
                            transit_updates.push(BgTransitUpdate {
                                faction,
                                gid,
                                in_column_march: false,
                                mounting_for_column: false,
                                mount_wait_timer: 0.0,
                                commander_formation_mult: 1.0,
                                column_heading: None,
                                column_slot_order: Some(Vec::new()),
                            });
                        }
                    }

                    let mut hub_retreat: Vec<(Entity, Vec2, f32)> = Vec::with_capacity(
                        grp_lights.len() + grp_ifvs.len() + grp_heavies.len() + grp_artys.len() + 1,
                    );
                    if let Some((ce, cpos, _)) = grp_commander {
                        hub_retreat.push((ce, cpos, cmdr_r));
                    }
                    for (e, pos, cur_trench, _, _, _) in grp_lights {
                        if let Some(old_te) = cur_trench
                            && let Ok((_, _, _, _, mut ts)) = trenches_q.get_mut(old_te)
                        {
                            ts.occupants.retain(|&u| u != e);
                        }
                        hub_retreat.push((e, pos, light_r));
                    }
                    for (e, pos, _, _, passengers, _, _) in grp_ifvs {
                        if !passengers.is_empty() {
                            dismount_ifv_passengers(
                                &mut commands,
                                e,
                                pos,
                                fwd,
                                &passengers,
                                nav,
                                &is_hostile,
                                &cfg,
                                &mut combat_q,
                            );
                        }
                        hub_retreat.push((e, pos, ifv_r));
                    }
                    for (e, pos, _, _) in grp_heavies {
                        hub_retreat.push((e, pos, heavy_r));
                    }
                    for (e, pos, _, _) in grp_artys {
                        hub_retreat.push((e, pos, arty_r));
                    }
                    hub_retreat.sort_by_key(|(e, _, _)| e.index());
                    for (idx, (e, pos, body_r)) in hub_retreat.into_iter().enumerate() {
                        let (ring, pos_in_ring, ring_cap) = concentric_ring_slot(idx, 10, 6);
                        let r = 100.0 + ring as f32 * 38.0;
                        let angle = (pos_in_ring as f32 / ring_cap as f32) * std::f32::consts::TAU
                            + ring as f32 * 0.35;
                        let raw_slot = clamp_to_map(
                            hub_pos + Vec2::from_angle(angle) * r,
                            &cfg,
                            body_r + 12.0,
                        );
                        let slot = nav.nearest_clear_point(raw_slot, body_r, Some(pos));
                        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                            c.on_frontline = false;
                            c.trench = None;
                            if pos.distance(slot) <= 14.0 {
                                c.move_target = None;
                            } else {
                                c.move_target = Some(slot);
                            }
                        }
                    }
                    continue;
                }

                let join_thresh = if active_cells.is_empty() {
                    FRONTLINE_JOIN_DIST
                } else {
                    45.0
                };

                let fac_layout_ver = battle_groups
                    .as_deref()
                    .map(|bgs| bgs.faction_layout_version(faction))
                    .unwrap_or(0);
                let geo_key = BgFormationKey {
                    faction,
                    gid,
                    layout_version: fac_layout_ver,
                    nav_version: nav.version,
                    stance,
                    has_active_cells: !active_cells.is_empty(),
                    hub_q: (hub_pos.x.round() as i32, hub_pos.y.round() as i32),
                    enemy_hub_q: enemy_hub_pos.map(|p| (p.x.round() as i32, p.y.round() as i32)),
                };

                let cache_hit = slot_cache
                    .entries
                    .get(&(faction, gid))
                    .is_some_and(|e| e.key == geo_key);
                if !cache_hit {
                    let active_res = match (stance, group_opt, battle_groups.as_deref()) {
                        (MovementStance::Retreat, Some(g), Some(bgs))
                            if g.has_retreat_sector_line() =>
                        {
                            let Some(res) = bgs.resolve_group_line_with_nav(
                                faction,
                                gid,
                                true,
                                enemy_hub_pos,
                                fwd,
                                Some(nav),
                                &cfg,
                            ) else {
                                continue;
                            };
                            res
                        }
                        (MovementStance::Hold, Some(g), Some(bgs)) if g.has_hold_sector_line() => {
                            let Some(res) = bgs.resolve_group_line_with_nav(
                                faction,
                                gid,
                                false,
                                enemy_hub_pos,
                                fwd,
                                Some(nav),
                                &cfg,
                            ) else {
                                continue;
                            };
                            res
                        }
                        _ => BattleGroupsState::default_hub_defensive_line(hub_pos, fwd, &cfg),
                    };
                    let (light_spans, used_pullback) = resolve_effective_spans(
                        &active_res.points,
                        &active_res,
                        active_cells,
                        Some(hub_pos),
                        nav,
                        light_r,
                        &is_hostile,
                        24.0,
                        &cfg,
                    );
                    slot_cache.entries.insert(
                        (faction, gid),
                        CachedBgFormation {
                            key: geo_key,
                            active_res,
                            light_spans,
                            used_pullback,
                            light_ranks_n: 0,
                            light_ranks: Vec::new(),
                            ifv_extra_back_q: i32::MIN,
                            ifv_poly: Vec::new(),
                            ifv_spans: Vec::new(),
                            ifv_slots_n: 0,
                            ifv_rank_count: 0,
                            ifv_slots: Vec::new(),
                            ifv_slot_ts: Vec::new(),
                            heavy_extra_back_q: i32::MIN,
                            heavy_poly: Vec::new(),
                            heavy_spans: Vec::new(),
                            heavy_slots_n: 0,
                            heavy_rank_count: 0,
                            heavy_slots: Vec::new(),
                            heavy_slot_ts: Vec::new(),
                            arty_extra_back_q: i32::MIN,
                            arty_poly: Vec::new(),
                            aim_poly: Vec::new(),
                            arty_spans: Vec::new(),
                            arty_slots_n: 0,
                            arty_slots: Vec::new(),
                            arty_slot_ts: Vec::new(),
                        },
                    );
                }

                let cached = slot_cache.entries.get_mut(&(faction, gid)).unwrap();
                let mut extra_light_rank_back = 0.0_f32;
                let light_bank_anchor = cached
                    .light_spans
                    .iter()
                    .max_by(|a, b| a.length.total_cmp(&b.length))
                    .map(|s| s.sample_at(s.length * 0.5).0)
                    .unwrap_or(hub_pos);
                let sector_sz = sector_cell_size(&cfg);
                let dest_mid_for_depth =
                    sample_polyline_centered_slots(&cached.active_res.points, 1)
                        .into_iter()
                        .next()
                        .unwrap_or(light_bank_anchor);
                let dest_norm_for_depth = cached.active_res.nearest_normal(dest_mid_for_depth);
                let half_rear_extent = (dest_norm_for_depth.x.abs() * sector_sz.x
                    + dest_norm_for_depth.y.abs() * sector_sz.y)
                    * 0.5;
                let max_rear_depth = if active_cells.is_empty() {
                    f32::INFINITY
                } else {
                    (half_rear_extent - cmdr_sector_pad).max(60.0)
                };

                // Commander-anchored rally & group transit:
                // - Newly deployed unjoined units rally to the Commander's current location (NOT
                //   directly to the Hold line) until within RALLY_TO_COMMANDER_DIST.
                // - While the Commander is in transit toward its rear-anchor slot, joined units
                //   march as a cohesive group anchored relative to the Commander's live position.
                if let Some((ce, cpos, _)) = grp_commander {
                    let cmdr_in_active_sector = !active_cells.is_empty()
                        && active_cells.contains(&sector_cell_for_pos(cpos, &cfg));
                    let mut rallying: Vec<(Entity, Vec2, f32)> = Vec::new();

                    let mut joined_lights = Vec::with_capacity(grp_lights.len());
                    let mut apc_staging_lights: Vec<(Entity, Vec2)> = Vec::new();
                    for (e, pos, cur_trench, was_on_fl, joined, sq) in grp_lights {
                        let same_active_sector = cmdr_in_active_sector
                            && active_cells.contains(&sector_cell_for_pos(pos, &cfg));
                        if joined
                            || pos.distance(cpos) <= RALLY_TO_COMMANDER_DIST
                            || same_active_sector
                        {
                            if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                                if !joined {
                                    c.joined_bg_formation = true;
                                }
                                c.awaiting_apc_pickup = false;
                            }
                            joined_lights.push((e, pos, cur_trench, was_on_fl, true, sq));
                        } else {
                            if let Some(old_te) = cur_trench
                                && let Ok((_, _, _, _, mut ts)) = trenches_q.get_mut(old_te)
                            {
                                ts.occupants.retain(|&u| u != e);
                            }
                            // Share exact same sector-distance threshold (`bg_column_min_sectors`)
                            // as column march: newly deployed LCDs whose BG (anchored by Commander)
                            // is beyond column-march sector distance request APC ferry pickup
                            // instead of walking across the map on foot.
                            let cmdr_cell = sector_cell_for_pos(cpos, &cfg);
                            let needs_apc = exceeds_column_sector_distance(
                                pos,
                                std::slice::from_ref(&cmdr_cell),
                                Some(cpos),
                                &cfg,
                            );
                            if needs_apc {
                                if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e)
                                {
                                    c.on_frontline = false;
                                    c.trench = None;
                                    c.awaiting_apc_pickup = true;
                                }
                                apc_staging_lights.push((e, pos));
                            } else {
                                if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e)
                                {
                                    c.awaiting_apc_pickup = false;
                                }
                                rallying.push((e, pos, light_r));
                            }
                        }
                    }
                    grp_lights = joined_lights;

                    // Stage LCDs awaiting APC pickup: walk to an active `ApcLoading` APC for
                    // this BG if one is nearby, otherwise stage calmly in a ring near Hub.
                    if !apc_staging_lights.is_empty() {
                        apc_staging_lights.sort_by_key(|(e, _)| e.index());
                        let bg_apcs = loading_apcs_by_bg.get(&gid);
                        for (idx, (e, pos)) in apc_staging_lights.into_iter().enumerate() {
                            let target_pos = if let Some(apcs) = bg_apcs
                                && let Some(&nearest_apc) = apcs.iter().min_by(|a, b| {
                                    a.distance_squared(pos).total_cmp(&b.distance_squared(pos))
                                })
                                && nearest_apc.distance(pos) <= 950.0
                            {
                                Some(nearest_apc)
                            } else {
                                let (ring, pos_in_ring, ring_cap) = concentric_ring_slot(idx, 8, 6);
                                let r = 105.0 + ring as f32 * 34.0;
                                let angle = (pos_in_ring as f32 / ring_cap as f32)
                                    * std::f32::consts::TAU
                                    + ring as f32 * 0.35;
                                let raw = clamp_to_map(
                                    hub_pos + Vec2::from_angle(angle) * r,
                                    &cfg,
                                    light_r + 12.0,
                                );
                                let slot = nav.nearest_clear_point(raw, light_r, Some(pos));
                                if pos.distance(slot) <= 22.0 {
                                    None
                                } else {
                                    Some(slot)
                                }
                            };
                            if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                                c.move_target = target_pos;
                            }
                        }
                    }

                    let mut joined_ifvs = Vec::with_capacity(grp_ifvs.len());
                    for (e, pos, was_on_fl, joined, passengers, assigned_sq, cap) in grp_ifvs {
                        let same_active_sector = cmdr_in_active_sector
                            && active_cells.contains(&sector_cell_for_pos(pos, &cfg));
                        if joined
                            || pos.distance(cpos) <= RALLY_TO_COMMANDER_DIST
                            || same_active_sector
                        {
                            if !joined
                                && let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e)
                            {
                                c.joined_bg_formation = true;
                            }
                            joined_ifvs.push((
                                e,
                                pos,
                                was_on_fl,
                                true,
                                passengers,
                                assigned_sq,
                                cap,
                            ));
                        } else {
                            rallying.push((e, pos, ifv_r));
                        }
                    }
                    grp_ifvs = joined_ifvs;

                    let mut joined_heavies = Vec::with_capacity(grp_heavies.len());
                    for (e, pos, was_on_fl, joined) in grp_heavies {
                        let same_active_sector = cmdr_in_active_sector
                            && active_cells.contains(&sector_cell_for_pos(pos, &cfg));
                        if joined
                            || pos.distance(cpos) <= RALLY_TO_COMMANDER_DIST
                            || same_active_sector
                        {
                            if !joined
                                && let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e)
                            {
                                c.joined_bg_formation = true;
                            }
                            joined_heavies.push((e, pos, was_on_fl, true));
                        } else {
                            rallying.push((e, pos, heavy_r));
                        }
                    }
                    grp_heavies = joined_heavies;

                    let mut joined_artys = Vec::with_capacity(grp_artys.len());
                    for (e, pos, was_on_fl, joined) in grp_artys {
                        let same_active_sector = cmdr_in_active_sector
                            && active_cells.contains(&sector_cell_for_pos(pos, &cfg));
                        if joined
                            || pos.distance(cpos) <= RALLY_TO_COMMANDER_DIST
                            || same_active_sector
                        {
                            if !joined
                                && let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e)
                            {
                                c.joined_bg_formation = true;
                            }
                            joined_artys.push((e, pos, was_on_fl, true));
                        } else {
                            rallying.push((e, pos, arty_r));
                        }
                    }
                    grp_artys = joined_artys;

                    assign_rally_to_commander(
                        &mut rallying,
                        cpos,
                        nav,
                        &is_hostile,
                        &cfg,
                        &mut combat_q,
                    );

                    let dest_line_len: f32 = cached
                        .active_res
                        .points
                        .windows(2)
                        .map(|w| w[0].distance(w[1]))
                        .sum();
                    let transit_span_width = dest_line_len.clamp(240.0, 520.0);
                    let dest_mid = sample_polyline_centered_slots(&cached.active_res.points, 1)
                        .into_iter()
                        .next()
                        .unwrap_or(light_bank_anchor);
                    let dest_form_fwd = cached.active_res.nearest_normal(dest_mid);
                    let est_light_ranks = if !cached.light_ranks.is_empty() {
                        cached.light_ranks.len()
                    } else {
                        balanced_transit_rank_count(
                            grp_lights.len(),
                            transit_span_width,
                            (light_r * 3.4).max(36.0),
                        )
                    };
                    let est_heavy_ranks = if cached.heavy_rank_count > 0 {
                        cached.heavy_rank_count
                    } else {
                        balanced_transit_rank_count(
                            grp_heavies.len(),
                            transit_span_width,
                            (heavy_r * 3.4).max(52.0),
                        )
                    };
                    let est_extra_light = est_light_ranks.saturating_sub(1) as f32 * 48.0;
                    let est_extra_heavy = est_heavy_ranks.saturating_sub(1) as f32 * 56.0;
                    let est_cmdr_behind = (desired_behind
                        + est_extra_light
                        + est_extra_heavy
                        + cfg.territory.commander_behind_artillery)
                        .min(max_rear_depth);
                    let est_cmdr_dest = compute_commander_dest(
                        &cached.active_res,
                        active_cells,
                        &cached.light_spans,
                        cached.used_pullback,
                        light_bank_anchor,
                        est_cmdr_behind,
                        0.5,
                        cmdr_r,
                        nav,
                        &is_hostile,
                        true,
                        &cfg,
                    );
                    let cmdr_at_deploy =
                        cmdr_in_active_sector || cpos.distance(est_cmdr_dest) <= 190.0;
                    if !cmdr_at_deploy {
                        let was_col = group_opt.is_some_and(|g| g.in_column_march);
                        let was_mounting = group_opt.is_some_and(|g| g.mounting_for_column);
                        let prev_mount_wait = group_opt.map_or(0.0, |g| g.mount_wait_timer);
                        let prev_form_mult = group_opt.map_or(1.0, |g| g.commander_formation_mult);
                        let use_col = should_use_column_march(
                            was_col || was_mounting,
                            cpos,
                            active_cells,
                            &cfg,
                        );
                        let mut transit_l: Vec<(Entity, Vec2, Option<u8>)> =
                            Vec::with_capacity(grp_lights.len());
                        for (e, pos, cur_trench, _, _, sq) in grp_lights {
                            if let Some(old_te) = cur_trench
                                && let Ok((_, _, _, _, mut ts)) = trenches_q.get_mut(old_te)
                            {
                                ts.occupants.retain(|&u| u != e);
                            }
                            transit_l.push((e, pos, sq));
                        }
                        let mut transit_ifv: Vec<TransitIfvEntry> = grp_ifvs
                            .into_iter()
                            .map(|(e, p, _, _, pass, sq, cap)| (e, p, pass, sq, cap))
                            .collect();
                        let mut transit_h: Vec<(Entity, Vec2)> =
                            grp_heavies.into_iter().map(|(e, p, _, _)| (e, p)).collect();
                        let mut transit_a: Vec<(Entity, Vec2)> =
                            grp_artys.into_iter().map(|(e, p, _, _)| (e, p)).collect();
                        if use_col {
                            if !was_col
                                && run_pre_column_ifv_mounting(
                                    &mut commands,
                                    ce,
                                    cpos,
                                    dt,
                                    prev_mount_wait,
                                    &mut transit_l,
                                    &mut transit_ifv,
                                    &transit_h,
                                    &transit_a,
                                    light_r,
                                    ifv_r,
                                    &mut combat_q,
                                )
                            {
                                transit_updates.push(BgTransitUpdate {
                                    faction,
                                    gid,
                                    in_column_march: false,
                                    mounting_for_column: true,
                                    mount_wait_timer: prev_mount_wait + dt,
                                    commander_formation_mult: 0.0,
                                    column_heading: None,
                                    column_slot_order: None,
                                });
                                continue;
                            }
                            if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(ce) {
                                c.on_frontline = false;
                                c.move_target = Some(est_cmdr_dest);
                            }
                            let raw_fwd = column_heading_from_path(
                                cpos,
                                est_cmdr_dest,
                                cmdr_nav_q.get(ce).ok(),
                                dest_form_fwd,
                            );
                            let col_fwd = smooth_column_heading(
                                group_opt.and_then(|g| g.column_heading),
                                raw_fwd,
                            );
                            let existing_order = group_opt
                                .map(|g| g.column_slot_order.as_slice())
                                .unwrap_or(&[]);
                            let mut col_ifvs: Vec<(Entity, Vec2)> =
                                transit_ifv.iter().map(|&(e, p, ..)| (e, p)).collect();
                            let (form_mult, new_order) = assign_anchored_column_formation(
                                cpos,
                                est_cmdr_dest,
                                col_fwd,
                                desired_behind,
                                prev_form_mult,
                                existing_order,
                                &mut transit_l,
                                &mut col_ifvs,
                                &mut transit_h,
                                &mut transit_a,
                                light_r,
                                ifv_r,
                                heavy_r,
                                arty_r,
                                nav,
                                &is_hostile,
                                &cfg,
                                &mut combat_q,
                            );
                            transit_updates.push(BgTransitUpdate {
                                faction,
                                gid,
                                in_column_march: true,
                                mounting_for_column: false,
                                mount_wait_timer: 0.0,
                                commander_formation_mult: form_mult,
                                column_heading: Some(col_fwd),
                                column_slot_order: Some(new_order),
                            });
                        } else {
                            // Wide/standard transit (short moves or penultimate sector transition):
                            // LCDs do NOT ride in IFVs; dismount any embarked squads immediately!
                            for (ie, ipos, passengers, _, _) in &transit_ifv {
                                if !passengers.is_empty() {
                                    dismount_ifv_passengers(
                                        &mut commands,
                                        *ie,
                                        *ipos,
                                        dest_form_fwd,
                                        passengers,
                                        nav,
                                        &is_hostile,
                                        &cfg,
                                        &mut combat_q,
                                    );
                                }
                            }
                            if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(ce) {
                                c.on_frontline = false;
                                c.move_target = Some(est_cmdr_dest);
                            }
                            let mut tr_ifvs: Vec<(Entity, Vec2)> =
                                transit_ifv.iter().map(|&(e, p, ..)| (e, p)).collect();
                            let form_mult = assign_anchored_transit_formation(
                                cpos,
                                est_cmdr_dest,
                                dest_form_fwd,
                                transit_span_width,
                                desired_behind,
                                prev_form_mult,
                                &mut transit_l,
                                &mut tr_ifvs,
                                &mut transit_h,
                                &mut transit_a,
                                light_r,
                                ifv_r,
                                heavy_r,
                                arty_r,
                                nav,
                                &is_hostile,
                                &cfg,
                                &mut combat_q,
                            );
                            transit_updates.push(BgTransitUpdate {
                                faction,
                                gid,
                                in_column_march: false,
                                mounting_for_column: false,
                                mount_wait_timer: 0.0,
                                commander_formation_mult: form_mult,
                                column_heading: None,
                                column_slot_order: Some(Vec::new()),
                            });
                        }
                        continue;
                    } else {
                        // Arrived at Hold/Retreat sector: dismount any embarked IFV squads
                        for (ie, ipos, _, _, passengers, _, _) in &grp_ifvs {
                            if !passengers.is_empty() {
                                dismount_ifv_passengers(
                                    &mut commands,
                                    *ie,
                                    *ipos,
                                    dest_form_fwd,
                                    passengers,
                                    nav,
                                    &is_hostile,
                                    &cfg,
                                    &mut combat_q,
                                );
                            }
                        }
                        transit_updates.push(BgTransitUpdate {
                            faction,
                            gid,
                            in_column_march: false,
                            mounting_for_column: false,
                            mount_wait_timer: 0.0,
                            commander_formation_mult: 1.0,
                            column_heading: None,
                            column_slot_order: Some(Vec::new()),
                        });
                    }
                }

                // Light Combat: only fold units into the formation once they reach their assigned
                // sector(s); en-route units march toward the nearest clear entry point on the line
                // without shifting holding troops.
                if !grp_lights.is_empty() {
                    let mut arrived_lights: Vec<(Entity, Vec2, Option<Entity>, Option<u8>)> =
                        Vec::new();
                    let mut enroute_lights: Vec<(Entity, Vec2, Option<Entity>)> = Vec::new();
                    for (e, pos, cur_trench, was_on_fl, _, sq) in grp_lights {
                        let (nearest_pt, dist_eff) =
                            nearest_point_on_spans(pos, &cached.light_spans).unwrap_or_else(|| {
                                nearest_point_on_polyline(pos, &cached.active_res.points, false)
                            });
                        let on_wrong_side = is_hostile(pos)
                            || (pos - nearest_pt).dot(cached.active_res.nearest_normal(pos))
                                > crate::battle_groups::HOLD_HOSTILE_MARGIN;
                        if is_unit_arrived_at_line(
                            pos,
                            nearest_pt,
                            dist_eff,
                            was_on_fl,
                            on_wrong_side,
                            join_thresh,
                            light_r,
                            active_cells,
                            nav,
                            &is_hostile,
                            &cfg,
                        ) {
                            arrived_lights.push((e, pos, cur_trench, sq));
                        } else {
                            enroute_lights.push((e, pos, cur_trench));
                        }
                    }

                    // Spread en-route Lights across distinct evenly-spaced dry entry targets along
                    // the line, pinning each en-route unit to its valid target so detours around
                    // cliffs/lakes never reset A* or oscillate when sibling counts change.
                    if !enroute_lights.is_empty() {
                        enroute_lights.sort_by(|a, b| {
                            polyline_arc_param(a.1, &cached.active_res.points)
                                .total_cmp(&polyline_arc_param(b.1, &cached.active_res.points))
                                .then_with(|| a.0.index().cmp(&b.0.index()))
                        });
                        let total_span_len: f32 = cached.light_spans.iter().map(|s| s.length).sum();
                        let n_enroute = enroute_lights.len();
                        for (idx, (e, pos, cur_trench)) in enroute_lights.into_iter().enumerate() {
                            if let Some(old_te) = cur_trench
                                && let Ok((_, _, _, _, mut ts)) = trenches_q.get_mut(old_te)
                            {
                                ts.occupants.retain(|&u| u != e);
                            }
                            let is_unreach = cmdr_nav_q.get(e).is_ok_and(|np| np.unreachable);
                            let existing_valid = combat_q
                                .get(e)
                                .ok()
                                .and_then(|(_, _, _, _, _, _, c, _, _, _)| c.move_target)
                                .filter(|&t| {
                                    is_valid_pinned_enroute_target(
                                        t,
                                        &cached.light_spans,
                                        light_r,
                                        nav,
                                        &is_hostile,
                                        is_unreach,
                                    )
                                });
                            let clear = if let Some(pinned) = existing_valid {
                                pinned
                            } else {
                                let desired_pt = if total_span_len > 1.0 && n_enroute > 1 {
                                    let target_s =
                                        ((idx as f32 + 0.5) / n_enroute as f32) * total_span_len;
                                    let mut acc = 0.0_f32;
                                    let mut picked = cached.light_spans[0].sample_at(0.0).0;
                                    for span in &cached.light_spans {
                                        if target_s <= acc + span.length {
                                            picked = span.sample_at(target_s - acc).0;
                                            break;
                                        }
                                        acc += span.length;
                                        picked = span.sample_at(span.length).0;
                                    }
                                    picked
                                } else {
                                    nearest_point_on_spans(pos, &cached.light_spans)
                                        .unwrap_or_else(|| {
                                            nearest_point_on_polyline(
                                                pos,
                                                &cached.active_res.points,
                                                false,
                                            )
                                        })
                                        .0
                                };
                                let clamped = clamp_to_map(desired_pt, &cfg, 24.0);
                                let friendly_bias =
                                    clamped - cached.active_res.nearest_normal(clamped) * 45.0;
                                clamp_to_map(
                                    nav.nearest_clear_point_filtered(
                                        clamped,
                                        light_r,
                                        Some(friendly_bias),
                                        &is_hostile,
                                    ),
                                    &cfg,
                                    24.0,
                                )
                            };
                            if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                                c.on_frontline = false;
                                c.trench = None;
                                c.move_target = Some(clear);
                            }
                        }
                    }

                    if !arrived_lights.is_empty() {
                        let rank_spacing = 48.0;
                        if cached.light_ranks_n != arrived_lights.len() {
                            let mut light_ranks = sample_ranked_slots_from_spans(
                                &cached.light_spans,
                                arrived_lights.len(),
                                light_r,
                                rank_spacing,
                                true,
                                nav,
                                &is_forbidden_light,
                                24.0,
                                &cfg,
                            );
                            if light_ranks.is_empty() {
                                let raw_slots = sample_polyline_centered_slots(
                                    &cached.active_res.points,
                                    arrived_lights.len(),
                                );
                                let min_sep_sq = (light_r * 2.0 + 3.0).powi(2);
                                let mut chosen_slots: Vec<Vec2> =
                                    Vec::with_capacity(raw_slots.len());
                                let mut fallback_rank = Vec::with_capacity(raw_slots.len());
                                for raw_pt in raw_slots {
                                    let clamped = clamp_point_to_sector_line(
                                        clamp_to_map(raw_pt, &cfg, 24.0),
                                        active_cells,
                                        light_sector_pad,
                                        &cfg,
                                    );
                                    let n = cached.active_res.nearest_normal(clamped);
                                    let friendly_bias = clamped - n * 45.0;
                                    let clear = nav.nearest_clear_point_filtered(
                                        clamped,
                                        light_r,
                                        Some(friendly_bias),
                                        &|p| {
                                            is_forbidden_light(p)
                                                || chosen_slots
                                                    .iter()
                                                    .any(|&s| p.distance_squared(s) < min_sep_sq)
                                        },
                                    );
                                    let pt = clamp_point_to_sector_line(
                                        clamp_to_map(clear, &cfg, 24.0),
                                        active_cells,
                                        light_sector_pad,
                                        &cfg,
                                    );
                                    chosen_slots.push(pt);
                                    fallback_rank.push((pt, n));
                                }
                                light_ranks.push(fallback_rank);
                            }
                            for rank in &mut light_ranks {
                                rank.sort_by(|a, b| {
                                    polyline_arc_param(a.0, &cached.active_res.points).total_cmp(
                                        &polyline_arc_param(b.0, &cached.active_res.points),
                                    )
                                });
                            }
                            cached.light_ranks_n = arrived_lights.len();
                            cached.light_ranks = light_ranks;
                        }
                        extra_light_rank_back =
                            cached.light_ranks.len().saturating_sub(1) as f32 * rank_spacing;

                        // Organize Light Combat slots by squad (squads of 8 hold together as
                        // contiguous frontage slices along the Hold line, spanning front + back
                        // ranks cleanly when the line spills into multiple ranks).
                        let mut flat_slots: Vec<(Vec2, f32, usize)> = Vec::new();
                        for (r_idx, rank) in cached.light_ranks.iter().enumerate() {
                            for &(slot_pos, _) in rank {
                                let arc = polyline_arc_param(slot_pos, &cached.active_res.points);
                                flat_slots.push((slot_pos, arc, r_idx));
                            }
                        }
                        flat_slots.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.2.cmp(&b.2)));

                        type SquadHoldMember = (Entity, Vec2, Option<Entity>);
                        let mut squads: BTreeMap<u8, Vec<SquadHoldMember>> = BTreeMap::new();
                        for (e, pos, cur_trench, sq) in arrived_lights {
                            squads
                                .entry(sq.unwrap_or(u8::MAX))
                                .or_default()
                                .push((e, pos, cur_trench));
                        }
                        let mut squad_list: Vec<(u8, f32, Vec<SquadHoldMember>)> = squads
                            .into_iter()
                            .map(|(sq, members)| {
                                let mean_arc = members
                                    .iter()
                                    .map(|m| polyline_arc_param(m.1, &cached.active_res.points))
                                    .sum::<f32>()
                                    / members.len().max(1) as f32;
                                (sq, mean_arc, members)
                            })
                            .collect();
                        squad_list.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

                        let mut paired_lights = Vec::with_capacity(flat_slots.len());
                        let mut slot_cursor = 0usize;
                        for (_, _, mut members) in squad_list {
                            let take_n = members
                                .len()
                                .min(flat_slots.len().saturating_sub(slot_cursor));
                            if take_n == 0 {
                                break;
                            }
                            let slice = &flat_slots[slot_cursor..slot_cursor + take_n];
                            slot_cursor += take_n;
                            let mut by_rank: BTreeMap<usize, Vec<Vec2>> = BTreeMap::new();
                            for &(sp, _, r_idx) in slice {
                                by_rank.entry(r_idx).or_default().push(sp);
                            }
                            if by_rank.len() > 1 {
                                members.sort_by(|a, b| {
                                    let da = {
                                        let (np, _) = nearest_point_on_polyline(
                                            a.1,
                                            &cached.active_res.points,
                                            false,
                                        );
                                        (a.1 - np).dot(cached.active_res.nearest_normal(a.1))
                                    };
                                    let db = {
                                        let (np, _) = nearest_point_on_polyline(
                                            b.1,
                                            &cached.active_res.points,
                                            false,
                                        );
                                        (b.1 - np).dot(cached.active_res.nearest_normal(b.1))
                                    };
                                    db.total_cmp(&da)
                                        .then_with(|| a.0.index().cmp(&b.0.index()))
                                });
                            }
                            let mut rem = members;
                            for (_, rank_slots) in by_rank {
                                let rn = rank_slots.len().min(rem.len());
                                let mut r_units: Vec<_> = rem.drain(0..rn).collect();
                                r_units.sort_by(|a, b| {
                                    polyline_arc_param(a.1, &cached.active_res.points)
                                        .total_cmp(&polyline_arc_param(
                                            b.1,
                                            &cached.active_res.points,
                                        ))
                                        .then_with(|| a.0.index().cmp(&b.0.index()))
                                });
                                for (u, sp) in r_units.into_iter().zip(rank_slots) {
                                    paired_lights.push((u, sp));
                                }
                            }
                        }

                        for ((e, _pos, cur_trench), slot_pos) in paired_lights {
                            let mut chosen_trench: Option<(Entity, Vec2)> = None;
                            if let Some(te) = cur_trench
                                && let Some(&(_, tpos, _)) =
                                    trench_list.iter().find(|&&(e2, _, _)| e2 == te)
                                && tpos.distance(slot_pos) <= cfg.territory.trench_search_radius
                                && !is_hostile(tpos)
                            {
                                chosen_trench = Some((te, tpos));
                            }
                            if chosen_trench.is_none()
                                && let Some(&(te, tpos, _)) = trench_list
                                    .iter()
                                    .filter(|&&(te, tpos, _)| {
                                        tpos.distance(slot_pos)
                                            <= cfg.territory.trench_search_radius
                                            && trench_counts.get(&te).copied().unwrap_or(0)
                                                < max_occ
                                            && !is_hostile(tpos)
                                    })
                                    .min_by(|a, b| {
                                        a.1.distance(slot_pos).total_cmp(&b.1.distance(slot_pos))
                                    })
                            {
                                *trench_counts.entry(te).or_insert(0) += 1;
                                chosen_trench = Some((te, tpos));
                            }

                            if cur_trench != chosen_trench.map(|x| x.0) {
                                if let Some(old_te) = cur_trench
                                    && let Ok((_, _, _, _, mut ts)) = trenches_q.get_mut(old_te)
                                {
                                    ts.occupants.retain(|&u| u != e);
                                }
                                if let Some((new_te, _)) = chosen_trench
                                    && let Ok((_, _, _, _, mut ts)) = trenches_q.get_mut(new_te)
                                    && !ts.occupants.contains(&e)
                                {
                                    ts.occupants.push(e);
                                }
                            }

                            if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                                c.on_frontline = true;
                                if let Some((te, tpos)) = chosen_trench {
                                    c.trench = Some(te);
                                    c.move_target = Some(tpos);
                                } else {
                                    c.trench = None;
                                    c.move_target = Some(slot_pos);
                                }
                            }
                        }
                    }
                }

                let extra_back_q = (extra_light_rank_back * 2.0).round() as i32;

                // Proportional rear-depth compression if extra ranks would otherwise push backline
                // rows past the assigned sector's rear boundary (keeps Light < IFV < Heavy < Arty
                // < Cmdr strictly ordered AND inside the sector!).
                let nominal_depth_with_lights = desired_behind
                    + extra_light_rank_back
                    + cfg.territory.commander_behind_artillery;
                let heavy_depth_scale =
                    if !active_cells.is_empty() && nominal_depth_with_lights > max_rear_depth {
                        (max_rear_depth / nominal_depth_with_lights).clamp(0.55, 1.0)
                    } else {
                        1.0
                    };

                // IFV Drones: dedicated row behind Light Combat and ahead of Heavy Combat
                let mut extra_ifv_rank_back = 0.0_f32;
                let ifv_rank_spacing = 52.0_f32;
                if grp_ifvs.is_empty() && cached.ifv_slots_n != 0 {
                    cached.ifv_slots_n = 0;
                    cached.ifv_rank_count = 0;
                    cached.ifv_slots.clear();
                    cached.ifv_slot_ts.clear();
                    cached.heavy_slots_n = 0;
                    cached.arty_slots_n = 0;
                }
                if !grp_ifvs.is_empty() {
                    if cached.ifv_extra_back_q != extra_back_q {
                        let eff_ifv_offset =
                            (ifv_offset - extra_light_rank_back) * heavy_depth_scale;
                        let ifv_poly =
                            offset_resolved_line(&cached.active_res, eff_ifv_offset, &cfg, 30.0);
                        let ifv_spans = if cached.used_pullback {
                            let pulled = filter_spans_to_anchor_bank(
                                filter_spans_to_single_river_bank(
                                    offset_passable_spans(
                                        &cached.light_spans,
                                        eff_ifv_offset,
                                        nav,
                                        ifv_r,
                                        &is_forbidden_ifv,
                                        30.0,
                                        &cfg,
                                    ),
                                    Some(light_bank_anchor),
                                    nav,
                                    ifv_r,
                                    &is_forbidden_ifv,
                                ),
                                light_bank_anchor,
                                nav,
                                ifv_r,
                                &is_forbidden_ifv,
                            );
                            if pulled.is_empty() {
                                let resolved = filter_spans_to_anchor_bank(
                                    resolve_effective_spans(
                                        &ifv_poly,
                                        &cached.active_res,
                                        active_cells,
                                        Some(light_bank_anchor),
                                        nav,
                                        ifv_r,
                                        &is_forbidden_ifv,
                                        30.0,
                                        &cfg,
                                    )
                                    .0,
                                    light_bank_anchor,
                                    nav,
                                    ifv_r,
                                    &is_forbidden_ifv,
                                );
                                if resolved.is_empty() {
                                    cached.light_spans.clone()
                                } else {
                                    resolved
                                }
                            } else {
                                pulled
                            }
                        } else {
                            let resolved = filter_spans_to_anchor_bank(
                                resolve_effective_spans(
                                    &ifv_poly,
                                    &cached.active_res,
                                    active_cells,
                                    Some(light_bank_anchor),
                                    nav,
                                    ifv_r,
                                    &is_forbidden_ifv,
                                    30.0,
                                    &cfg,
                                )
                                .0,
                                light_bank_anchor,
                                nav,
                                ifv_r,
                                &is_forbidden_ifv,
                            );
                            if resolved.is_empty() {
                                cached.light_spans.clone()
                            } else {
                                resolved
                            }
                        };
                        cached.ifv_extra_back_q = extra_back_q;
                        cached.ifv_poly = ifv_poly;
                        cached.ifv_spans = ifv_spans;
                        cached.ifv_slots_n = 0;
                        cached.ifv_rank_count = 0;
                        cached.ifv_slots.clear();
                    }

                    let mut arrived_ifvs: Vec<(Entity, Vec2)> = Vec::new();
                    let mut enroute_ifvs: Vec<(Entity, Vec2)> = Vec::new();
                    for (e, pos, was_on_fl, _, _, _, _) in grp_ifvs {
                        let (nearest_pt, dist_eff) = nearest_point_on_spans(pos, &cached.ifv_spans)
                            .unwrap_or_else(|| {
                                nearest_point_on_polyline(pos, &cached.ifv_poly, false)
                            });
                        let (line_pt, _) =
                            nearest_point_on_polyline(pos, &cached.active_res.points, false);
                        let on_wrong_side = is_hostile(pos)
                            || (pos - line_pt).dot(cached.active_res.nearest_normal(pos))
                                > crate::battle_groups::HOLD_HOSTILE_MARGIN;
                        if is_unit_arrived_at_line(
                            pos,
                            nearest_pt,
                            dist_eff,
                            was_on_fl,
                            on_wrong_side,
                            join_thresh,
                            ifv_r,
                            active_cells,
                            nav,
                            &is_hostile,
                            &cfg,
                        ) {
                            arrived_ifvs.push((e, pos));
                        } else {
                            let is_unreach = cmdr_nav_q.get(e).is_ok_and(|np| np.unreachable);
                            let existing_valid = combat_q
                                .get(e)
                                .ok()
                                .and_then(|(_, _, _, _, _, _, c, _, _, _)| c.move_target)
                                .filter(|&t| {
                                    is_valid_pinned_enroute_target(
                                        t,
                                        &cached.ifv_spans,
                                        ifv_r,
                                        nav,
                                        &is_hostile,
                                        is_unreach,
                                    )
                                });
                            let clear = if let Some(pinned) = existing_valid {
                                pinned
                            } else {
                                let clamped = clamp_to_map(nearest_pt, &cfg, 30.0);
                                let friendly_bias =
                                    clamped - cached.active_res.nearest_normal(clamped) * 45.0;
                                clamp_to_map(
                                    nav.nearest_clear_point_filtered(
                                        clamped,
                                        ifv_r,
                                        Some(friendly_bias),
                                        &is_hostile,
                                    ),
                                    &cfg,
                                    30.0,
                                )
                            };
                            enroute_ifvs.push((e, clear));
                        }
                    }

                    for (e, approach_pos) in enroute_ifvs {
                        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                            c.on_frontline = false;
                            c.move_target = Some(approach_pos);
                        }
                    }

                    if !arrived_ifvs.is_empty() {
                        if cached.ifv_slots_n != arrived_ifvs.len() {
                            let ifv_ranks = sample_ranked_slots_from_spans_staggered(
                                &cached.ifv_spans,
                                arrived_ifvs.len(),
                                ifv_r,
                                ifv_rank_spacing,
                                true,
                                &[],
                                &[],
                                -0.04,
                                nav,
                                &is_forbidden_ifv,
                                30.0,
                                &cfg,
                            );
                            let i_rank_count = ifv_ranks.len();
                            let mut slots: Vec<Vec2> =
                                ifv_ranks.into_iter().flatten().map(|(p, _)| p).collect();
                            if slots.is_empty() {
                                let fallback_ts =
                                    compute_staggered_row_ts(arrived_ifvs.len(), &[], &[], -0.04);
                                let raw_slots =
                                    sample_polyline_at_ts(&cached.ifv_poly, &fallback_ts);
                                let min_sep_sq = (ifv_r * 2.0 + 3.0).powi(2);
                                for raw_pt in raw_slots {
                                    let clamped = clamp_point_to_sector_line(
                                        clamp_to_map(raw_pt, &cfg, 30.0),
                                        active_cells,
                                        ifv_sector_pad,
                                        &cfg,
                                    );
                                    let friendly_bias =
                                        clamped - cached.active_res.nearest_normal(clamped) * 45.0;
                                    let clear = nav.nearest_clear_point_filtered(
                                        clamped,
                                        ifv_r,
                                        Some(friendly_bias),
                                        &|p| {
                                            is_forbidden_ifv(p)
                                                || slots
                                                    .iter()
                                                    .any(|&s| p.distance_squared(s) < min_sep_sq)
                                        },
                                    );
                                    slots.push(clamp_point_to_sector_line(
                                        clamp_to_map(clear, &cfg, 30.0),
                                        active_cells,
                                        ifv_sector_pad,
                                        &cfg,
                                    ));
                                }
                            }
                            slots.sort_by(|a, b| {
                                polyline_arc_param(*a, &cached.ifv_poly)
                                    .total_cmp(&polyline_arc_param(*b, &cached.ifv_poly))
                            });
                            cached.ifv_slot_ts = normalized_slot_ts(&slots, &cached.ifv_poly);
                            cached.ifv_slots_n = arrived_ifvs.len();
                            cached.ifv_rank_count = i_rank_count.max(1);
                            cached.ifv_slots = slots;
                            // Re-stagger downstream backlines against the updated IFV columns
                            cached.heavy_slots_n = 0;
                            cached.arty_slots_n = 0;
                        }
                        extra_ifv_rank_back =
                            cached.ifv_rank_count.saturating_sub(1) as f32 * ifv_rank_spacing;

                        arrived_ifvs.sort_by(|a, b| {
                            polyline_arc_param(a.1, &cached.ifv_poly)
                                .total_cmp(&polyline_arc_param(b.1, &cached.ifv_poly))
                                .then_with(|| a.0.index().cmp(&b.0.index()))
                        });

                        for ((e, _), &slot_pos) in
                            arrived_ifvs.into_iter().zip(cached.ifv_slots.iter())
                        {
                            if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                                c.on_frontline = true;
                                c.move_target = Some(slot_pos);
                            }
                        }
                    }
                }

                let heavy_extra_back_q =
                    ((extra_light_rank_back + extra_ifv_rank_back) * 2.0).round() as i32;

                // Heavy Combat: spread cleanly across dry rear spans behind Light & IFV ranks
                let mut extra_heavy_rank_back = 0.0_f32;
                let heavy_rank_spacing = 56.0_f32;
                if grp_heavies.is_empty() && cached.heavy_slots_n != 0 {
                    cached.heavy_slots_n = 0;
                    cached.heavy_rank_count = 0;
                    cached.heavy_slots.clear();
                    cached.heavy_slot_ts.clear();
                    cached.arty_slots_n = 0;
                }
                if !grp_heavies.is_empty() {
                    if cached.heavy_extra_back_q != heavy_extra_back_q {
                        let eff_heavy_offset =
                            (heavy_offset - extra_light_rank_back - extra_ifv_rank_back)
                                * heavy_depth_scale;
                        let heavy_poly =
                            offset_resolved_line(&cached.active_res, eff_heavy_offset, &cfg, 30.0);
                        let heavy_spans = if cached.used_pullback {
                            let pulled = filter_spans_to_anchor_bank(
                                filter_spans_to_single_river_bank(
                                    offset_passable_spans(
                                        &cached.light_spans,
                                        eff_heavy_offset,
                                        nav,
                                        heavy_r,
                                        &is_forbidden_heavy,
                                        30.0,
                                        &cfg,
                                    ),
                                    Some(light_bank_anchor),
                                    nav,
                                    heavy_r,
                                    &is_forbidden_heavy,
                                ),
                                light_bank_anchor,
                                nav,
                                heavy_r,
                                &is_forbidden_heavy,
                            );
                            if pulled.is_empty() {
                                let resolved = filter_spans_to_anchor_bank(
                                    resolve_effective_spans(
                                        &heavy_poly,
                                        &cached.active_res,
                                        active_cells,
                                        Some(light_bank_anchor),
                                        nav,
                                        heavy_r,
                                        &is_forbidden_heavy,
                                        30.0,
                                        &cfg,
                                    )
                                    .0,
                                    light_bank_anchor,
                                    nav,
                                    heavy_r,
                                    &is_forbidden_heavy,
                                );
                                if resolved.is_empty() {
                                    cached.light_spans.clone()
                                } else {
                                    resolved
                                }
                            } else {
                                pulled
                            }
                        } else {
                            let resolved = filter_spans_to_anchor_bank(
                                resolve_effective_spans(
                                    &heavy_poly,
                                    &cached.active_res,
                                    active_cells,
                                    Some(light_bank_anchor),
                                    nav,
                                    heavy_r,
                                    &is_forbidden_heavy,
                                    30.0,
                                    &cfg,
                                )
                                .0,
                                light_bank_anchor,
                                nav,
                                heavy_r,
                                &is_forbidden_heavy,
                            );
                            if resolved.is_empty() {
                                cached.light_spans.clone()
                            } else {
                                resolved
                            }
                        };
                        cached.heavy_extra_back_q = heavy_extra_back_q;
                        cached.heavy_poly = heavy_poly;
                        cached.heavy_spans = heavy_spans;
                        cached.heavy_slots_n = 0;
                        cached.heavy_rank_count = 0;
                        cached.heavy_slots.clear();
                    }

                    let mut arrived_heavies: Vec<(Entity, Vec2)> = Vec::new();
                    let mut enroute_heavies: Vec<(Entity, Vec2)> = Vec::new();
                    for (e, pos, was_on_fl, _) in grp_heavies {
                        let (nearest_pt, dist_eff) =
                            nearest_point_on_spans(pos, &cached.heavy_spans).unwrap_or_else(|| {
                                nearest_point_on_polyline(pos, &cached.heavy_poly, false)
                            });
                        let (line_pt, _) =
                            nearest_point_on_polyline(pos, &cached.active_res.points, false);
                        let on_wrong_side = is_hostile(pos)
                            || (pos - line_pt).dot(cached.active_res.nearest_normal(pos))
                                > crate::battle_groups::HOLD_HOSTILE_MARGIN;
                        if is_unit_arrived_at_line(
                            pos,
                            nearest_pt,
                            dist_eff,
                            was_on_fl,
                            on_wrong_side,
                            join_thresh,
                            heavy_r,
                            active_cells,
                            nav,
                            &is_hostile,
                            &cfg,
                        ) {
                            arrived_heavies.push((e, pos));
                        } else {
                            let is_unreach = cmdr_nav_q.get(e).is_ok_and(|np| np.unreachable);
                            let existing_valid = combat_q
                                .get(e)
                                .ok()
                                .and_then(|(_, _, _, _, _, _, c, _, _, _)| c.move_target)
                                .filter(|&t| {
                                    is_valid_pinned_enroute_target(
                                        t,
                                        &cached.heavy_spans,
                                        heavy_r,
                                        nav,
                                        &is_hostile,
                                        is_unreach,
                                    )
                                });
                            let clear = if let Some(pinned) = existing_valid {
                                pinned
                            } else {
                                let clamped = clamp_to_map(nearest_pt, &cfg, 30.0);
                                let friendly_bias =
                                    clamped - cached.active_res.nearest_normal(clamped) * 45.0;
                                clamp_to_map(
                                    nav.nearest_clear_point_filtered(
                                        clamped,
                                        heavy_r,
                                        Some(friendly_bias),
                                        &is_hostile,
                                    ),
                                    &cfg,
                                    30.0,
                                )
                            };
                            enroute_heavies.push((e, clear));
                        }
                    }

                    for (e, approach_pos) in enroute_heavies {
                        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                            c.on_frontline = false;
                            c.move_target = Some(approach_pos);
                        }
                    }

                    if !arrived_heavies.is_empty() {
                        if cached.heavy_slots_n != arrived_heavies.len() {
                            let heavy_ranks = sample_ranked_slots_from_spans_staggered(
                                &cached.heavy_spans,
                                arrived_heavies.len(),
                                heavy_r,
                                heavy_rank_spacing,
                                true,
                                &cached.ifv_slot_ts,
                                &[],
                                0.04,
                                nav,
                                &is_forbidden_heavy,
                                30.0,
                                &cfg,
                            );
                            let h_rank_count = heavy_ranks.len();
                            let mut slots: Vec<Vec2> =
                                heavy_ranks.into_iter().flatten().map(|(p, _)| p).collect();
                            if slots.is_empty() {
                                let fallback_ts = compute_staggered_row_ts(
                                    arrived_heavies.len(),
                                    &cached.ifv_slot_ts,
                                    &[],
                                    0.04,
                                );
                                let raw_slots =
                                    sample_polyline_at_ts(&cached.heavy_poly, &fallback_ts);
                                let min_sep_sq = (heavy_r * 2.0 + 3.0).powi(2);
                                for raw_pt in raw_slots {
                                    let clamped = clamp_point_to_sector_line(
                                        clamp_to_map(raw_pt, &cfg, 30.0),
                                        active_cells,
                                        heavy_sector_pad,
                                        &cfg,
                                    );
                                    let friendly_bias =
                                        clamped - cached.active_res.nearest_normal(clamped) * 45.0;
                                    let clear = nav.nearest_clear_point_filtered(
                                        clamped,
                                        heavy_r,
                                        Some(friendly_bias),
                                        &|p| {
                                            is_forbidden_heavy(p)
                                                || slots
                                                    .iter()
                                                    .any(|&s| p.distance_squared(s) < min_sep_sq)
                                        },
                                    );
                                    slots.push(clamp_point_to_sector_line(
                                        clamp_to_map(clear, &cfg, 30.0),
                                        active_cells,
                                        heavy_sector_pad,
                                        &cfg,
                                    ));
                                }
                            }
                            slots.sort_by(|a, b| {
                                polyline_arc_param(*a, &cached.heavy_poly)
                                    .total_cmp(&polyline_arc_param(*b, &cached.heavy_poly))
                            });
                            cached.heavy_slot_ts = normalized_slot_ts(&slots, &cached.heavy_poly);
                            cached.heavy_slots_n = arrived_heavies.len();
                            cached.heavy_rank_count = h_rank_count.max(1);
                            cached.heavy_slots = slots;
                            // Re-stagger Artillery against the updated Heavy columns
                            cached.arty_slots_n = 0;
                        }
                        extra_heavy_rank_back =
                            cached.heavy_rank_count.saturating_sub(1) as f32 * heavy_rank_spacing;

                        arrived_heavies.sort_by(|a, b| {
                            polyline_arc_param(a.1, &cached.heavy_poly)
                                .total_cmp(&polyline_arc_param(b.1, &cached.heavy_poly))
                                .then_with(|| a.0.index().cmp(&b.0.index()))
                        });

                        for ((e, _), &slot_pos) in
                            arrived_heavies.into_iter().zip(cached.heavy_slots.iter())
                        {
                            if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                                c.on_frontline = true;
                                c.move_target = Some(slot_pos);
                            }
                        }
                    }
                }

                // Artillery: spread cleanly across dry rear spans behind Heavies, aiming forward
                let total_arty_extra_back =
                    extra_light_rank_back + extra_ifv_rank_back + extra_heavy_rank_back;
                let nominal_cmdr_behind = desired_behind
                    + total_arty_extra_back
                    + cfg.territory.commander_behind_artillery;
                let backline_scale =
                    if !active_cells.is_empty() && nominal_cmdr_behind > max_rear_depth {
                        (max_rear_depth / nominal_cmdr_behind).clamp(0.55, 1.0)
                    } else {
                        1.0
                    };
                let eff_arty_behind = (desired_behind + total_arty_extra_back) * backline_scale;
                if grp_artys.is_empty() && cached.arty_slots_n != 0 {
                    cached.arty_slots_n = 0;
                    cached.arty_slots.clear();
                    cached.arty_slot_ts.clear();
                }
                if !grp_artys.is_empty() {
                    let arty_extra_back_q = (eff_arty_behind * 2.0).round() as i32;
                    if cached.arty_extra_back_q != arty_extra_back_q {
                        let arty_poly =
                            offset_resolved_line(&cached.active_res, -eff_arty_behind, &cfg, 34.0);
                        let aim_poly =
                            offset_resolved_line(&cached.active_res, target_beyond, &cfg, 24.0);
                        let arty_spans = if cached.used_pullback {
                            let pulled = filter_spans_to_anchor_bank(
                                filter_spans_to_single_river_bank(
                                    offset_passable_spans(
                                        &cached.light_spans,
                                        -eff_arty_behind,
                                        nav,
                                        arty_r,
                                        &is_forbidden_arty,
                                        34.0,
                                        &cfg,
                                    ),
                                    Some(light_bank_anchor),
                                    nav,
                                    arty_r,
                                    &is_forbidden_arty,
                                ),
                                light_bank_anchor,
                                nav,
                                arty_r,
                                &is_forbidden_arty,
                            );
                            if pulled.is_empty() {
                                let resolved = filter_spans_to_anchor_bank(
                                    resolve_effective_spans(
                                        &arty_poly,
                                        &cached.active_res,
                                        active_cells,
                                        Some(light_bank_anchor),
                                        nav,
                                        arty_r,
                                        &is_forbidden_arty,
                                        34.0,
                                        &cfg,
                                    )
                                    .0,
                                    light_bank_anchor,
                                    nav,
                                    arty_r,
                                    &is_forbidden_arty,
                                );
                                if resolved.is_empty() {
                                    cached.light_spans.clone()
                                } else {
                                    resolved
                                }
                            } else {
                                pulled
                            }
                        } else {
                            let resolved = filter_spans_to_anchor_bank(
                                resolve_effective_spans(
                                    &arty_poly,
                                    &cached.active_res,
                                    active_cells,
                                    Some(light_bank_anchor),
                                    nav,
                                    arty_r,
                                    &is_forbidden_arty,
                                    34.0,
                                    &cfg,
                                )
                                .0,
                                light_bank_anchor,
                                nav,
                                arty_r,
                                &is_forbidden_arty,
                            );
                            if resolved.is_empty() {
                                cached.light_spans.clone()
                            } else {
                                resolved
                            }
                        };
                        cached.arty_extra_back_q = arty_extra_back_q;
                        cached.arty_poly = arty_poly;
                        cached.aim_poly = aim_poly;
                        cached.arty_spans = arty_spans;
                        cached.arty_slots_n = 0;
                        cached.arty_slots.clear();
                    }

                    let mut arrived_artys: Vec<(Entity, Vec2)> = Vec::new();
                    let mut enroute_artys: Vec<(Entity, Vec2, Vec2)> = Vec::new();
                    for (e, pos, was_on_fl, _) in grp_artys {
                        let (nearest_pt, dist_eff) =
                            nearest_point_on_spans(pos, &cached.arty_spans).unwrap_or_else(|| {
                                nearest_point_on_polyline(pos, &cached.arty_poly, false)
                            });
                        let (line_pt, _) =
                            nearest_point_on_polyline(pos, &cached.active_res.points, false);
                        let on_wrong_side = is_hostile(pos)
                            || (pos - line_pt).dot(cached.active_res.nearest_normal(pos))
                                > crate::battle_groups::HOLD_HOSTILE_MARGIN;
                        if is_unit_arrived_at_line(
                            pos,
                            nearest_pt,
                            dist_eff,
                            was_on_fl,
                            on_wrong_side,
                            join_thresh,
                            arty_r,
                            active_cells,
                            nav,
                            &is_hostile,
                            &cfg,
                        ) {
                            arrived_artys.push((e, pos));
                        } else {
                            let is_unreach = cmdr_nav_q.get(e).is_ok_and(|np| np.unreachable);
                            let existing_valid = combat_q
                                .get(e)
                                .ok()
                                .and_then(|(_, _, _, _, _, _, c, _, _, _)| c.move_target)
                                .filter(|&t| {
                                    is_valid_pinned_enroute_target(
                                        t,
                                        &cached.arty_spans,
                                        arty_r,
                                        nav,
                                        &is_hostile,
                                        is_unreach,
                                    )
                                });
                            let clear = if let Some(pinned) = existing_valid {
                                pinned
                            } else {
                                let clamped = clamp_to_map(nearest_pt, &cfg, 34.0);
                                let friendly_bias =
                                    clamped - cached.active_res.nearest_normal(clamped) * 45.0;
                                clamp_to_map(
                                    nav.nearest_clear_point_filtered(
                                        clamped,
                                        arty_r,
                                        Some(friendly_bias),
                                        &is_hostile,
                                    ),
                                    &cfg,
                                    34.0,
                                )
                            };
                            let (aim_pt, _) =
                                nearest_point_on_polyline(clear, &cached.aim_poly, false);
                            enroute_artys.push((e, clear, clamp_to_map(aim_pt, &cfg, 24.0)));
                        }
                    }

                    for (e, approach_pos, aim_pt) in enroute_artys {
                        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                            c.on_frontline = false;
                            c.move_target = Some(approach_pos);
                            c.artillery_sector_target = Some(aim_pt);
                        }
                    }

                    if !arrived_artys.is_empty() {
                        if cached.arty_slots_n != arrived_artys.len() {
                            let arty_ranks = sample_ranked_slots_from_spans_staggered(
                                &cached.arty_spans,
                                arrived_artys.len(),
                                arty_r,
                                58.0,
                                false,
                                &cached.heavy_slot_ts,
                                &cached.ifv_slot_ts,
                                -0.06,
                                nav,
                                &is_forbidden_arty,
                                34.0,
                                &cfg,
                            );
                            let mut slots: Vec<(Vec2, Vec2)> = arty_ranks
                                .into_iter()
                                .flatten()
                                .map(|(p, n)| {
                                    let aim = clamp_to_map(
                                        p + n * (eff_arty_behind + target_beyond),
                                        &cfg,
                                        24.0,
                                    );
                                    (p, aim)
                                })
                                .collect();
                            if slots.is_empty() {
                                let fallback_ts = compute_staggered_row_ts(
                                    arrived_artys.len(),
                                    &cached.heavy_slot_ts,
                                    &cached.ifv_slot_ts,
                                    -0.06,
                                );
                                let raw_pos =
                                    sample_polyline_at_ts(&cached.arty_poly, &fallback_ts);
                                let raw_aim = sample_polyline_at_ts(&cached.aim_poly, &fallback_ts);
                                let min_sep_sq = (arty_r * 2.0 + 3.0).powi(2);
                                let mut chosen_pos: Vec<Vec2> = Vec::with_capacity(raw_pos.len());
                                for (rp, ra) in raw_pos.into_iter().zip(raw_aim) {
                                    let clamped = clamp_point_to_sector_line(
                                        clamp_to_map(rp, &cfg, 34.0),
                                        active_cells,
                                        arty_sector_pad,
                                        &cfg,
                                    );
                                    let friendly_bias =
                                        clamped - cached.active_res.nearest_normal(clamped) * 45.0;
                                    let pos_pt = clamp_point_to_sector_line(
                                        clamp_to_map(
                                            nav.nearest_clear_point_filtered(
                                                clamped,
                                                arty_r,
                                                Some(friendly_bias),
                                                &|p| {
                                                    is_forbidden_arty(p)
                                                        || chosen_pos.iter().any(|&s| {
                                                            p.distance_squared(s) < min_sep_sq
                                                        })
                                                },
                                            ),
                                            &cfg,
                                            34.0,
                                        ),
                                        active_cells,
                                        arty_sector_pad,
                                        &cfg,
                                    );
                                    chosen_pos.push(pos_pt);
                                    slots.push((pos_pt, clamp_to_map(ra, &cfg, 24.0)));
                                }
                            }
                            slots.sort_by(|a, b| {
                                polyline_arc_param(a.0, &cached.arty_poly)
                                    .total_cmp(&polyline_arc_param(b.0, &cached.arty_poly))
                            });
                            let arty_positions: Vec<Vec2> = slots.iter().map(|&(p, _)| p).collect();
                            cached.arty_slot_ts =
                                normalized_slot_ts(&arty_positions, &cached.arty_poly);
                            cached.arty_slots_n = arrived_artys.len();
                            cached.arty_slots = slots;
                        }

                        arrived_artys.sort_by(|a, b| {
                            polyline_arc_param(a.1, &cached.arty_poly)
                                .total_cmp(&polyline_arc_param(b.1, &cached.arty_poly))
                                .then_with(|| a.0.index().cmp(&b.0.index()))
                        });

                        for ((e, _), &(pos_pt, aim_pt)) in
                            arrived_artys.into_iter().zip(cached.arty_slots.iter())
                        {
                            if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                                c.on_frontline = true;
                                c.move_target = Some(pos_pt);
                                c.artillery_sector_target = Some(aim_pt);
                            }
                        }
                    }
                }

                // Commander: anchor strictly behind Artillery inside the assigned sector(s),
                // staggered laterally off Artillery and Heavy columns.
                if let Some((ce, _cpos, _)) = grp_commander {
                    let eff_cmdr_behind =
                        (nominal_cmdr_behind * backline_scale).min(max_rear_depth);
                    let cmdr_t = compute_staggered_row_ts(
                        1,
                        &cached.arty_slot_ts,
                        &cached.heavy_slot_ts,
                        0.06,
                    )
                    .into_iter()
                    .next()
                    .unwrap_or(0.5);
                    let final_cmdr_dest = compute_commander_dest(
                        &cached.active_res,
                        active_cells,
                        &cached.light_spans,
                        cached.used_pullback,
                        light_bank_anchor,
                        eff_cmdr_behind,
                        cmdr_t,
                        cmdr_r,
                        nav,
                        &is_hostile,
                        true,
                        &cfg,
                    );
                    if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(ce) {
                        c.on_frontline = true;
                        c.move_target = Some(final_cmdr_dest);
                    }
                }
            }
        }
    }

    if let Some(bgs) = battle_groups.as_deref_mut() {
        for upd in transit_updates {
            if let Some(g) = bgs.group_mut(upd.faction, upd.gid) {
                g.in_column_march = upd.in_column_march;
                g.mounting_for_column = upd.mounting_for_column;
                g.mount_wait_timer = upd.mount_wait_timer;
                g.commander_formation_mult = upd.commander_formation_mult;
                g.column_heading = upd.column_heading;
                if let Some(order) = upd.column_slot_order {
                    g.column_slot_order = order;
                }
            }
        }
    }
}

/// Returns `true` if the straight segment `from -> to` does not pass through impassable terrain
/// (cliffs or deep water).
fn terrain_los_clear(from: Vec2, to: Vec2, nav: &NavGrid, body_r: f32) -> bool {
    if nav.impassable_terrain_tile_count() == 0 {
        return true;
    }
    let dist = from.distance(to);
    if dist <= 12.0 {
        return true;
    }
    let req = body_r + 1.5;
    let steps = (dist / 16.0).ceil().clamp(2.0, 64.0) as usize;
    for s in 1..steps {
        let p = from.lerp(to, s as f32 / steps as f32);
        if nav.terrain_clearance(p, 1) < req {
            return false;
        }
    }
    true
}

/// Determines whether a combat unit should be folded into its battle group's arrived formation
/// slots (`true`) or remain en route (`false`), using:
/// - unobstructed terrain line-of-sight to the line (so units still behind a cliff/lake never
///   prematurely steal Hold slots and disturb holding troops), and
/// - a 72u sector-boundary hysteresis band (`+24u` inset to enter, `-48u` outset to leave) so
///   units routing near a sector border never flip-flop between `enroute` and `arrived`.
#[allow(clippy::too_many_arguments)]
fn is_unit_arrived_at_line(
    pos: Vec2,
    nearest_pt: Vec2,
    dist_eff: f32,
    was_on_fl: bool,
    on_wrong_side: bool,
    join_thresh: f32,
    body_r: f32,
    active_cells: &[(usize, usize)],
    nav: &NavGrid,
    is_hostile: &impl Fn(Vec2) -> bool,
    cfg: &GameConfig,
) -> bool {
    if on_wrong_side {
        return false;
    }
    if dist_eff <= join_thresh {
        return true;
    }
    if was_on_fl {
        let terrain_clear = dist_eff <= 65.0 || terrain_los_clear(pos, nearest_pt, nav, body_r);
        (dist_eff <= FRONTLINE_JOIN_DIST && terrain_clear)
            || (!active_cells.is_empty()
                && point_inside_sector_line(pos, active_cells, -48.0, cfg)
                && terrain_clear)
    } else {
        let los_clear = dist_eff <= 65.0
            || nav.line_of_sight_clear_filtered(pos, nearest_pt, body_r, is_hostile);
        !active_cells.is_empty()
            && point_inside_sector_line(pos, active_cells, 24.0, cfg)
            && los_clear
    }
}

/// Returns `true` if an en-route unit's existing `move_target` is still a valid, reachable, clear
/// point on/near `spans`, allowing the unit to finish detouring around cliffs/lakes without its
/// goal jumping every time sibling en-route counts change.
fn is_valid_pinned_enroute_target(
    tgt: Vec2,
    spans: &[PassableSpan],
    body_r: f32,
    nav: &NavGrid,
    is_hostile: &impl Fn(Vec2) -> bool,
    is_unreachable: bool,
) -> bool {
    if is_unreachable || is_hostile(tgt) || nav.exact_clearance(tgt) < body_r + 1.5 {
        return false;
    }
    nearest_point_on_spans(tgt, spans).is_some_and(|(_, d)| d <= 48.0)
}

#[allow(clippy::too_many_arguments)]
fn compute_commander_dest(
    active_res: &ResolvedSectorLine,
    active_cells: &[(usize, usize)],
    light_spans: &[PassableSpan],
    used_pullback: bool,
    light_bank_anchor: Vec2,
    eff_cmdr_behind: f32,
    lateral_t: f32,
    cmdr_r: f32,
    nav: &NavGrid,
    is_hostile: &impl Fn(Vec2) -> bool,
    require_inside_active_cells: bool,
    cfg: &GameConfig,
) -> Vec2 {
    let cmdr_pad = cmdr_r + 12.0;
    let is_forbidden = |p: Vec2| {
        is_hostile(p)
            || (require_inside_active_cells
                && !point_inside_sector_line(p, active_cells, cmdr_pad, cfg))
    };
    let cmdr_poly = offset_resolved_line(active_res, -eff_cmdr_behind, cfg, 34.0);
    let cmdr_spans = if used_pullback {
        let pulled = filter_spans_to_anchor_bank(
            filter_spans_to_single_river_bank(
                offset_passable_spans(
                    light_spans,
                    -eff_cmdr_behind,
                    nav,
                    cmdr_r,
                    &is_forbidden,
                    34.0,
                    cfg,
                ),
                Some(light_bank_anchor),
                nav,
                cmdr_r,
                &is_forbidden,
            ),
            light_bank_anchor,
            nav,
            cmdr_r,
            &is_forbidden,
        );
        if pulled.is_empty() {
            filter_spans_to_anchor_bank(
                resolve_effective_spans(
                    &cmdr_poly,
                    active_res,
                    active_cells,
                    Some(light_bank_anchor),
                    nav,
                    cmdr_r,
                    &is_forbidden,
                    34.0,
                    cfg,
                )
                .0,
                light_bank_anchor,
                nav,
                cmdr_r,
                &is_forbidden,
            )
        } else {
            pulled
        }
    } else {
        filter_spans_to_anchor_bank(
            resolve_effective_spans(
                &cmdr_poly,
                active_res,
                active_cells,
                Some(light_bank_anchor),
                nav,
                cmdr_r,
                &is_forbidden,
                34.0,
                cfg,
            )
            .0,
            light_bank_anchor,
            nav,
            cmdr_r,
            &is_forbidden,
        )
    };

    let clamped_t = lateral_t.clamp(0.15, 0.85);
    let raw_pt = if !cmdr_spans.is_empty() {
        let total_len: f32 = cmdr_spans.iter().map(|s| s.length).sum();
        let target_s = total_len * clamped_t;
        let mut acc = 0.0_f32;
        let mut mid = cmdr_spans[0].sample_at(0.0).0;
        for span in &cmdr_spans {
            if target_s <= acc + span.length {
                mid = span.sample_at(target_s - acc).0;
                break;
            }
            acc += span.length;
            mid = span.sample_at(span.length).0;
        }
        mid
    } else {
        sample_polyline_at_ts(&cmdr_poly, &[clamped_t])
            .into_iter()
            .next()
            .unwrap_or(light_bank_anchor)
    };

    let mut target = clamp_to_map(raw_pt, cfg, 34.0);
    if require_inside_active_cells && !active_cells.is_empty() {
        target = clamp_point_to_sector_line(target, active_cells, cmdr_pad, cfg);
    }
    let friendly_bias = target - active_res.nearest_normal(target) * 20.0;
    let clear = clamp_to_map(
        nav.nearest_clear_point_filtered(target, cmdr_r, Some(friendly_bias), &is_forbidden),
        cfg,
        34.0,
    );
    if require_inside_active_cells && !active_cells.is_empty() {
        clamp_point_to_sector_line(clear, active_cells, cmdr_pad, cfg)
    } else {
        clear
    }
}

fn assign_rally_to_commander(
    rallying: &mut [(Entity, Vec2, f32)],
    cmdr_pos: Vec2,
    nav: &NavGrid,
    is_hostile: &impl Fn(Vec2) -> bool,
    cfg: &GameConfig,
    combat_q: &mut TerritoryCombatQuery,
) {
    if rallying.is_empty() {
        return;
    }
    rallying.sort_by_key(|(e, _, _)| e.index());
    for (idx, &(e, pos, body_r)) in rallying.iter().enumerate() {
        let (ring, pos_in_ring, ring_cap) = concentric_ring_slot(idx, 6, 6);
        let r = 34.0 + ring as f32 * 30.0;
        let angle =
            (pos_in_ring as f32 / ring_cap as f32) * std::f32::consts::TAU + ring as f32 * 0.4;
        let raw_slot = clamp_to_map(cmdr_pos + Vec2::from_angle(angle) * r, cfg, body_r + 12.0);
        let slot = clamp_to_map(
            nav.nearest_clear_point_filtered(raw_slot, body_r, Some(pos), is_hostile),
            cfg,
            body_r + 12.0,
        );
        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
            c.on_frontline = false;
            c.trench = None;
            c.move_target = Some(slot);
        }
    }
}

#[inline]
fn balanced_transit_rank_count(n: usize, span_width: f32, min_spacing: f32) -> usize {
    if n == 0 {
        return 0;
    }
    let max_per_rank = ((span_width / min_spacing.max(1.0)).floor() as usize + 1).max(1);
    n.div_ceil(max_per_rank)
}

/// Dismounts all Light Combat passengers embarked in an IFV onto clear ground around the vehicle
/// (biased slightly forward along `forward_dir`) and marks them joined to the BG formation.
#[allow(clippy::too_many_arguments)]
fn dismount_ifv_passengers(
    commands: &mut Commands,
    ifv_e: Entity,
    ifv_pos: Vec2,
    forward_dir: Vec2,
    passengers: &[Entity],
    nav: &NavGrid,
    is_hostile: &impl Fn(Vec2) -> bool,
    cfg: &GameConfig,
    combat_q: &mut TerritoryCombatQuery,
) {
    let light_r = cfg.drones.light_combat.body_radius;
    let fwd = if forward_dir.length_squared() > 0.001 {
        forward_dir.normalize()
    } else {
        Vec2::X
    };
    let perp = Vec2::new(-fwd.y, fwd.x);
    let count = passengers.len().max(1);
    for (idx, &pe) in passengers.iter().enumerate() {
        let frac = if count == 1 {
            0.0
        } else {
            (idx as f32 / (count - 1) as f32) - 0.5
        };
        let raw = clamp_to_map(
            ifv_pos + fwd * 26.0 + perp * (frac * 56.0),
            cfg,
            light_r + 8.0,
        );
        let bias = clamp_to_map(ifv_pos - fwd * 12.0, cfg, light_r + 8.0);
        let drop_pos = nav.nearest_clear_point_filtered(raw, light_r, Some(bias), is_hostile);
        commands.entity(pe).try_remove::<EmbarkedIn>();
        if let Ok((_, _, _, mut tf, _, _, mut c, _, _, _)) = combat_q.get_mut(pe) {
            tf.translation.x = drop_pos.x;
            tf.translation.y = drop_pos.y;
            c.joined_bg_formation = true;
            c.awaiting_apc_pickup = false;
            c.on_frontline = false;
            c.trench = None;
        }
    }
    if let Ok((_, _, _, _, _, _, _, (_, _, Some(mut tc), _), _, _)) = combat_q.get_mut(ifv_e) {
        tc.assigned_squad = None;
    }
}

/// Pre-column mounting coordinator: pairs available operational joined IFVs 1-to-1 with Light
/// Combat squads (`one squad per IFV`), boards LCDs within boarding range, and holds the BG
/// (Commander + IFVs + Heavies + Artillery) in place until all paired squads finish boarding
/// (or the safety timeout expires) BEFORE column movement commences.
///
type TransitIfvEntry = (Entity, Vec2, Vec<Entity>, Option<u8>, usize);

/// Returns `true` if the BG should remain paused while mounting finishes this tick.
#[allow(clippy::too_many_arguments)]
fn run_pre_column_ifv_mounting(
    commands: &mut Commands,
    cmdr_e: Entity,
    _cmdr_pos: Vec2,
    _dt: f32,
    mount_wait_timer: f32,
    lights: &mut Vec<(Entity, Vec2, Option<u8>)>,
    ifvs: &mut [TransitIfvEntry],
    heavies: &[(Entity, Vec2)],
    artys: &[(Entity, Vec2)],
    light_r: f32,
    ifv_r: f32,
    combat_q: &mut TerritoryCombatQuery,
) -> bool {
    if ifvs.is_empty() || lights.is_empty() {
        return false;
    }
    const MOUNT_TIMEOUT_SECS: f32 = 10.0;
    const MAX_MOUNT_RALLY_DIST: f32 = 700.0;
    let board_dist = ifv_r + light_r + 26.0;

    // 1. Collect squad memberships among unmounted joined Lights
    let mut squad_members: BTreeMap<u8, Vec<(Entity, Vec2)>> = BTreeMap::new();
    for &(le, lpos, sq_opt) in lights.iter() {
        if let Some(sq) = sq_opt {
            squad_members.entry(sq).or_default().push((le, lpos));
        }
    }
    if squad_members.is_empty() {
        return false;
    }

    // 2. Pair IFVs 1-to-1 with squads: preserve existing passenger/assigned squad pairings first,
    //    then assign remaining empty IFVs to the largest unmounted squads.
    let mut used_squads: HashSet<u8> = HashSet::new();
    let mut ifv_pairing: Vec<(usize, Option<u8>)> = Vec::with_capacity(ifvs.len());
    for (idx, (_, _, passengers, assigned_sq, _)) in ifvs.iter().enumerate() {
        // Infer squad from already-embarked passengers if present
        let passenger_sq = passengers.iter().find_map(|&pe| {
            combat_q
                .get(pe)
                .ok()
                .and_then(|(_, _, _, _, _, _, c, _, _, _)| c.squad_id)
        });
        let locked_sq = passenger_sq.or(*assigned_sq);
        if let Some(sq) = locked_sq
            && !used_squads.contains(&sq)
        {
            used_squads.insert(sq);
            ifv_pairing.push((idx, Some(sq)));
        } else {
            ifv_pairing.push((idx, None));
        }
    }

    let mut available_squads: Vec<(u8, usize)> = squad_members
        .iter()
        .filter(|(sq, _)| !used_squads.contains(sq))
        .map(|(&sq, members)| (sq, members.len()))
        .collect();
    // Largest unmounted squad first, deterministic tie-break by squad_id
    available_squads.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut avail_iter = available_squads.into_iter().map(|(sq, _)| sq);
    for (_, sq_slot) in &mut ifv_pairing {
        if sq_slot.is_none() {
            let idx_ref = sq_slot;
            if let Some(next_sq) = avail_iter.next() {
                used_squads.insert(next_sq);
                *idx_ref = Some(next_sq);
            }
        }
    }

    // 3. Board any paired LCDs already within boarding radius and detect if any paired LCDs are
    //    still walking up to mount their assigned IFV.
    let mut boarded_entities: HashSet<Entity> = HashSet::new();
    let mut pending_board_targets: Vec<(Entity, Vec2)> = Vec::new();
    let mut still_mounting = false;

    for &(ifv_idx, sq_opt) in &ifv_pairing {
        let Some(sq) = sq_opt else {
            continue;
        };
        let (ifv_e, ifv_pos, ref mut passengers, ref mut assigned_sq, cap) = ifvs[ifv_idx];
        *assigned_sq = Some(sq);
        if let Ok((_, _, _, _, _, _, _, (_, _, Some(mut tc), _), _, _)) = combat_q.get_mut(ifv_e) {
            tc.assigned_squad = Some(sq);
        }
        let Some(members) = squad_members.get(&sq) else {
            continue;
        };
        let mut cur_count = passengers.len();
        for &(le, lpos) in members {
            if cur_count >= cap {
                break;
            }
            let d = lpos.distance(ifv_pos);
            if d <= board_dist {
                commands.entity(le).try_insert(EmbarkedIn(ifv_e));
                if let Ok((_, _, _, mut tf, _, _, mut c, _, _, _)) = combat_q.get_mut(le) {
                    tf.translation.x = ifv_pos.x;
                    tf.translation.y = ifv_pos.y;
                    c.on_frontline = false;
                    c.trench = None;
                    c.move_target = None;
                    c.joined_bg_formation = true;
                }
                passengers.push(le);
                boarded_entities.insert(le);
                cur_count += 1;
            } else if d <= MAX_MOUNT_RALLY_DIST && mount_wait_timer < MOUNT_TIMEOUT_SECS {
                still_mounting = true;
                pending_board_targets.push((le, ifv_pos));
            }
        }
    }

    if !boarded_entities.is_empty() {
        lights.retain(|(le, _, _)| !boarded_entities.contains(le));
    }

    if !still_mounting {
        return false;
    }

    // 4. Hold the BG stationary while paired squads finish boarding their IFVs!
    if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(cmdr_e) {
        c.on_frontline = false;
        c.move_target = None;
    }
    for (ifv_e, ..) in ifvs.iter() {
        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(*ifv_e) {
            c.on_frontline = false;
            c.move_target = None;
        }
    }
    for &(he, _) in heavies {
        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(he) {
            c.on_frontline = false;
            c.move_target = None;
        }
    }
    for &(ae, _) in artys {
        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(ae) {
            c.on_frontline = false;
            c.move_target = None;
        }
    }
    for &(le, _, _) in lights.iter() {
        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(le) {
            c.on_frontline = false;
            c.trench = None;
            c.move_target = None;
        }
    }
    for (le, ifv_pos) in pending_board_targets {
        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(le) {
            c.on_frontline = false;
            c.trench = None;
            c.move_target = Some(ifv_pos);
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn assign_anchored_transit_formation(
    cmdr_pos: Vec2,
    cmdr_dest: Vec2,
    form_fwd_raw: Vec2,
    span_width: f32,
    desired_arty_behind: f32,
    prev_formation_mult: f32,
    lights: &mut [(Entity, Vec2, Option<u8>)],
    ifvs: &mut [(Entity, Vec2)],
    heavies: &mut [(Entity, Vec2)],
    artys: &mut [(Entity, Vec2)],
    light_r: f32,
    ifv_r: f32,
    heavy_r: f32,
    arty_r: f32,
    nav: &NavGrid,
    is_hostile: &impl Fn(Vec2) -> bool,
    cfg: &GameConfig,
    combat_q: &mut TerritoryCombatQuery,
) -> f32 {
    let form_fwd = if form_fwd_raw.length_squared() > 0.001 {
        form_fwd_raw.normalize()
    } else {
        Vec2::X
    };
    let form_perp = Vec2::new(-form_fwd.y, form_fwd.x);
    let delta = cmdr_dest - cmdr_pos;
    let lead_scale = prev_formation_mult.clamp(0.0, 1.0);
    let march_lead = if delta.length_squared() > 30.0 * 30.0 && lead_scale > 0.05 {
        delta.normalize() * (12.0 * lead_scale)
    } else {
        Vec2::ZERO
    };

    let light_rank_spacing = 48.0_f32;
    let ifv_rank_spacing = 52.0_f32;
    let heavy_rank_spacing = 56.0_f32;
    let min_light_sp = (light_r * 3.4).max(36.0);
    let min_ifv_sp = (ifv_r * 3.4).max(50.0);
    let min_heavy_sp = (heavy_r * 3.4).max(52.0);
    let min_arty_sp = (arty_r * 3.4).max(56.0);

    let light_ranks = balanced_transit_rank_count(lights.len(), span_width, min_light_sp);
    let ifv_ranks = balanced_transit_rank_count(ifvs.len(), span_width, min_ifv_sp);
    let heavy_ranks = balanced_transit_rank_count(heavies.len(), span_width, min_heavy_sp);
    let arty_ranks = balanced_transit_rank_count(artys.len(), span_width, min_arty_sp);

    let extra_light_back = light_ranks.saturating_sub(1) as f32 * light_rank_spacing;
    let extra_ifv_back = ifv_ranks.saturating_sub(1) as f32 * ifv_rank_spacing;
    let extra_heavy_back = heavy_ranks.saturating_sub(1) as f32 * heavy_rank_spacing;
    let cmdr_behind_arty = cfg.territory.commander_behind_artillery;
    let total_front_ahead = desired_arty_behind
        + extra_light_back
        + extra_ifv_back
        + extra_heavy_back
        + cmdr_behind_arty;
    let ifv_front_ahead = (total_front_ahead - cfg.territory.ifv_offset_behind - extra_light_back)
        .max(cmdr_behind_arty + 76.0);
    let heavy_front_ahead =
        (total_front_ahead - cfg.territory.heavy_offset_behind - extra_light_back - extra_ifv_back)
            .max(cmdr_behind_arty + 40.0);

    let snap_transit_slot = |ahead: f32, lat: f32, body_r: f32, margin: f32| -> Vec2 {
        let mut raw = clamp_to_map(
            cmdr_pos + march_lead + form_fwd * ahead + form_perp * lat,
            cfg,
            margin,
        );
        // If approaching the Hold line causes the front rank to project past it, slide strictly
        // straight back along `-form_fwd` so lateral spacing stays crisp and never bunches inward.
        if is_hostile(raw) {
            let max_steps = ((total_front_ahead + 48.0) / 16.0).ceil() as usize;
            for step in 1..=max_steps {
                let cand = clamp_to_map(raw - form_fwd * (step as f32 * 16.0), cfg, margin);
                if !is_hostile(cand) {
                    raw = cand;
                    break;
                }
            }
        }
        let lane_bias = clamp_to_map(raw - form_fwd * 40.0, cfg, margin);
        clamp_to_map(
            nav.nearest_clear_point_filtered(raw, body_r, Some(lane_bias), is_hostile),
            cfg,
            margin,
        )
    };

    let mut max_err = 0.0_f32;
    let mut sum_err = 0.0_f32;
    let mut err_cnt = 0usize;

    // Helper: assign a unit class into balanced front-to-back ranks using 2-opt non-crossing
    // slot matching and staggered lateral columns so backline classes do not stack in the same
    // columns during battle-line transit. Returns the normalized `0..1` lateral fractions used.
    let mut assign_ranked_class = |units: &mut [(Entity, Vec2)],
                                   num_ranks: usize,
                                   front_ahead: f32,
                                   rank_step: f32,
                                   body_r: f32,
                                   margin: f32,
                                   is_arty: bool,
                                   avoid_prev: &[f32],
                                   avoid_prev2: &[f32],
                                   default_shift: f32|
     -> Vec<f32> {
        let n = units.len();
        if n == 0 || num_ranks == 0 {
            return Vec::new();
        }
        let base = n / num_ranks;
        let rem = n % num_ranks;
        let mut raw_slots: Vec<Vec2> = Vec::with_capacity(n);
        let mut slots: Vec<Vec2> = Vec::with_capacity(n);
        let mut used_ts: Vec<f32> = Vec::with_capacity(n);
        for r in 0..num_ranks {
            let cnt = base + usize::from(r < rem);
            let ahead = (front_ahead - r as f32 * rank_step).max(32.0);
            let shift = if r % 2 == 1 {
                -default_shift
            } else {
                default_shift
            };
            let rank_ts = compute_staggered_row_ts(cnt, avoid_prev, avoid_prev2, shift);
            for &t in &rank_ts {
                used_ts.push(t);
                let lat = (t - 0.5) * span_width;
                raw_slots.push(clamp_to_map(
                    cmdr_pos + march_lead + form_fwd * ahead + form_perp * lat,
                    cfg,
                    margin,
                ));
                slots.push(snap_transit_slot(ahead, lat, body_r, margin));
            }
        }
        let empty_order = std::collections::HashMap::new();
        match_units_to_slots_non_crossing(units, &slots, &empty_order);

        for idx in 0..n {
            let (e, u_pos) = units[idx];
            let slot = slots[idx];
            let raw = raw_slots[idx];
            if u_pos.distance(cmdr_pos) <= 520.0 && slot.distance(raw) <= 60.0 {
                let err = u_pos.distance(slot);
                max_err = max_err.max(err);
                sum_err += err;
                err_cnt += 1;
            }
            if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                c.on_frontline = false;
                c.move_target = Some(slot);
                if is_arty {
                    let aim =
                        clamp_to_map(slot + form_fwd * (desired_arty_behind + 150.0), cfg, 24.0);
                    c.artillery_sector_target = Some(aim);
                }
            }
        }
        used_ts
    };

    let ifv_ts = assign_ranked_class(
        ifvs,
        ifv_ranks,
        ifv_front_ahead,
        ifv_rank_spacing,
        ifv_r,
        30.0,
        false,
        &[],
        &[],
        -0.04,
    );
    let heavy_ts = assign_ranked_class(
        heavies,
        heavy_ranks,
        heavy_front_ahead,
        heavy_rank_spacing,
        heavy_r,
        30.0,
        false,
        &ifv_ts,
        &[],
        0.04,
    );
    let _arty_ts = assign_ranked_class(
        artys,
        arty_ranks,
        cmdr_behind_arty,
        58.0,
        arty_r,
        34.0,
        true,
        &heavy_ts,
        &ifv_ts,
        -0.06,
    );

    // Light Combat: keep each 8-unit squad grouped together in contiguous lateral slices
    let n_lights = lights.len();
    if n_lights > 0 && light_ranks > 0 {
        let base = n_lights / light_ranks;
        let rem = n_lights % light_ranks;
        let mut slot_items: Vec<(Vec2, Vec2, f32, usize)> = Vec::with_capacity(n_lights);
        for r in 0..light_ranks {
            let cnt = base + usize::from(r < rem);
            let ahead = (total_front_ahead - r as f32 * light_rank_spacing).max(32.0);
            for col in 0..cnt {
                let lat = ((col as f32 + 0.5) / cnt as f32 - 0.5) * span_width;
                let raw = clamp_to_map(
                    cmdr_pos + march_lead + form_fwd * ahead + form_perp * lat,
                    cfg,
                    24.0,
                );
                let slot = snap_transit_slot(ahead, lat, light_r, 24.0);
                slot_items.push((slot, raw, lat, r));
            }
        }
        // Order slots by lateral coordinate so contiguous blocks form cohesive squad wedges
        slot_items.sort_by(|a, b| a.2.total_cmp(&b.2).then_with(|| a.3.cmp(&b.3)));

        type SquadTransitMember = (Entity, Vec2);
        let mut squads: BTreeMap<u8, Vec<SquadTransitMember>> = BTreeMap::new();
        for &(e, pos, sq) in lights.iter() {
            squads
                .entry(sq.unwrap_or(u8::MAX))
                .or_default()
                .push((e, pos));
        }
        let mut squad_list: Vec<(u8, f32, Vec<SquadTransitMember>)> = squads
            .into_iter()
            .map(|(sq, members)| {
                let mean_lat = members
                    .iter()
                    .map(|&(_, p)| (p - cmdr_pos).dot(form_perp))
                    .sum::<f32>()
                    / members.len().max(1) as f32;
                (sq, mean_lat, members)
            })
            .collect();
        squad_list.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

        let empty_order = std::collections::HashMap::new();
        let mut cursor = 0usize;
        for (_, _, mut members) in squad_list {
            let take_n = members.len().min(slot_items.len().saturating_sub(cursor));
            if take_n == 0 {
                break;
            }
            let slice = &slot_items[cursor..cursor + take_n];
            cursor += take_n;
            let sq_slots: Vec<Vec2> = slice.iter().map(|s| s.0).collect();
            match_units_to_slots_non_crossing(&mut members, &sq_slots, &empty_order);
            for (i, &(e, u_pos)) in members.iter().take(take_n).enumerate() {
                let slot = slice[i].0;
                let raw = slice[i].1;
                if u_pos.distance(cmdr_pos) <= 520.0 && slot.distance(raw) <= 60.0 {
                    let err = u_pos.distance(slot);
                    max_err = max_err.max(err);
                    sum_err += err;
                    err_cnt += 1;
                }
                if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                    c.on_frontline = false;
                    c.trench = None;
                    c.move_target = Some(slot);
                }
            }
        }
    }

    if err_cnt == 0 {
        1.0
    } else {
        compute_commander_formation_mult(max_err, sum_err / err_cnt as f32, false)
    }
}

/// Computes the Commander's transit pacing multiplier so escorts pull cleanly into their ordered
/// formation slots while the Commander continues advancing steadily (never halting to `0.0`, which
/// could stall near lakes or violate slowest-member march speed).
fn compute_commander_formation_mult(max_err: f32, avg_err: f32, is_column: bool) -> f32 {
    if is_column {
        // Column march: ease Commander down to 0.15 while escorts fan out into crisp ordered rows
        // (giving escorts up to +85% relative closing speed without ever stalling to 0.0), then
        // cruise smoothly at 0.94..0.97 once every rank is locked in.
        if max_err > 56.0 || avg_err > 24.0 {
            0.15
        } else if max_err > 16.0 {
            (0.15 + (56.0 - max_err) / 40.0 * 0.77).clamp(0.15, 0.92)
        } else if max_err > 8.0 {
            0.94
        } else {
            0.97
        }
    } else {
        // Standard battle-line transit: keep Commander >= 0.60 so short moves stay brisk while
        // still giving escorts up to +40% relative speed to hold crisp ranks without clumping.
        if max_err > 95.0 || avg_err > 50.0 {
            0.60
        } else if max_err > 28.0 {
            (0.60 + (95.0 - max_err) / 67.0 * 0.34).clamp(0.60, 0.94)
        } else if max_err > 14.0 {
            0.96
        } else {
            0.98
        }
    }
}

/// Smoothly rotates the column march heading toward `desired` (capped at ~0.045 rad per tick)
/// so the front of a long column wheels smoothly around corners instead of snapping sideways.
fn smooth_column_heading(prev: Option<Vec2>, desired: Vec2) -> Vec2 {
    let target = desired.normalize_or_zero();
    if target.length_squared() < 0.01 {
        return prev.unwrap_or(Vec2::X);
    }
    let Some(p_raw) = prev else {
        return target;
    };
    let p = p_raw.normalize_or_zero();
    if p.length_squared() < 0.01 {
        return target;
    }
    let cur_ang = p.y.atan2(p.x);
    let tgt_ang = target.y.atan2(target.x);
    let mut diff = tgt_ang - cur_ang;
    while diff > std::f32::consts::PI {
        diff -= std::f32::consts::TAU;
    }
    while diff < -std::f32::consts::PI {
        diff += std::f32::consts::TAU;
    }
    let max_step = 0.045_f32;
    let next_ang = cur_ang + diff.clamp(-max_step, max_step);
    Vec2::from_angle(next_ang)
}

/// Assigns `units` to `slots` starting from `prev_order` (temporal stability) and running 2-opt
/// Euclidean squared-distance swaps with hysteresis so crossing paths uncross immediately without
/// oscillating once units are aligned.
fn match_units_to_slots_non_crossing(
    units: &mut [(Entity, Vec2)],
    slots: &[Vec2],
    prev_order: &std::collections::HashMap<Entity, usize>,
) {
    let n = units.len().min(slots.len());
    if n <= 1 {
        return;
    }
    if !prev_order.is_empty() {
        units[..n]
            .sort_by_key(|&(e, _)| (prev_order.get(&e).copied().unwrap_or(usize::MAX), e.index()));
    }
    const SWAP_HYSTERESIS_SQ: f32 = 220.0;
    for _pass in 0..4 {
        let mut swapped = false;
        for i in 0..n {
            for j in (i + 1)..n {
                let pi = units[i].1;
                let pj = units[j].1;
                let si = slots[i];
                let sj = slots[j];
                let cur = pi.distance_squared(si) + pj.distance_squared(sj);
                let alt = pi.distance_squared(sj) + pj.distance_squared(si);
                if alt + SWAP_HYSTERESIS_SQ < cur {
                    units.swap(i, j);
                    swapped = true;
                }
            }
        }
        if !swapped {
            break;
        }
    }
}

/// Determines whether a transiting battle group should march in narrow long-distance column
/// formation (`> bg_column_min_sectors` away from destination) or standard battle-line formation
/// (short moves `<= bg_column_min_sectors`, or once entering the penultimate sector `cheb <= 1`).
fn should_use_column_march(
    was_in_column: bool,
    cpos: Vec2,
    target_cells: &[(usize, usize)],
    cfg: &GameConfig,
) -> bool {
    if target_cells.is_empty() {
        return false;
    }
    let cmdr_cell = sector_cell_for_pos(cpos, cfg);
    let mut min_cheb = usize::MAX;
    for &(c, r) in target_cells {
        let dc = cmdr_cell.0.abs_diff(c);
        let dr = cmdr_cell.1.abs_diff(r);
        min_cheb = min_cheb.min(dc.max(dr));
    }
    if min_cheb <= 1 {
        return false;
    }
    if was_in_column {
        return true;
    }
    exceeds_column_sector_distance(cpos, target_cells, None, cfg)
}

/// Computes a smooth travel heading for a column-marching battle group from the Commander's active
/// navigation path (looking ~96u ahead along waypoints/portals), falling back to direct destination.
fn column_heading_from_path(
    cpos: Vec2,
    dest: Vec2,
    nav_path: Option<&NavPath>,
    fallback_fwd: Vec2,
) -> Vec2 {
    if let Some(np) = nav_path {
        let mut fallback_wp = None;
        for &wp in np.waypoints.iter().chain(np.macro_portals.iter()) {
            let d_sq = wp.distance_squared(cpos);
            if d_sq >= 96.0 * 96.0 {
                return (wp - cpos).normalize();
            }
            if d_sq >= 18.0 * 18.0 {
                fallback_wp = Some(wp);
            }
        }
        if let Some(wp) = fallback_wp {
            let v = wp - cpos;
            if v.length_squared() > 0.01 {
                return v.normalize();
            }
        }
    }
    let to_dest = dest - cpos;
    if to_dest.length_squared() > 16.0 {
        to_dest.normalize()
    } else if fallback_fwd.length_squared() > 0.001 {
        fallback_fwd.normalize()
    } else {
        Vec2::X
    }
}

/// Narrow, elongated road-friendly travel column anchored on the Commander at the rear.
/// Preserves the standard front-to-back unit-type order:
/// Light Combat (front, unmounted squads) -> IFV -> Heavy Combat -> Artillery -> Commander (rear anchor).
///
/// Uses persistent slot ordering (`existing_slot_order`) so units never swap slots mid-march,
/// generous collision-free grid spacing (`32..48u`), and returns `(commander_formation_mult,
/// updated_slot_order)` so the Commander holds briefly while escorts lock into neat rows.
#[allow(clippy::too_many_arguments)]
fn assign_anchored_column_formation(
    cmdr_pos: Vec2,
    cmdr_dest: Vec2,
    col_fwd_raw: Vec2,
    desired_arty_behind: f32,
    prev_formation_mult: f32,
    existing_slot_order: &[Entity],
    lights: &mut [(Entity, Vec2, Option<u8>)],
    ifvs: &mut [(Entity, Vec2)],
    heavies: &mut [(Entity, Vec2)],
    artys: &mut [(Entity, Vec2)],
    light_r: f32,
    ifv_r: f32,
    heavy_r: f32,
    arty_r: f32,
    nav: &NavGrid,
    is_hostile: &impl Fn(Vec2) -> bool,
    cfg: &GameConfig,
    combat_q: &mut TerritoryCombatQuery,
) -> (f32, Vec<Entity>) {
    let col_fwd = if col_fwd_raw.length_squared() > 0.001 {
        col_fwd_raw.normalize()
    } else {
        Vec2::X
    };
    let col_perp = Vec2::new(-col_fwd.y, col_fwd.x);
    let delta = cmdr_dest - cmdr_pos;
    let lead_scale = prev_formation_mult.clamp(0.0, 1.0);
    // Keep slots stationary (lead = 0) while the Commander pauses to let the column form up;
    // add a small forward lead once the column is cruising smoothly.
    let march_lead = if delta.length_squared() > 30.0 * 30.0 && lead_scale > 0.05 {
        col_fwd * (14.0 * lead_scale)
    } else {
        Vec2::ZERO
    };

    // Crisp collision-free spacing (~12px clear air gap between neighboring bodies) in a compact
    // narrow column, scaled from each unit's actual `body_radius` so ranks never overlap.
    let cmdr_r = cfg.drones.commander.body_radius;
    let arty_max_abreast = 2usize;
    let heavy_max_abreast = 2usize;
    let ifv_max_abreast = 2usize;
    let light_max_abreast = 3usize;
    let arty_lat_step = (arty_r * 2.65).max(42.0);
    let heavy_lat_step = (heavy_r * 2.75).max(38.0);
    let ifv_lat_step = (ifv_r * 2.75).max(38.0);
    let light_lat_step = (light_r * 3.0).max(30.0);
    let arty_rank_step = (arty_r * 2.55).max(42.0);
    let heavy_rank_step = (heavy_r * 2.55).max(38.0);
    let ifv_rank_step = (ifv_r * 2.55).max(38.0);
    let light_rank_step = (light_r * 3.0).max(30.0);

    let arty_ranks = artys.len().div_ceil(arty_max_abreast);
    let heavy_ranks = heavies.len().div_ceil(heavy_max_abreast);
    let ifv_ranks = ifvs.len().div_ceil(ifv_max_abreast);
    let light_ranks = lights.len().div_ceil(light_max_abreast);

    let arty_back_ahead = (cmdr_r + arty_r + 14.0).max(38.0);
    let arty_front_ahead = if arty_ranks > 0 {
        arty_back_ahead + (arty_ranks - 1) as f32 * arty_rank_step
    } else {
        arty_back_ahead
    };
    let heavy_back_ahead = if arty_ranks > 0 {
        arty_front_ahead + (arty_r + heavy_r + 12.0).max(40.0)
    } else {
        (cmdr_r + heavy_r + 14.0).max(40.0)
    };
    let heavy_front_ahead = if heavy_ranks > 0 {
        heavy_back_ahead + (heavy_ranks - 1) as f32 * heavy_rank_step
    } else {
        heavy_back_ahead
    };
    let ifv_back_ahead = if heavy_ranks > 0 {
        heavy_front_ahead + (heavy_r + ifv_r + 12.0).max(38.0)
    } else if arty_ranks > 0 {
        arty_front_ahead + (arty_r + ifv_r + 12.0).max(38.0)
    } else {
        (cmdr_r + ifv_r + 14.0).max(38.0)
    };
    let ifv_front_ahead = if ifv_ranks > 0 {
        ifv_back_ahead + (ifv_ranks - 1) as f32 * ifv_rank_step
    } else {
        ifv_back_ahead
    };
    let light_back_ahead = if ifv_ranks > 0 {
        ifv_front_ahead + (ifv_r + light_r + 12.0).max(36.0)
    } else if heavy_ranks > 0 {
        heavy_front_ahead + (heavy_r + light_r + 12.0).max(36.0)
    } else if arty_ranks > 0 {
        arty_front_ahead + (arty_r + light_r + 12.0).max(36.0)
    } else {
        (cmdr_r + light_r + 14.0).max(36.0)
    };
    let light_front_ahead = if light_ranks > 0 {
        light_back_ahead + (light_ranks - 1) as f32 * light_rank_step
    } else {
        light_back_ahead
    };
    let total_col_len = light_front_ahead + 32.0;

    let snap_col_slot = |ahead: f32, lat: f32, body_r: f32, margin: f32| -> Vec2 {
        let mut raw = clamp_to_map(
            cmdr_pos + march_lead + col_fwd * ahead + col_perp * lat,
            cfg,
            margin,
        );
        if is_hostile(raw) {
            let max_steps = ((total_col_len + 48.0) / 16.0).ceil() as usize;
            for step in 1..=max_steps {
                let cand = clamp_to_map(raw - col_fwd * (step as f32 * 16.0), cfg, margin);
                if !is_hostile(cand) {
                    raw = cand;
                    break;
                }
            }
        }
        let lane_bias = clamp_to_map(raw - col_fwd * 32.0, cfg, margin);
        clamp_to_map(
            nav.nearest_clear_point_filtered(raw, body_r, Some(lane_bias), is_hostile),
            cfg,
            margin,
        )
    };

    let order_index: std::collections::HashMap<Entity, usize> = existing_slot_order
        .iter()
        .enumerate()
        .map(|(i, &e)| (e, i))
        .collect();
    let mut new_slot_order: Vec<Entity> =
        Vec::with_capacity(artys.len() + heavies.len() + ifvs.len() + lights.len());
    let mut max_err = 0.0_f32;
    let mut sum_err = 0.0_f32;
    let mut err_cnt = 0usize;

    let mut assign_col_class = |units: &mut [(Entity, Vec2)],
                                num_ranks: usize,
                                max_abreast: usize,
                                front_ahead: f32,
                                rank_step: f32,
                                lat_step: f32,
                                body_r: f32,
                                margin: f32,
                                is_arty: bool| {
        let n = units.len();
        if n == 0 || num_ranks == 0 {
            return;
        }
        let mut raw_slots: Vec<Vec2> = Vec::with_capacity(n);
        let mut slots: Vec<Vec2> = Vec::with_capacity(n);
        let mut offset = 0usize;
        for r in 0..num_ranks {
            let cnt = (n - offset).min(max_abreast);
            offset += cnt;
            let ahead = (front_ahead - r as f32 * rank_step).max(36.0);
            for col in 0..cnt {
                let lat = (col as f32 - (cnt as f32 - 1.0) * 0.5) * lat_step;
                let raw = clamp_to_map(
                    cmdr_pos + march_lead + col_fwd * ahead + col_perp * lat,
                    cfg,
                    margin,
                );
                raw_slots.push(raw);
                slots.push(snap_col_slot(ahead, lat, body_r, margin));
            }
        }

        match_units_to_slots_non_crossing(units, &slots, &order_index);

        for idx in 0..n {
            let (e, u_pos) = units[idx];
            let slot = slots[idx];
            let raw = raw_slots[idx];
            new_slot_order.push(e);
            if u_pos.distance(cmdr_pos) <= 560.0 && slot.distance(raw) <= 60.0 {
                let err = u_pos.distance(slot);
                max_err = max_err.max(err);
                sum_err += err;
                err_cnt += 1;
            }
            if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                c.on_frontline = false;
                c.move_target = Some(slot);
                if is_arty {
                    let aim =
                        clamp_to_map(slot + col_fwd * (desired_arty_behind + 150.0), cfg, 24.0);
                    c.artillery_sector_target = Some(aim);
                }
            }
        }
    };

    assign_col_class(
        artys,
        arty_ranks,
        arty_max_abreast,
        arty_front_ahead,
        arty_rank_step,
        arty_lat_step,
        arty_r,
        34.0,
        true,
    );
    assign_col_class(
        heavies,
        heavy_ranks,
        heavy_max_abreast,
        heavy_front_ahead,
        heavy_rank_step,
        heavy_lat_step,
        heavy_r,
        30.0,
        false,
    );
    assign_col_class(
        ifvs,
        ifv_ranks,
        ifv_max_abreast,
        ifv_front_ahead,
        ifv_rank_step,
        ifv_lat_step,
        ifv_r,
        30.0,
        false,
    );

    // Unmounted Lights in column march: keep each squad together in contiguous rank blocks
    let n_lights = lights.len();
    if n_lights > 0 && light_ranks > 0 {
        let mut raw_slots: Vec<Vec2> = Vec::with_capacity(n_lights);
        let mut slots: Vec<Vec2> = Vec::with_capacity(n_lights);
        let mut offset = 0usize;
        for r in 0..light_ranks {
            let cnt = (n_lights - offset).min(light_max_abreast);
            offset += cnt;
            let ahead = (light_front_ahead - r as f32 * light_rank_step).max(36.0);
            for col in 0..cnt {
                let lat = (col as f32 - (cnt as f32 - 1.0) * 0.5) * light_lat_step;
                raw_slots.push(clamp_to_map(
                    cmdr_pos + march_lead + col_fwd * ahead + col_perp * lat,
                    cfg,
                    24.0,
                ));
                slots.push(snap_col_slot(ahead, lat, light_r, 24.0));
            }
        }
        let mut squads: BTreeMap<u8, Vec<(Entity, Vec2)>> = BTreeMap::new();
        for &(e, pos, sq) in lights.iter() {
            squads
                .entry(sq.unwrap_or(u8::MAX))
                .or_default()
                .push((e, pos));
        }
        let mut cursor = 0usize;
        for (_, mut members) in squads {
            let take_n = members.len().min(slots.len().saturating_sub(cursor));
            if take_n == 0 {
                break;
            }
            let sq_slots = &slots[cursor..cursor + take_n];
            let sq_raw = &raw_slots[cursor..cursor + take_n];
            cursor += take_n;
            match_units_to_slots_non_crossing(&mut members, sq_slots, &order_index);
            for idx in 0..take_n {
                let (e, u_pos) = members[idx];
                let slot = sq_slots[idx];
                let raw = sq_raw[idx];
                new_slot_order.push(e);
                if u_pos.distance(cmdr_pos) <= 560.0 && slot.distance(raw) <= 60.0 {
                    let err = u_pos.distance(slot);
                    max_err = max_err.max(err);
                    sum_err += err;
                    err_cnt += 1;
                }
                if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                    c.on_frontline = false;
                    c.trench = None;
                    c.move_target = Some(slot);
                }
            }
        }
    }

    let mult = if err_cnt == 0 {
        1.0
    } else {
        compute_commander_formation_mult(max_err, sum_err / err_cnt as f32, true)
    };
    (mult, new_slot_order)
}

/// Maps linear slot index `idx` into `(ring_index, slot_in_ring, slots_in_that_ring)`.
fn concentric_ring_slot(
    mut idx: usize,
    first_ring_cap: usize,
    ring_growth: usize,
) -> (usize, usize, usize) {
    let mut ring = 0usize;
    let mut cap = first_ring_cap.max(4);
    while idx >= cap {
        idx -= cap;
        ring += 1;
        cap += ring_growth;
    }
    (ring, idx, cap)
}

/// Minimum distance from `p` to any segment of a polyline (open or closed).
#[cfg(test)]
fn dist_to_polyline(p: Vec2, pts: &[Vec2], is_closed: bool) -> f32 {
    nearest_point_on_polyline(p, pts, is_closed).1
}

/// Returns `(closest_point, distance)` from `p` to any segment of a polyline (open or closed).
fn nearest_point_on_polyline(p: Vec2, pts: &[Vec2], is_closed: bool) -> (Vec2, f32) {
    if pts.is_empty() {
        return (p, f32::MAX);
    }
    if pts.len() == 1 {
        return (pts[0], p.distance(pts[0]));
    }
    let seg_count = if is_closed { pts.len() } else { pts.len() - 1 };
    let mut best_sq = f32::MAX;
    let mut best_pt = pts[0];
    for i in 0..seg_count {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        let ab = b - a;
        let len_sq = ab.length_squared();
        let closest = if len_sq > 0.0001 {
            a + ab * ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0)
        } else {
            a
        };
        let d_sq = p.distance_squared(closest);
        if d_sq < best_sq {
            best_sq = d_sq;
            best_pt = closest;
        }
    }
    (best_pt, best_sq.sqrt())
}

/// Samples a point at Euclidean arc-length `target_d` along a polyline.
fn sample_polyline_at(pts: &[Vec2], seg_lens: &[f32], is_closed: bool, target_d: f32) -> Vec2 {
    if pts.is_empty() {
        return Vec2::ZERO;
    }
    if pts.len() == 1 || seg_lens.is_empty() {
        return pts[0];
    }
    let seg_count = if is_closed { pts.len() } else { pts.len() - 1 };
    let clamped_d = target_d.max(0.0);
    let mut accum = 0.0_f32;
    for i in 0..seg_count {
        let len = seg_lens[i];
        if accum + len >= clamped_d || i + 1 == seg_count {
            let local_t = if len > 0.001 {
                ((clamped_d - accum) / len).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            return a.lerp(b, local_t);
        }
        accum += len;
    }
    *pts.last().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle_groups::is_beyond_resolved_hold_line;

    #[test]
    fn territory_is_persistent_and_only_changes_on_enemy_capture() {
        let cfg = GameConfig::load_from_disk();
        let mut ts = TerritoryState::new(&cfg);
        let idx = (ts.rows / 2) * ts.cols + (ts.cols / 2);

        // Blue claims cell
        ts.blue_exertion[idx] = 1.0;
        ts.red_exertion[idx] = 0.0;
        if ts.blue_exertion[idx] > ts.red_exertion[idx] + 0.08 && ts.blue_exertion[idx] > 0.18 {
            ts.owners[idx] = Some(Faction::Blue);
        }
        assert_eq!(ts.owners[idx], Some(Faction::Blue));

        // Drones move away -> exertion drops to 0, but ownership MUST remain Blue (never None)
        ts.blue_exertion[idx] = 0.0;
        ts.red_exertion[idx] = 0.0;
        if ts.blue_exertion[idx] > ts.red_exertion[idx] + 0.08 && ts.blue_exertion[idx] > 0.18 {
            ts.owners[idx] = Some(Faction::Blue);
        } else if ts.red_exertion[idx] > ts.blue_exertion[idx] + 0.08 && ts.red_exertion[idx] > 0.18
        {
            ts.owners[idx] = Some(Faction::Red);
        }
        assert_eq!(ts.owners[idx], Some(Faction::Blue));

        // Enemy exerts stronger control -> cell flips to Red
        ts.red_exertion[idx] = 1.2;
        if ts.red_exertion[idx] > ts.blue_exertion[idx] + 0.08 && ts.red_exertion[idx] > 0.18 {
            ts.owners[idx] = Some(Faction::Red);
        }
        assert_eq!(ts.owners[idx], Some(Faction::Red));
    }

    fn make_territory_test_app() -> App {
        use bevy::time::TimeUpdateStrategy;
        use std::time::Duration;

        let cfg = GameConfig::load_from_disk();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(
                0.3,
            )))
            .insert_resource(cfg.clone())
            .insert_resource(SimSpeed::default())
            .insert_resource(MatchOutcome::Playing)
            .insert_resource(NavGrid::new(&cfg))
            .add_plugins(TerritoryPlugin);
        app.update();
        app
    }

    fn spawn_deployed_hub(app: &mut App, faction: Faction, pos: Vec2, cfg: &GameConfig) {
        let hstate = HubState {
            mode: HubMode::Building,
            ..Default::default()
        };
        app.world_mut().spawn((
            faction,
            Drone {
                kind: DroneKind::Hub,
            },
            Transform::from_translation(pos.extend(1.0)),
            hstate,
            Health::new(cfg.drones.hub.max_health),
            Power::new(cfg.drones.hub.max_power),
            Inventory::new(cfg.drones.hub.storage_capacity),
        ));
    }

    fn spawn_ready_light_drone(
        app: &mut App,
        faction: Faction,
        pos: Vec2,
        cfg: &GameConfig,
    ) -> Entity {
        let mut combat = CombatUnit::new(
            DroneKind::LightCombat,
            cfg.drones.light_combat.storage_capacity,
        );
        combat.ammo = combat.max_ammo;
        combat.ready_to_deploy = true;
        app.world_mut()
            .spawn((
                faction,
                Drone {
                    kind: DroneKind::LightCombat,
                },
                Transform::from_translation(pos.extend(2.0)),
                Health::new(cfg.drones.light_combat.max_health),
                Power::new(cfg.drones.light_combat.max_power),
                combat,
            ))
            .id()
    }

    #[test]
    fn captured_enemy_hub_territory_never_reforms_without_enemy_units() {
        let cfg = GameConfig::load_from_disk();
        let mut app = make_territory_test_app();
        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);
        spawn_deployed_hub(&mut app, Faction::Blue, blue_hub, &cfg);
        spawn_deployed_hub(&mut app, Faction::Red, red_hub, &cfg);

        // Initial tick claims Red's starting Hub territory once
        app.update();
        let probe = Vec2::new(red_hub.x - 180.0, 0.0);
        assert_eq!(
            app.world().resource::<TerritoryState>().owner_at(probe),
            Some(Faction::Red)
        );

        // Simulate Blue's connected advance reaching up to Red's Hub before capturing `probe`
        // (represents territory physically captured by Blue drones marching east from Blue's Hub)
        {
            let mut ts = app.world_mut().resource_mut::<TerritoryState>();
            let cols = ts.cols;
            let rows = ts.rows;
            let cell = ts.cell_size;
            let hw = ts.map_width * 0.5;
            let hh = ts.map_height * 0.5;
            for cy in 0..rows {
                let wy = (cy as f32 + 0.5) * cell - hh;
                if wy.abs() > 160.0 {
                    continue;
                }
                for cx in 0..cols {
                    let wx = (cx as f32 + 0.5) * cell - hw;
                    if wx >= blue_hub.x && wx <= probe.x - cell {
                        let idx = cy * cols + cx;
                        ts.owners[idx] = Some(Faction::Blue);
                    }
                }
            }
        }

        // Blue Light Combat drone sweeps through `probe` and captures it
        let blue_drone = spawn_ready_light_drone(&mut app, Faction::Blue, probe, &cfg);
        app.update();
        assert_eq!(
            app.world().resource::<TerritoryState>().owner_at(probe),
            Some(Faction::Blue)
        );

        // Blue drone advances far east past Red's Hub (> light_drone_exertion_radius away),
        // with Red's Hub still alive and zero Red combat drones present.
        let far_east = Vec2::new(cfg.map.width * 0.5 - 60.0, 0.0);
        app.world_mut()
            .get_mut::<Transform>(blue_drone)
            .unwrap()
            .translation = far_east.extend(2.0);
        for _ in 0..20 {
            app.update();
        }
        assert_eq!(
            app.world().resource::<TerritoryState>().owner_at(probe),
            Some(Faction::Blue),
            "Captured territory behind Blue's front must not revert to Red without enemy combat units"
        );

        // Only when an actual Red Light Combat drone moves onto `probe` may it revert to Red
        spawn_ready_light_drone(&mut app, Faction::Red, probe, &cfg);
        app.update();
        assert_eq!(
            app.world().resource::<TerritoryState>().owner_at(probe),
            Some(Faction::Red)
        );
    }

    #[test]
    fn territory_border_segments_never_extend_outside_map_bounds() {
        let cfg = GameConfig::load_from_disk();
        let mut ts = TerritoryState::new(&cfg);
        let hw = cfg.map.width * 0.5;
        let hh = cfg.map.height * 0.5;

        // Claim the top row, bottom row, and right column (which used to protrude past +hh/+hw
        // because 2400/64 and 3600/64 are non-integers).
        for cx in 0..ts.cols {
            if cx % 2 == 0 {
                let top = (ts.rows - 1) * ts.cols + cx;
                let bot = cx;
                ts.owners[top] = Some(Faction::Blue);
                ts.owners[bot] = Some(Faction::Blue);
            }
        }
        for cy in 0..ts.rows {
            if cy % 2 == 0 {
                let right = cy * ts.cols + (ts.cols - 1);
                ts.owners[right] = Some(Faction::Blue);
            }
        }

        let segs = extract_border_segments(
            &ts.owners,
            ts.cols,
            ts.rows,
            ts.cell_size,
            hw,
            hh,
            Faction::Blue,
        );
        assert!(!segs.is_empty());
        for (a, b) in segs {
            assert!(
                a.x >= -hw - 0.01 && a.x <= hw + 0.01 && a.y >= -hh - 0.01 && a.y <= hh + 0.01,
                "Border segment start {:?} extends past map bounds ({}, {})",
                a,
                hw,
                hh
            );
            assert!(
                b.x >= -hw - 0.01 && b.x <= hw + 0.01 && b.y >= -hh - 0.01 && b.y <= hh + 0.01,
                "Border segment end {:?} extends past map bounds ({}, {})",
                b,
                hw,
                hh
            );
        }
    }

    #[test]
    fn isolated_undefended_edge_pockets_decay_while_defended_and_connected_persist() {
        let cfg = GameConfig::load_from_disk();
        let mut app = make_territory_test_app();
        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);
        spawn_deployed_hub(&mut app, Faction::Blue, blue_hub, &cfg);
        spawn_deployed_hub(&mut app, Faction::Red, red_hub, &cfg);
        app.update();

        // Fill right half of map with Red territory, then plant two isolated Blue edge pockets
        // on the top wall:
        // 1. Undefended pocket at (cx = 30..=31, top row) -> MUST decay into Red!
        // 2. Defended pocket at (cx = 40..=41, top row) with a Blue LightCombat drone -> MUST persist!
        let (undefended_pos, defended_pos) = {
            let mut ts = app.world_mut().resource_mut::<TerritoryState>();
            let cols = ts.cols;
            let rows = ts.rows;
            let hw = ts.map_width * 0.5;
            let hh = ts.map_height * 0.5;
            let cell = ts.cell_size;
            for cy in 0..rows {
                for cx in (cols / 2)..cols {
                    ts.owners[cy * cols + cx] = Some(Faction::Red);
                }
            }
            let top = rows - 1;
            let p1 = (cols * 5) / 8;
            let p2 = (cols * 3) / 4;
            ts.owners[top * cols + p1] = Some(Faction::Blue);
            ts.owners[top * cols + p1 + 1] = Some(Faction::Blue);

            ts.owners[top * cols + p2] = Some(Faction::Blue);
            ts.owners[top * cols + p2 + 1] = Some(Faction::Blue);

            let up = Vec2::new(((p1 as f32 + 0.5) * cell) - hw, hh - 16.0);
            let dp = Vec2::new(((p2 as f32 + 0.5) * cell) - hw, hh - 16.0);
            (up, dp)
        };

        // Place an active Blue Light Combat drone defending only the second pocket
        spawn_ready_light_drone(&mut app, Faction::Blue, defended_pos, &cfg);

        // Step well past `pocket_decay_time` (2.0s; each step is 0.3s -> 15 steps = 4.5s)
        for _ in 0..15 {
            app.update();
        }

        let ts = app.world().resource::<TerritoryState>();
        assert_eq!(
            ts.owner_at(undefended_pos),
            Some(Faction::Red),
            "Isolated undefended Blue edge pocket surrounded by Red should decay into Red"
        );
        assert_eq!(
            ts.owner_at(defended_pos),
            Some(Faction::Blue),
            "Isolated Blue pocket actively defended by a Blue unit must NOT decay"
        );
        assert_eq!(
            ts.owner_at(blue_hub),
            Some(Faction::Blue),
            "Connected Blue territory around Blue's Hub must NOT decay"
        );
    }

    #[test]
    fn movement_stances_control_hold_slow_rapid_advance_and_retreat() {
        let cfg = GameConfig::load_from_disk();
        let mut app = make_territory_test_app();
        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);
        spawn_deployed_hub(&mut app, Faction::Blue, blue_hub, &cfg);
        spawn_deployed_hub(&mut app, Faction::Red, red_hub, &cfg);
        app.update();

        // Spawn 1 Commander + 16 armed Blue Light Combat drones along the front (auto-assigned to BG 1)
        let mut drones = Vec::new();
        {
            let mut c_cu =
                CombatUnit::new(DroneKind::Commander, cfg.drones.commander.storage_capacity);
            c_cu.ammo = c_cu.max_ammo;
            c_cu.ready_to_deploy = true;
            let ce = app
                .world_mut()
                .spawn((
                    Faction::Blue,
                    Drone {
                        kind: DroneKind::Commander,
                    },
                    Transform::from_translation(
                        Vec2::new(blue_hub.x + cfg.territory.hub_initial_radius - 160.0, 0.0)
                            .extend(2.0),
                    ),
                    Health::new(cfg.drones.commander.max_health),
                    Fuel::new(cfg.drones.commander.max_power),
                    c_cu,
                ))
                .id();
            drones.push(ce);
        }
        for i in 0..16 {
            let y = -120.0 + (i as f32 / 15.0) * 240.0;
            drones.push(spawn_ready_light_drone(
                &mut app,
                Faction::Blue,
                Vec2::new(blue_hub.x + cfg.territory.hub_initial_radius, y),
                &cfg,
            ));
        }

        let step_and_follow = |app: &mut App, drones: &[Entity], ticks: usize| {
            for _ in 0..ticks {
                app.update();
                let targets: Vec<(Entity, Option<Vec2>)> = drones
                    .iter()
                    .map(|&e| (e, app.world().get::<CombatUnit>(e).unwrap().move_target))
                    .collect();
                for (e, tgt) in targets {
                    if let Some(t) = tgt {
                        app.world_mut().get_mut::<Transform>(e).unwrap().translation =
                            t.extend(2.0);
                    }
                }
            }
        };

        let mean_x = |app: &App, drones: &[Entity]| -> f32 {
            drones
                .iter()
                .map(|&e| app.world().get::<Transform>(e).unwrap().translation.x)
                .sum::<f32>()
                / drones.len() as f32
        };

        // 1. Default BG 1 stance is Hold -> frontline does not advance
        step_and_follow(&mut app, &drones, 5);
        assert_eq!(
            app.world()
                .resource::<BattleGroupsState>()
                .group(Faction::Blue, 1)
                .unwrap()
                .stance,
            MovementStance::Hold
        );
        let x_start = mean_x(&app, &drones);
        step_and_follow(&mut app, &drones, 15);
        let x_after_hold = mean_x(&app, &drones);
        assert!(
            (x_after_hold - x_start).abs() < 2.0,
            "Hold stance should keep BG 1 fixed ({:.1} vs {:.1})",
            x_start,
            x_after_hold
        );

        // 2. Advancing happens by assigning a new forward Hold sector line
        let (hub_col, hub_row) = sector_cell_for_pos(blue_hub, &cfg);
        let fwd_col = (hub_col + 3).min(crate::battle_groups::sector_grid_dims(&cfg).0 - 2);
        assert!(
            app.world_mut()
                .resource_mut::<BattleGroupsState>()
                .set_group_hold_line(
                    Faction::Blue,
                    1,
                    vec![(fwd_col, hub_row)],
                    Some(blue_hub),
                    &cfg,
                )
        );
        step_and_follow(&mut app, &drones, 10);
        let x_after_advance = mean_x(&app, &drones);
        assert!(
            x_after_advance > x_after_hold + 200.0,
            "Assigning a forward Hold sector should advance BG 1 ({:.1} -> {:.1})",
            x_after_hold,
            x_after_advance
        );

        // 3. Retreat (no Retreat sector line set) -> pulls BG 1 back around the Hub
        app.world_mut()
            .resource_mut::<BattleGroupsState>()
            .set_group_stance(Faction::Blue, 1, MovementStance::Retreat);
        step_and_follow(&mut app, &drones, 10);
        let x_after_retreat = mean_x(&app, &drones);
        assert!(
            x_after_retreat < x_after_advance - 200.0,
            "Retreat stance should pull BG 1 back toward Hub ({:.1} -> {:.1})",
            x_after_advance,
            x_after_retreat
        );
    }

    #[test]
    fn battle_groups_enforce_caps_75_percent_threshold_heaviest_losses_first_and_sector_exclusivity()
     {
        use crate::battle_groups::{
            extend_sector_draft_orthogonally, is_contiguous_sector_line, sector_cell_for_pos,
        };

        let cfg = GameConfig::load_from_disk();
        let blue_hub = Vec2::new(-4000.0, 0.0);
        let (hub_col, hub_row) = sector_cell_for_pos(blue_hub, &cfg);
        let hold_col = hub_col + 5;
        let retreat_col = hub_col + 2;

        // 1. Only Commanders can create Battle Groups: Light/Heavy/Artillery with 0 Commanders
        //    must NOT create a BG (they return None and idle at home in reserve).
        let mut bgs = BattleGroupsState::new();
        assert_eq!(
            bgs.assign_unit_to_group(Faction::Blue, DroneKind::LightCombat, &cfg),
            None,
            "LightCombat must NOT create a new battle group when no groups exist"
        );
        assert_eq!(
            bgs.assign_unit_to_group(Faction::Blue, DroneKind::HeavyCombat, &cfg),
            None,
            "HeavyCombat must NOT create a new battle group when no groups exist"
        );
        assert_eq!(
            bgs.assign_unit_to_group(Faction::Blue, DroneKind::Artillery, &cfg),
            None,
            "Artillery must NOT create a new battle group when no groups exist"
        );
        assert_eq!(bgs.blue_groups.len(), 0);

        // First Commander creates BG 1!
        assert_eq!(
            bgs.assign_unit_to_group(Faction::Blue, DroneKind::Commander, &cfg),
            Some(1),
            "First Commander must create BG 1"
        );
        assert_eq!(bgs.blue_groups.len(), 1);

        // First `max_light_combat` Lights fill BG 1 up to cap; excess Lights do NOT create BG 2!
        let light_thresh = cfg.battle_groups.light_threshold_count();
        let expected_thresh = ((cfg.battle_groups.max_light_combat as f32)
            * cfg.battle_groups.spawn_new_group_threshold)
            .ceil() as usize;
        assert_eq!(light_thresh, expected_thresh);
        for _ in 0..cfg.battle_groups.max_light_combat {
            assert_eq!(
                bgs.assign_unit_to_group(Faction::Blue, DroneKind::LightCombat, &cfg),
                Some(1)
            );
        }
        assert_eq!(
            bgs.assign_unit_to_group(Faction::Blue, DroneKind::LightCombat, &cfg),
            None,
            "Excess LightCombat beyond BG 1 cap must NOT create BG 2 without a Commander"
        );
        assert_eq!(bgs.blue_groups.len(), 1);
        assert!(!bgs.blue_groups[0].is_below_light_threshold(&cfg));

        // Heavy and Artillery fill BG 1 up to their per-type caps (5H / 2A), and excess returns None.
        for _ in 0..cfg.battle_groups.max_heavy_combat {
            assert_eq!(
                bgs.assign_unit_to_group(Faction::Blue, DroneKind::HeavyCombat, &cfg),
                Some(1)
            );
        }
        assert_eq!(
            bgs.assign_unit_to_group(Faction::Blue, DroneKind::HeavyCombat, &cfg),
            None,
            "Excess HeavyCombat beyond BG 1 cap must NOT create BG 2"
        );
        for _ in 0..cfg.battle_groups.max_artillery {
            assert_eq!(
                bgs.assign_unit_to_group(Faction::Blue, DroneKind::Artillery, &cfg),
                Some(1)
            );
        }
        assert_eq!(
            bgs.assign_unit_to_group(Faction::Blue, DroneKind::Artillery, &cfg),
            None,
            "Excess Artillery beyond BG 1 cap must NOT create BG 2"
        );
        assert_eq!(bgs.blue_groups.len(), 1);

        // If BG 1 has a Commander vacancy, a new Commander fills that vacancy instead of creating BG 2!
        bgs.blue_groups[0].commander_count = 0;
        assert_eq!(
            bgs.assign_unit_to_group(Faction::Blue, DroneKind::Commander, &cfg),
            Some(1),
            "New Commander must fill an existing BG vacancy before forming a new BG"
        );
        assert_eq!(bgs.blue_groups.len(), 1);

        // With no Commander vacancies in existing BGs, the next Commander creates BG 2!
        assert_eq!(
            bgs.assign_unit_to_group(Faction::Blue, DroneKind::Commander, &cfg),
            Some(2),
            "Commander with no existing vacancies must create BG 2"
        );
        assert_eq!(bgs.blue_groups.len(), 2);
        assert_eq!(
            bgs.assign_unit_to_group(Faction::Blue, DroneKind::LightCombat, &cfg),
            Some(2)
        );

        // 2. Per-type fewest-first priority:
        //    - Heavy/Artillery go to BG 2 (0H / 0A) while BG 1 is at 5H / 2A.
        //    - Simulate BG 1 losing 2 Heavies (3H) and BG 2 having 4H -> next Heavy goes to BG 1 (fewest)!
        //    - Simulate BG 1 losing 10 Lights (5L) while BG 2 has 1L -> first 4 Lights go to BG 2 (fewest)!
        for _ in 0..4 {
            assert_eq!(
                bgs.assign_unit_to_group(Faction::Blue, DroneKind::HeavyCombat, &cfg),
                Some(2)
            );
        }
        bgs.blue_groups[0].heavy_count = 3;
        assert_eq!(
            bgs.assign_unit_to_group(Faction::Blue, DroneKind::HeavyCombat, &cfg),
            Some(1),
            "Existing BG with fewest Heavies (BG 1: 3H vs BG 2: 4H) must get next Heavy"
        );
        assert_eq!(
            bgs.assign_unit_to_group(Faction::Blue, DroneKind::Artillery, &cfg),
            Some(2),
            "Existing BG with fewest Artillery (BG 2: 0A vs BG 1: 2A) must get next Artillery"
        );

        bgs.blue_groups[0].light_count = 5;
        // BG 2 has 1 Light, BG 1 has 5 Lights -> next 4 Lights go to BG 2 (bringing it to 5)
        for _ in 0..4 {
            assert_eq!(
                bgs.assign_unit_to_group(Faction::Blue, DroneKind::LightCombat, &cfg),
                Some(2),
                "Existing BG with fewest Lights must receive new Lights first"
            );
        }
        assert_eq!(bgs.blue_groups[0].light_count, 5);
        assert_eq!(bgs.blue_groups[1].light_count, 5);

        // 3. Configurable max_groups cap (default 8): creating groups stops at max_groups Commanders,
        //    Lights fill all max_groups * max_light_combat slots, then excess return None.
        let mut cap_bgs = BattleGroupsState::new();
        let max_groups = cfg.battle_groups.max_groups;
        assert_eq!(max_groups, 8);
        for i in 1..=max_groups {
            assert_eq!(
                cap_bgs.assign_unit_to_group(Faction::Blue, DroneKind::Commander, &cfg),
                Some(i as u32)
            );
        }
        assert_eq!(
            cap_bgs.assign_unit_to_group(Faction::Blue, DroneKind::Commander, &cfg),
            None,
            "Excess Commander beyond max_groups with no vacancies must wait in reserve"
        );
        let total_light_slots = max_groups * cfg.battle_groups.max_light_combat;
        for _ in 0..total_light_slots {
            assert!(
                cap_bgs
                    .assign_unit_to_group(Faction::Blue, DroneKind::LightCombat, &cfg)
                    .is_some()
            );
        }
        assert_eq!(
            cap_bgs.blue_groups.len(),
            max_groups,
            "Battle groups must never exceed configured max_groups ({max_groups})"
        );
        assert_eq!(
            cap_bgs.assign_unit_to_group(Faction::Blue, DroneKind::LightCombat, &cfg),
            None,
            "Excess LightCombat beyond max_groups * max_light_combat must wait in reserve"
        );

        // 4. ECS check: reserve Heavy idles at home around Hub, then automatically
        //    assigns & deploys once a Commander creates a new battle group!
        {
            let mut app = App::new();
            app.insert_resource(cfg.clone());
            app.insert_resource(NavGrid::new(&cfg));
            let mut terr = TerritoryState::new(&cfg);
            terr.blue_front.init(blue_hub, Faction::Blue, &cfg);
            app.insert_resource(terr);
            app.insert_resource(BattleGroupsState::new());
            app.add_systems(
                Update,
                (sync_battle_groups, assign_combat_positions).chain(),
            );

            let heavy_stats = DroneKind::HeavyCombat.stats(&cfg);
            let mut h_cu = CombatUnit::new(DroneKind::HeavyCombat, heavy_stats.storage_capacity);
            h_cu.ammo = h_cu.max_ammo;
            h_cu.ready_to_deploy = true;
            let heavy_e = app
                .world_mut()
                .spawn((
                    Faction::Blue,
                    Drone {
                        kind: DroneKind::HeavyCombat,
                    },
                    Transform::from_xyz(blue_hub.x + 600.0, blue_hub.y, 1.0),
                    Health::new(heavy_stats.max_health),
                    Fuel::new(heavy_stats.max_power),
                    h_cu,
                ))
                .id();
            app.update();
            app.update();

            // With 0 Lights: 0 battle groups, Heavy has no BattleGroupMember and stages near Hub
            assert_eq!(
                app.world()
                    .resource::<BattleGroupsState>()
                    .blue_groups
                    .len(),
                0
            );
            assert!(
                app.world()
                    .entity(heavy_e)
                    .get::<BattleGroupMember>()
                    .is_none()
            );
            let reserve_target = app
                .world()
                .entity(heavy_e)
                .get::<CombatUnit>()
                .unwrap()
                .move_target
                .expect("Reserve Heavy far from Hub should move to Hub staging ring");
            assert!(
                reserve_target.distance(blue_hub) < 220.0,
                "Reserve Heavy must stage near Hub ({blue_hub:?}), got {reserve_target:?}"
            );

            // Spawn 1 Commander drone -> creates BG 1 and immediately absorbs the waiting Heavy!
            let cmdr_stats = DroneKind::Commander.stats(&cfg);
            let mut c_cu = CombatUnit::new(DroneKind::Commander, cmdr_stats.storage_capacity);
            c_cu.ammo = c_cu.max_ammo;
            c_cu.ready_to_deploy = true;
            app.world_mut().spawn((
                Faction::Blue,
                Drone {
                    kind: DroneKind::Commander,
                },
                Transform::from_xyz(blue_hub.x + 80.0, blue_hub.y, 1.0),
                Health::new(cmdr_stats.max_health),
                Fuel::new(cmdr_stats.max_power),
                c_cu,
            ));
            app.update();
            app.update();
            assert_eq!(
                app.world()
                    .resource::<BattleGroupsState>()
                    .blue_groups
                    .len(),
                1
            );
            assert_eq!(
                app.world()
                    .entity(heavy_e)
                    .get::<BattleGroupMember>()
                    .copied(),
                Some(BattleGroupMember { group_id: 1 }),
                "Reserve Heavy idling at home must join BG 1 as soon as a Commander creates it"
            );
        }

        // 5. Sector line rules: 1-3 sectors, 4-connected no diagonals, backtracking, Retreat rules, exclusivity
        let mut draft = vec![(hold_col, hub_row)];
        extend_sector_draft_orthogonally(&mut draft, (hold_col + 1, hub_row + 1), 3, &cfg, |_| {
            true
        });
        assert_eq!(draft.len(), 3);
        assert!(is_contiguous_sector_line(&draft, &cfg));
        // Exceeding 3-sector cap is blocked, while backtracking still works
        extend_sector_draft_orthogonally(&mut draft, (hold_col + 2, hub_row + 1), 3, &cfg, |_| {
            true
        });
        assert_eq!(draft.len(), 3, "Draft must cap at max_sectors_per_group=3");
        extend_sector_draft_orthogonally(&mut draft, (hold_col, hub_row), 3, &cfg, |_| true);
        assert_eq!(draft, vec![(hold_col, hub_row)]);

        // 4 sectors rejected, diagonals rejected
        assert!(
            !bgs.set_group_hold_line(
                Faction::Blue,
                1,
                vec![
                    (hold_col, hub_row.saturating_sub(1)),
                    (hold_col, hub_row),
                    (hold_col, hub_row + 1),
                    (hold_col, hub_row + 2),
                ],
                Some(blue_hub),
                &cfg,
            ),
            "Hold line > 3 sectors must be rejected"
        );
        assert!(
            !bgs.set_group_hold_line(
                Faction::Blue,
                1,
                vec![(hold_col, hub_row), (hold_col + 1, hub_row + 1)],
                Some(blue_hub),
                &cfg,
            ),
            "Diagonal Hold line must be rejected"
        );

        let bg1_hold = vec![
            (hold_col, hub_row.saturating_sub(1)),
            (hold_col, hub_row),
            (hold_col + 1, hub_row),
        ];
        let bg1_retreat = vec![
            (retreat_col, hub_row.saturating_sub(1)),
            (retreat_col, hub_row),
        ];
        assert!(
            !bgs.set_group_retreat_line(
                Faction::Blue,
                1,
                bg1_retreat.clone(),
                Some(blue_hub),
                &cfg,
            ),
            "Retreat cannot be set before Hold"
        );
        assert!(bgs.set_group_hold_line(Faction::Blue, 1, bg1_hold.clone(), Some(blue_hub), &cfg));
        assert!(bgs.set_group_retreat_line(
            Faction::Blue,
            1,
            bg1_retreat.clone(),
            Some(blue_hub),
            &cfg
        ));

        // Same-faction exclusivity: BG 2 cannot claim any sector assigned to BG 1's Hold or Retreat
        assert!(
            !bgs.set_group_hold_line(
                Faction::Blue,
                2,
                vec![(hold_col, hub_row), (hold_col, hub_row + 1)],
                Some(blue_hub),
                &cfg,
            ),
            "BG 2 must not overlap BG 1's Hold sectors"
        );
        assert!(
            !bgs.set_group_hold_line(
                Faction::Blue,
                2,
                vec![(retreat_col, hub_row)],
                Some(blue_hub),
                &cfg,
            ),
            "BG 2 must not overlap BG 1's Retreat sectors"
        );
        // Non-overlapping sectors for BG 2 succeed!
        assert!(bgs.set_group_hold_line(
            Faction::Blue,
            2,
            vec![(hold_col, hub_row + 1), (hold_col, hub_row + 2)],
            Some(blue_hub),
            &cfg,
        ));
    }

    #[test]
    fn battle_group_hold_retreat_spread_and_hostile_territory_non_crossing() {
        use crate::battle_groups::{sector_cell_center, sector_cell_for_pos};

        let cfg = GameConfig::load_from_disk();
        let blue_hub = Vec2::new(-4000.0, 0.0);
        let (hub_col, hub_row) = sector_cell_for_pos(blue_hub, &cfg);
        let hold_col = hub_col + 5;
        let retreat_col = hub_col + 2;

        // L-shaped bent Hold line: [(hold_col, hub_row - 1), (hold_col, hub_row), (hold_col + 1, hub_row)]
        // Sector (hold_col + 1, hub_row - 1) is strictly BEYOND the hold line (hostile territory!).
        let hold_line = vec![
            (hold_col, hub_row - 1),
            (hold_col, hub_row),
            (hold_col + 1, hub_row),
        ];
        let retreat_line = vec![(retreat_col, hub_row - 1), (retreat_col, hub_row)];

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(cfg.clone());
        app.insert_resource(NavGrid::new(&cfg));
        let mut terr = TerritoryState::new(&cfg);
        terr.blue_front.init(blue_hub, Faction::Blue, &cfg);
        app.insert_resource(terr);
        app.insert_resource(BattleGroupsState::new());
        app.add_systems(
            Update,
            (
                sync_battle_groups,
                update_territory_and_frontline,
                assign_combat_positions,
            )
                .chain(),
        );
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(250),
        ));

        // Spawn 4 Lights, 2 Heavies, 1 Artillery in Blue -> all auto-assigned to BG 1
        let mut light_es = Vec::new();
        for i in 0..4 {
            let mut cu = CombatUnit::new(
                DroneKind::LightCombat,
                cfg.drones.light_combat.storage_capacity,
            );
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            let e = app
                .world_mut()
                .spawn((
                    Faction::Blue,
                    Drone {
                        kind: DroneKind::LightCombat,
                    },
                    Transform::from_translation(
                        Vec2::new(blue_hub.x + 100.0, -300.0 + i as f32 * 200.0).extend(1.0),
                    ),
                    Health::new(cfg.drones.light_combat.max_health),
                    Power::new(cfg.drones.light_combat.max_power),
                    cu,
                ))
                .id();
            light_es.push(e);
        }
        let mut heavy_es = Vec::new();
        for i in 0..2 {
            let mut cu = CombatUnit::new(
                DroneKind::HeavyCombat,
                cfg.drones.heavy_combat.storage_capacity,
            );
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            let e = app
                .world_mut()
                .spawn((
                    Faction::Blue,
                    Drone {
                        kind: DroneKind::HeavyCombat,
                    },
                    Transform::from_translation(
                        Vec2::new(blue_hub.x + 80.0, -100.0 + i as f32 * 200.0).extend(1.0),
                    ),
                    Health::new(cfg.drones.heavy_combat.max_health),
                    Fuel::new(cfg.drones.heavy_combat.max_power),
                    cu,
                ))
                .id();
            heavy_es.push(e);
        }
        let mut arty_cu =
            CombatUnit::new(DroneKind::Artillery, cfg.drones.artillery.storage_capacity);
        arty_cu.ammo = arty_cu.max_ammo;
        arty_cu.ready_to_deploy = true;
        let arty_e = app
            .world_mut()
            .spawn((
                Faction::Blue,
                Drone {
                    kind: DroneKind::Artillery,
                },
                Transform::from_translation(Vec2::new(blue_hub.x + 60.0, 0.0).extend(1.0)),
                Health::new(cfg.drones.artillery.max_health),
                Fuel::new(cfg.drones.artillery.max_power),
                arty_cu,
            ))
            .id();
        let mut cmdr_cu =
            CombatUnit::new(DroneKind::Commander, cfg.drones.commander.storage_capacity);
        cmdr_cu.ammo = cmdr_cu.max_ammo;
        cmdr_cu.ready_to_deploy = true;
        let cmdr_e = app
            .world_mut()
            .spawn((
                Faction::Blue,
                Drone {
                    kind: DroneKind::Commander,
                },
                Transform::from_translation(Vec2::new(blue_hub.x + 40.0, 0.0).extend(1.0)),
                Health::new(cfg.drones.commander.max_health),
                Fuel::new(cfg.drones.commander.max_power),
                cmdr_cu,
            ))
            .id();

        app.update();
        app.update();

        assert_eq!(
            app.world()
                .resource::<BattleGroupsState>()
                .blue_groups
                .len(),
            1,
            "All 7 initial units must belong to BG 1"
        );

        // Assign BG 1's Hold and Retreat lines
        {
            let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
            assert!(bgs.set_group_hold_line(
                Faction::Blue,
                1,
                hold_line.clone(),
                Some(blue_hub),
                &cfg
            ));
            assert!(bgs.set_group_retreat_line(
                Faction::Blue,
                1,
                retreat_line.clone(),
                Some(blue_hub),
                &cfg
            ));
        }
        app.update();

        // 1. Arrival gating: place 2 Lights inside BG 1's Hold sector while 2 remain back at Hub.
        //    The 2 holding Lights must take the 2-unit formation without adjusting for en-route
        //    reinforcements until those reinforcements reach BG 1's assigned sectors.
        let hold_sector_0 = sector_cell_center(hold_line[0], &cfg);
        let hold_sector_1 = sector_cell_center(hold_line[1], &cfg);
        app.world_mut()
            .entity_mut(cmdr_e)
            .get_mut::<Transform>()
            .unwrap()
            .translation = (hold_sector_1 + Vec2::new(-180.0, 0.0)).extend(1.0);
        app.world_mut()
            .entity_mut(light_es[0])
            .get_mut::<Transform>()
            .unwrap()
            .translation = (hold_sector_0 + Vec2::new(-20.0, 0.0)).extend(1.0);
        app.world_mut()
            .entity_mut(light_es[1])
            .get_mut::<Transform>()
            .unwrap()
            .translation = (hold_sector_1 + Vec2::new(-20.0, 0.0)).extend(1.0);
        app.update();

        assert!(
            app.world()
                .entity(light_es[0])
                .get::<CombatUnit>()
                .unwrap()
                .on_frontline
                && app
                    .world()
                    .entity(light_es[1])
                    .get::<CombatUnit>()
                    .unwrap()
                    .on_frontline,
            "Lights inside assigned Hold sector must join the BG formation"
        );
        assert!(
            !app.world()
                .entity(light_es[2])
                .get::<CombatUnit>()
                .unwrap()
                .on_frontline
                && !app
                    .world()
                    .entity(light_es[3])
                    .get::<CombatUnit>()
                    .unwrap()
                    .on_frontline,
            "En-route Lights still back at Hub must stay off-frontline until reaching assigned sectors"
        );
        let t0_before = app
            .world()
            .entity(light_es[0])
            .get::<CombatUnit>()
            .unwrap()
            .move_target
            .unwrap();
        let t1_before = app
            .world()
            .entity(light_es[1])
            .get::<CombatUnit>()
            .unwrap()
            .move_target
            .unwrap();
        // Spawning a 5th Light back at Hub must NOT shift the 2 holding Lights' slots!
        let mut extra_cu = CombatUnit::new(
            DroneKind::LightCombat,
            cfg.drones.light_combat.storage_capacity,
        );
        extra_cu.ammo = extra_cu.max_ammo;
        extra_cu.ready_to_deploy = true;
        let extra_e = app
            .world_mut()
            .spawn((
                Faction::Blue,
                Drone {
                    kind: DroneKind::LightCombat,
                },
                Transform::from_translation(Vec2::new(blue_hub.x + 120.0, 50.0).extend(1.0)),
                Health::new(cfg.drones.light_combat.max_health),
                Power::new(cfg.drones.light_combat.max_power),
                extra_cu,
            ))
            .id();
        app.update();
        app.update();
        assert_eq!(
            app.world()
                .entity(light_es[0])
                .get::<CombatUnit>()
                .unwrap()
                .move_target
                .unwrap(),
            t0_before,
            "Holding Light 0 slot must NOT shift while new BG unit is still en route"
        );
        assert_eq!(
            app.world()
                .entity(light_es[1])
                .get::<CombatUnit>()
                .unwrap()
                .move_target
                .unwrap(),
            t1_before,
            "Holding Light 1 slot must NOT shift while new BG unit is still en route"
        );
        app.world_mut().entity_mut(extra_e).despawn();

        // Now move remaining Lights, Heavies, and Artillery into BG 1's assigned Hold sectors ->
        // all 4 Lights fold into the formation and spread across the 3-sector line!
        let hold_sector_2 = sector_cell_center(hold_line[2], &cfg);
        app.world_mut()
            .entity_mut(light_es[2])
            .get_mut::<Transform>()
            .unwrap()
            .translation = (hold_sector_1 + Vec2::new(-20.0, 60.0)).extend(1.0);
        app.world_mut()
            .entity_mut(light_es[3])
            .get_mut::<Transform>()
            .unwrap()
            .translation = (hold_sector_2 + Vec2::new(0.0, 20.0)).extend(1.0);
        for (idx, &he) in heavy_es.iter().enumerate() {
            app.world_mut()
                .entity_mut(he)
                .get_mut::<Transform>()
                .unwrap()
                .translation =
                (hold_sector_1 + Vec2::new(-80.0, -40.0 + idx as f32 * 80.0)).extend(1.0);
        }
        app.world_mut()
            .entity_mut(arty_e)
            .get_mut::<Transform>()
            .unwrap()
            .translation = (hold_sector_1 + Vec2::new(-140.0, 0.0)).extend(1.0);
        app.update();

        // In Hold stance: all 4 arrived Lights spread along BG 1's Hold polyline, never beyond Hold line
        let light_targets: Vec<Vec2> = light_es
            .iter()
            .map(|&e| {
                app.world()
                    .entity(e)
                    .get::<CombatUnit>()
                    .unwrap()
                    .move_target
                    .expect("Light in BG 1 must get Hold target")
            })
            .collect();
        let red_hub_opt = app.world().resource::<TerritoryState>().red_front.hub_pos;
        let hold_res = app
            .world()
            .resource::<BattleGroupsState>()
            .resolve_group_line(Faction::Blue, 1, false, red_hub_opt, Vec2::X, &cfg)
            .expect("BG 1 Hold line must resolve");
        let hold_poly = hold_res.points.clone();
        for &lt in &light_targets {
            assert!(
                dist_to_polyline(lt, &hold_poly, false) < 25.0,
                "Light target {lt:?} must lie on BG 1 Hold polyline"
            );
            assert!(
                !is_beyond_resolved_hold_line(lt, &hold_res, Vec2::X),
                "Light target {lt:?} must never be beyond Hold line"
            );
        }
        // Units spread across the line length (distance between outer targets spans > half the line)
        let spread = light_targets
            .first()
            .unwrap()
            .distance(*light_targets.last().unwrap());
        assert!(
            spread > 500.0,
            "Units should spread proportionally across the 3-sector line (spread={spread:.1})"
        );
        // Heavies & Artillery deploy behind Lights on the friendly side
        for &he in &heavy_es {
            let ht = app
                .world()
                .entity(he)
                .get::<CombatUnit>()
                .unwrap()
                .move_target
                .unwrap();
            assert!(!is_beyond_resolved_hold_line(ht, &hold_res, Vec2::X));
        }
        let at = app
            .world()
            .entity(arty_e)
            .get::<CombatUnit>()
            .unwrap()
            .move_target
            .unwrap();
        assert!(!is_beyond_resolved_hold_line(at, &hold_res, Vec2::X));

        // 2. Hostile-territory pathing: moving from top end (hold_col, hub_row-1) to far bend
        //    (hold_col+1, hub_row) must NEVER cross through hostile sector (hold_col+1, hub_row-1)!
        let nav = NavGrid::new(&cfg);
        let start_pt = sector_cell_center((hold_col, hub_row - 1), &cfg);
        let end_pt = sector_cell_center((hold_col + 1, hub_row), &cfg);
        let hostile_mid = (start_pt + end_pt) * 0.5;
        let ns = crate::battle_groups::SectorLineOrientation::NorthSouth;
        let ew = crate::battle_groups::SectorLineOrientation::EastWest;
        assert!(
            is_beyond_resolved_hold_line(
                sector_cell_center((hold_col + 1, hub_row - 1), &cfg),
                &hold_res,
                Vec2::X,
            ),
            "Sector beyond concave bend must be treated as hostile territory"
        );
        assert!(
            !nav.line_of_sight_clear_filtered(start_pt, end_pt, 12.0, &|p| {
                is_beyond_resolved_hold_line(p, &hold_res, Vec2::X)
            }),
            "Direct diagonal shortcut across hostile bend ({hostile_mid:?}) must be blocked"
        );
        let path = nav.find_path_filtered(
            start_pt,
            end_pt,
            12.0,
            &|p| is_beyond_resolved_hold_line(p, &hold_res, Vec2::X),
            &|cur, nxt| {
                is_beyond_resolved_hold_line(cur, &hold_res, Vec2::X)
                    && (nxt - cur).dot(hold_res.nearest_normal(cur)) <= 0.1
            },
        );
        assert!(
            path.len() >= 2,
            "Path must detour around the bend on the friendly side: {path:?}"
        );
        let mut prev = start_pt;
        for &wp in &path {
            for step in 1..=20 {
                let sample = prev.lerp(wp, step as f32 / 20.0);
                assert!(
                    !is_beyond_resolved_hold_line(sample, &hold_res, Vec2::X),
                    "Path segment {prev:?} -> {wp:?} crossed hostile territory at {sample:?}"
                );
            }
            prev = wp;
        }

        // 3. Single-sector East-West vs North-South orientation:
        //    Setting a single southern flank sector to E/W faces North toward the enemy lane,
        //    aligns Lights horizontally, places Heavies south behind them, and treats north as hostile.
        let south_sector = vec![(hold_col, hub_row.saturating_sub(2))];
        let south_center = sector_cell_center(south_sector[0], &cfg);
        {
            let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
            assert!(bgs.set_group_hold_line(
                Faction::Blue,
                1,
                south_sector.clone(),
                Some(blue_hub),
                &cfg
            ));
            bgs.set_group_hold_orientation(Faction::Blue, 1, ew);
        }
        // Move units into `south_sector` so they arrive and form up along the single-sector E/W line
        app.world_mut()
            .entity_mut(cmdr_e)
            .get_mut::<Transform>()
            .unwrap()
            .translation = (south_center + Vec2::new(0.0, -180.0)).extend(1.0);
        for (i, &le) in light_es.iter().enumerate() {
            app.world_mut()
                .entity_mut(le)
                .get_mut::<Transform>()
                .unwrap()
                .translation =
                (south_center + Vec2::new(-90.0 + i as f32 * 60.0, -20.0)).extend(1.0);
        }
        for &he in &heavy_es {
            app.world_mut()
                .entity_mut(he)
                .get_mut::<Transform>()
                .unwrap()
                .translation = (south_center + Vec2::new(0.0, -70.0)).extend(1.0);
        }
        app.update();
        let ew_res = app
            .world()
            .resource::<BattleGroupsState>()
            .resolve_group_line(Faction::Blue, 1, false, red_hub_opt, Vec2::X, &cfg)
            .expect("Single-sector E/W line must resolve");
        let ew_targets: Vec<Vec2> = light_es
            .iter()
            .map(|&e| {
                app.world()
                    .entity(e)
                    .get::<CombatUnit>()
                    .unwrap()
                    .move_target
                    .unwrap()
            })
            .collect();
        let x_span = ew_targets
            .iter()
            .map(|p| p.x)
            .fold(f32::NEG_INFINITY, f32::max)
            - ew_targets.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
        let y_span = ew_targets
            .iter()
            .map(|p| p.y)
            .fold(f32::NEG_INFINITY, f32::max)
            - ew_targets.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        assert!(
            x_span > 200.0 && y_span < 20.0,
            "Single-sector E/W Hold line must spread Lights horizontally (x_span={x_span:.1}, y_span={y_span:.1})"
        );
        let ew_heavy = app
            .world()
            .entity(heavy_es[0])
            .get::<CombatUnit>()
            .unwrap()
            .move_target
            .unwrap();
        assert!(
            ew_heavy.y < south_center.y - 30.0,
            "Heavies behind a North-facing southern E/W Hold line must deploy south, got {ew_heavy:?} vs center {south_center:?}"
        );
        assert!(
            is_beyond_resolved_hold_line(south_center + Vec2::new(0.0, 80.0), &ew_res, Vec2::X),
            "Area north of North-facing E/W Hold line must be hostile"
        );
        assert!(
            !is_beyond_resolved_hold_line(south_center + Vec2::new(150.0, 0.0), &ew_res, Vec2::X),
            "East end of single-sector E/W Hold line itself must NOT be treated as hostile"
        );

        // Restore Hold + Retreat and verify Retreat stance moves units onto BG 1 Retreat polyline
        {
            let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
            assert!(bgs.set_group_hold_line(
                Faction::Blue,
                1,
                hold_line.clone(),
                Some(blue_hub),
                &cfg
            ));
            bgs.set_group_hold_orientation(Faction::Blue, 1, ns);
            assert!(bgs.set_group_retreat_line(
                Faction::Blue,
                1,
                retreat_line.clone(),
                Some(blue_hub),
                &cfg
            ));
        }
        app.world_mut()
            .resource_mut::<BattleGroupsState>()
            .set_group_stance(Faction::Blue, 1, MovementStance::Retreat);
        // Place Commander into Retreat sector (no movement system in this unit test)
        let retreat_center = sector_cell_center(retreat_line[0], &cfg);
        app.world_mut()
            .entity_mut(cmdr_e)
            .get_mut::<Transform>()
            .unwrap()
            .translation = (retreat_center + Vec2::new(-160.0, 0.0)).extend(1.0);
        app.update();
        let retreat_res = app
            .world()
            .resource::<BattleGroupsState>()
            .resolve_group_line(Faction::Blue, 1, true, red_hub_opt, Vec2::X, &cfg)
            .expect("BG 1 Retreat line must resolve");
        for &e in &light_es {
            let rt = app
                .world()
                .entity(e)
                .get::<CombatUnit>()
                .unwrap()
                .move_target
                .unwrap();
            assert!(
                dist_to_polyline(rt, &retreat_res.points, false) < 25.0,
                "Retreating BG 1 unit target {rt:?} must lie on BG 1 Retreat polyline"
            );
        }
    }

    #[test]
    fn battle_group_l_corner_and_ew_multi_sector_orientation_and_pathing() {
        use crate::battle_groups::{BattleGroupMember, BattleGroupsState, sector_cell_center};

        let cfg = GameConfig::load_from_disk();
        let mut app = App::new();
        app.insert_resource(cfg.clone());
        app.insert_resource(NavGrid::new(&cfg));
        let blue_hub = Vec2::new(-3200.0, 0.0);
        let red_hub = Vec2::new(3200.0, 0.0);
        let mut terr = TerritoryState::new(&cfg);
        terr.blue_front.init(blue_hub, Faction::Blue, &cfg);
        terr.red_front.init(red_hub, Faction::Red, &cfg);
        app.insert_resource(terr);

        // Build exact 3-group L-corner scenario from screenshot:
        // BG 1 (vertical 2-sector): [(c, r+2), (c, r+1)]
        // BG 2 (1-sector corner):   [(c, r)]
        // BG 3 (horizontal 2-sec):  [(c+1, r), (c+2, r)]
        let blue_cell = crate::battle_groups::sector_cell_for_pos(blue_hub, &cfg);
        let (_, rows) = crate::battle_groups::sector_grid_dims(&cfg);
        let c = blue_cell.0 + 2;
        let r = blue_cell.1.saturating_sub(2).min(rows.saturating_sub(4));
        let mut bgs = BattleGroupsState::new();
        bgs.blue_groups
            .push(crate::battle_groups::BattleGroup::new(1, Faction::Blue));
        bgs.blue_groups
            .push(crate::battle_groups::BattleGroup::new(2, Faction::Blue));
        bgs.blue_groups
            .push(crate::battle_groups::BattleGroup::new(3, Faction::Blue));
        bgs.next_blue_id = 4;
        assert!(bgs.set_group_hold_line(
            Faction::Blue,
            1,
            vec![(c, r + 2), (c, r + 1)],
            Some(blue_hub),
            &cfg
        ));
        assert!(bgs.set_group_hold_line(Faction::Blue, 2, vec![(c, r)], Some(blue_hub), &cfg));
        assert!(bgs.set_group_hold_line(
            Faction::Blue,
            3,
            vec![(c + 1, r), (c + 2, r)],
            Some(blue_hub),
            &cfg
        ));

        let res1 = bgs
            .resolve_group_line(Faction::Blue, 1, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        let res2 = bgs
            .resolve_group_line(Faction::Blue, 2, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        let res3 = bgs
            .resolve_group_line(Faction::Blue, 3, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();

        // 1. BG 2 auto-forms an L-shape connecting seamlessly to BG 1 (North) and BG 3 (East)
        assert!(res2.is_auto_corner, "Corner BG 2 must auto-form an L-shape");
        assert_eq!(
            res2.points.len(),
            3,
            "1-sector L-corner must have 3 vertices"
        );
        assert!(res2.has_vertical && res2.has_horizontal);
        let bg1_south = *res1.points.last().unwrap();
        let bg2_north = res2.points[0];
        let bg2_east = *res2.points.last().unwrap();
        let bg3_west = res3.points[0];
        assert!(
            bg1_south.distance(bg2_north) < 1.0,
            "BG 1 south end ({bg1_south:?}) must connect seamlessly to BG 2 north end ({bg2_north:?})"
        );
        assert!(
            bg2_east.distance(bg3_west) < 1.0,
            "BG 2 east end ({bg2_east:?}) must connect seamlessly to BG 3 west end ({bg3_west:?})"
        );
        // Continuous handedness: both BG 2 and BG 3 face North (+Y)
        assert!(
            res2.ew_normal.y > 0.9,
            "Corner BG 2 E/W leg must face North"
        );
        assert!(
            res3.ew_normal.y > 0.9,
            "Connected horizontal BG 3 must inherit North facing"
        );

        // 2. Deploy Lights, Heavies, and Artillery in BG 2 & BG 3 and verify proper perpendicular offsets
        app.insert_resource(bgs);
        app.add_systems(Update, assign_combat_positions);

        let mut spawn_unit = |kind: DroneKind, gid: u32, pos: Vec2| -> Entity {
            let stats = kind.stats(&cfg);
            let mut cu = CombatUnit::new(kind, stats.storage_capacity);
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            let e = app
                .world_mut()
                .spawn((
                    Faction::Blue,
                    Drone { kind },
                    Transform::from_xyz(pos.x, pos.y, 1.0),
                    Health::new(stats.max_health),
                    cu,
                    BattleGroupMember { group_id: gid },
                ))
                .id();
            if kind.uses_diesel() {
                app.world_mut()
                    .entity_mut(e)
                    .insert(Fuel::new(stats.max_power));
            } else {
                app.world_mut()
                    .entity_mut(e)
                    .insert(Power::new(stats.max_power));
            }
            e
        };

        let bg3_center =
            (sector_cell_center((c + 1, r), &cfg) + sector_cell_center((c + 2, r), &cfg)) * 0.5;
        let bg3_lights: Vec<Entity> = (0..6)
            .map(|i| {
                spawn_unit(
                    DroneKind::LightCombat,
                    3,
                    bg3_center + Vec2::new(-120.0 + i as f32 * 45.0, -50.0),
                )
            })
            .collect();
        let bg3_heavies: Vec<Entity> = (0..3)
            .map(|i| {
                spawn_unit(
                    DroneKind::HeavyCombat,
                    3,
                    bg3_center + Vec2::new(-80.0 + i as f32 * 80.0, -90.0),
                )
            })
            .collect();
        let bg3_arty = spawn_unit(DroneKind::Artillery, 3, bg3_center + Vec2::new(0.0, -140.0));
        let bg2_heavy = spawn_unit(
            DroneKind::HeavyCombat,
            2,
            sector_cell_center((c, r), &cfg) + Vec2::new(-60.0, -60.0),
        );

        app.update();

        for &le in &bg3_lights {
            let lt = app
                .world()
                .entity(le)
                .get::<CombatUnit>()
                .unwrap()
                .move_target
                .unwrap();
            assert!(
                (lt.y - bg3_center.y).abs() < 15.0,
                "BG 3 Light target {lt:?} should sit on the E/W line y={:.1}",
                bg3_center.y
            );
        }
        for &he in &bg3_heavies {
            let ht = app
                .world()
                .entity(he)
                .get::<CombatUnit>()
                .unwrap()
                .move_target
                .unwrap();
            assert!(
                ht.y < bg3_center.y - 30.0,
                "BG 3 Heavy target {ht:?} must deploy South behind E/W Lights (not stacked on y={:.1})",
                bg3_center.y
            );
        }
        let arty_cu = app.world().entity(bg3_arty).get::<CombatUnit>().unwrap();
        let arty_pos = arty_cu.move_target.unwrap();
        let arty_aim = arty_cu.artillery_sector_target.unwrap();
        assert!(
            arty_pos.y < bg3_center.y - 60.0,
            "BG 3 Artillery must deploy South behind Heavies, got {arty_pos:?}"
        );
        assert!(
            arty_aim.y > bg3_center.y + 30.0,
            "BG 3 Artillery must aim North across the E/W line, got {arty_aim:?}"
        );

        // BG 2 corner Heavy deploys on friendly SW side (not hostile NE)
        let bg2_h_pos = app
            .world()
            .entity(bg2_heavy)
            .get::<CombatUnit>()
            .unwrap()
            .move_target
            .unwrap();
        assert!(
            !is_beyond_resolved_hold_line(bg2_h_pos, &res2, Vec2::X),
            "BG 2 Heavy target {bg2_h_pos:?} must stay on friendly side of L-corner"
        );

        // Hostile territory checks for multi-sector E/W BG 3:
        // - North of BG 3 is hostile
        // - Approaching from Blue Hub to the West (even if North of BG 3's Y) is NOT blocked
        assert!(
            is_beyond_resolved_hold_line(bg3_center + Vec2::new(0.0, 90.0), &res3, Vec2::X),
            "Space directly North of North-facing multi-sector E/W line must be hostile"
        );
        assert!(
            !is_beyond_resolved_hold_line(blue_hub + Vec2::new(100.0, 200.0), &res3, Vec2::X),
            "Friendly space near Blue Hub West of BG 3 must NOT be blocked by BG 3's E/W line"
        );

        // Flipping BG 3 facing moves Heavies to the North side!
        app.world_mut()
            .resource_mut::<BattleGroupsState>()
            .flip_group_hold_facing(Faction::Blue, 3);
        app.update();
        let flipped_heavy = app
            .world()
            .entity(bg3_heavies[0])
            .get::<CombatUnit>()
            .unwrap()
            .move_target
            .unwrap();
        assert!(
            flipped_heavy.y > bg3_center.y + 30.0,
            "Flipping BG 3 to Face South must place Heavies North behind the E/W line, got {flipped_heavy:?}"
        );

        // 3. 2-group L-corner (vertical 2-sec ending at corner + horizontal 2-sec east) & parallel isolation
        let mut bgs2 = BattleGroupsState::new();
        bgs2.blue_groups
            .push(crate::battle_groups::BattleGroup::new(1, Faction::Blue));
        bgs2.blue_groups
            .push(crate::battle_groups::BattleGroup::new(2, Faction::Blue));
        bgs2.blue_groups
            .push(crate::battle_groups::BattleGroup::new(3, Faction::Blue));
        assert!(bgs2.set_group_hold_line(
            Faction::Blue,
            1,
            vec![(c, r + 1), (c, r)],
            Some(blue_hub),
            &cfg
        ));
        assert!(bgs2.set_group_hold_line(
            Faction::Blue,
            2,
            vec![(c + 1, r), (c + 2, r)],
            Some(blue_hub),
            &cfg
        ));
        // Parallel vertical line on far-off column should NOT falsely bend
        assert!(bgs2.set_group_hold_line(
            Faction::Blue,
            3,
            vec![(c + 4, r + 1), (c + 4, r)],
            Some(blue_hub),
            &cfg
        ));
        let r2_1 = bgs2
            .resolve_group_line(Faction::Blue, 1, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        let r2_2 = bgs2
            .resolve_group_line(Faction::Blue, 2, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        let r2_3 = bgs2
            .resolve_group_line(Faction::Blue, 3, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        assert!(
            r2_1.is_auto_corner,
            "2-group vertical endpoint must bend 90° East into horizontal neighbor"
        );
        assert!(
            r2_1.points.last().unwrap().distance(r2_2.points[0]) < 1.0,
            "2-group L-corner endpoints must meet with zero gap"
        );
        assert!(
            r2_2.ew_normal.y > 0.9,
            "2-group horizontal neighbor must inherit North facing"
        );
        assert!(!r2_3.is_auto_corner && !r2_3.has_horizontal);
    }

    #[test]
    fn light_combat_drones_near_disabled_obstacles_do_not_overlap_or_spin() {
        use crate::battle_groups::{
            BattleGroup, BattleGroupMember, BattleGroupsState, sector_cell_center,
        };
        use crate::combat::CombatPlugin;
        use crate::core::{CoreSimPlugin, SimRng, SimSet};
        use crate::fog::FogOfWar;
        use crate::nav::{NavGrid, NavPath, NavPlugin};
        use crate::spatial::SpatialPlugin;

        let cfg = GameConfig::load_from_disk();
        let mut app = App::new();
        app.insert_resource(cfg.clone());
        app.add_plugins((
            MinimalPlugins,
            CoreSimPlugin,
            SpatialPlugin,
            NavPlugin,
            CombatPlugin,
        ));
        app.insert_resource(SimRng::from_seed(7));
        app.insert_resource(FogOfWar::new(&cfg));
        let blue_hub = Vec2::new(-3200.0, 0.0);
        let red_hub = Vec2::new(3200.0, 0.0);
        let mut terr = TerritoryState::new(&cfg);
        terr.blue_front.init(blue_hub, Faction::Blue, &cfg);
        terr.red_front.init(red_hub, Faction::Red, &cfg);
        app.insert_resource(terr);

        let cell = (8usize, 4usize);
        let center = sector_cell_center(cell, &cfg);
        let mut bgs = BattleGroupsState::new();
        bgs.blue_groups.push(BattleGroup::new(1, Faction::Blue));
        bgs.next_blue_id = 2;
        assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![cell], Some(blue_hub), &cfg));
        app.insert_resource(bgs);
        app.add_systems(
            FixedUpdate,
            assign_combat_positions.in_set(SimSet::Environment),
        );
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(50),
        ));

        let stats = DroneKind::LightCombat.stats(&cfg);
        // Spawn 2 disabled Light Combat drones sitting right on the vertical cyan line (Image 1)
        for dy in [-35.0_f32, 35.0] {
            let mut h = Health::new(stats.max_health);
            h.current = stats.max_health * 0.1; // disabled
            app.world_mut().spawn((
                Faction::Blue,
                Drone {
                    kind: DroneKind::LightCombat,
                },
                Transform::from_xyz(center.x, center.y + dy, 1.0),
                BodyRadius(stats.body_radius),
                h,
                Power::new(stats.max_power),
                MovementFlag::default(),
                CombatUnit::new(DroneKind::LightCombat, stats.storage_capacity),
                NavPath::default(),
                BattleGroupMember { group_id: 1 },
            ));
        }

        // Spawn 6 active Light Combat drones squeezed tightly around the disabled drones
        let mut active_es = Vec::new();
        for i in 0..6 {
            let mut cu = CombatUnit::new(DroneKind::LightCombat, stats.storage_capacity);
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            let e = app
                .world_mut()
                .spawn((
                    Faction::Blue,
                    Drone {
                        kind: DroneKind::LightCombat,
                    },
                    Transform::from_xyz(
                        center.x - 18.0 + (i % 2) as f32 * 20.0,
                        center.y - 50.0 + i as f32 * 20.0,
                        1.0,
                    ),
                    BodyRadius(stats.body_radius),
                    Health::new(stats.max_health),
                    Power::new(stats.max_power),
                    MovementFlag::default(),
                    cu,
                    NavPath::default(),
                    BattleGroupMember { group_id: 1 },
                ))
                .id();
            active_es.push(e);
        }

        // Prime NavGrid and run ~4 seconds (80 fixed ticks) so drones reach slots and settle
        for _ in 0..80 {
            app.update();
        }

        // 1. All assigned move_target slots must be strictly separated by at least 2*r + 2
        let targets: Vec<Vec2> = active_es
            .iter()
            .map(|&e| {
                app.world()
                    .entity(e)
                    .get::<CombatUnit>()
                    .unwrap()
                    .move_target
                    .unwrap()
            })
            .collect();
        let min_sep = stats.body_radius * 2.0 + 2.0;
        for i in 0..targets.len() {
            for j in (i + 1)..targets.len() {
                let d = targets[i].distance(targets[j]);
                assert!(
                    d >= min_sep,
                    "Assigned Light Combat slots {i} and {j} overlap/collapse too closely (d={d:.1} < {min_sep:.1})"
                );
            }
        }

        // 2. Over the next 20 ticks (1s), drones must remain settled instead of spinning in orbit
        let before: Vec<Vec2> = active_es
            .iter()
            .map(|&e| {
                app.world()
                    .entity(e)
                    .get::<Transform>()
                    .unwrap()
                    .translation
                    .truncate()
            })
            .collect();
        for _ in 0..20 {
            app.update();
        }
        for (idx, &e) in active_es.iter().enumerate() {
            let after = app
                .world()
                .entity(e)
                .get::<Transform>()
                .unwrap()
                .translation
                .truncate();
            let drift = before[idx].distance(after);
            assert!(
                drift < 5.0,
                "Active Light Combat drone {idx} kept spinning/drifting after settling (drift={drift:.1})"
            );
        }
        let _ = NavGrid::new(&cfg);
    }

    #[test]
    fn faction_hold_front_routes_bg4_behind_holding_troops_never_crossing_bg3() {
        use crate::battle_groups::{
            BattleGroup, BattleGroupsState, SectorLineOrientation, sector_cell_center,
        };

        let cfg = GameConfig::load_from_disk();
        let nav = NavGrid::new(&cfg);
        let blue_hub = Vec2::new(-1800.0, 0.0);
        let red_hub = Vec2::new(1800.0, 0.0);

        // Exact Image 2 multi-group layout:
        // BG 1: vertical [(c, r+3), (c, r+2)]
        // BG 2: vertical [(c, r+1)]
        // BG 3: L-corner [(c, r)]
        // BG 4: horizontal E/W [(c+1, r)]
        let blue_cell = crate::battle_groups::sector_cell_for_pos(blue_hub, &cfg);
        let (_, rows) = crate::battle_groups::sector_grid_dims(&cfg);
        let c = blue_cell.0 + 2;
        let r = blue_cell.1.saturating_sub(2).min(rows.saturating_sub(4));
        let mut bgs = BattleGroupsState::new();
        for id in 1..=4 {
            bgs.blue_groups.push(BattleGroup::new(id, Faction::Blue));
        }
        bgs.next_blue_id = 5;
        assert!(bgs.set_group_hold_line(
            Faction::Blue,
            1,
            vec![(c, r + 3), (c, r + 2)],
            Some(blue_hub),
            &cfg
        ));
        assert!(bgs.set_group_hold_line(Faction::Blue, 2, vec![(c, r + 1)], Some(blue_hub), &cfg));
        assert!(bgs.set_group_hold_line(Faction::Blue, 3, vec![(c, r)], Some(blue_hub), &cfg));
        assert!(bgs.set_group_hold_line(Faction::Blue, 4, vec![(c + 1, r)], Some(blue_hub), &cfg));
        bgs.set_group_hold_orientation(Faction::Blue, 4, SectorLineOrientation::EastWest);

        let hold_front = bgs
            .build_faction_hold_front(Faction::Blue, Some(red_hub), Vec2::X, &cfg)
            .expect("FactionHoldFront must build");
        let bg4_res = bgs
            .resolve_group_line(Faction::Blue, 4, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        let bg3_center = sector_cell_center((c, r), &cfg);
        let bg4_center = sector_cell_center((c + 1, r), &cfg);

        // Verify hostile NE pocket above BG 4 & East of BG 2/3 is strictly hostile,
        // while BG 4's friendly South side and Hub West side are friendly.
        assert!(
            hold_front.is_beyond(sector_cell_center((c + 1, r + 1), &cfg)),
            "NE pocket East of BG 2 and North of BG 4 must be hostile"
        );
        assert!(
            !hold_front.is_beyond(bg4_center - Vec2::new(0.0, 72.0)),
            "Friendly South side of BG 4 must NOT be falsely marked hostile by BG 1/2"
        );
        assert!(
            !hold_front.is_beyond(bg3_center + Vec2::new(-300.0, 200.0)),
            "Friendly West Hub side must NOT be marked hostile"
        );

        let rear_clearance = cfg.territory.heavy_offset_behind + 38.0;
        let start = sector_cell_center((c - 1, r + 1), &cfg); // West of BG 2, approaching BG 4
        let goal_light = bg4_center; // On BG 4's E/W Hold line
        let goal_heavy = bg4_center - Vec2::new(0.0, cfg.territory.heavy_offset_behind);
        let _ = bg4_res;

        for (label, goal, body_r, approach_r) in [
            (
                "BG4 Light",
                goal_light,
                cfg.drones.light_combat.body_radius,
                rear_clearance + 18.0,
            ),
            (
                "BG4 Heavy",
                goal_heavy,
                cfg.drones.heavy_combat.body_radius,
                65.0,
            ),
        ] {
            let approach_r_sq = approach_r * approach_r;
            let path = nav.find_path_weighted(
                start,
                goal,
                body_r,
                &|p| hold_front.is_beyond(p),
                &|cur, nxt| hold_front.allows_retreat_step(cur, nxt, hold_front.is_beyond(cur)),
                &|p| {
                    if p.distance_squared(goal) <= approach_r_sq {
                        0
                    } else if hold_front.is_in_frontline_transit_band(p, rear_clearance) {
                        40
                    } else {
                        0
                    }
                },
            );
            assert!(
                path.len() >= 2,
                "{label} must route around BG 3 rear corner instead of cutting straight across: {path:?}"
            );
            let mut prev = start;
            for &wp in &path {
                let steps = (prev.distance(wp) / 16.0).ceil().max(4.0) as usize;
                for s in 1..=steps {
                    let sample = prev.lerp(wp, s as f32 / steps as f32);
                    assert!(
                        !hold_front.is_beyond(sample),
                        "{label} path crossed hostile territory at {sample:?} (seg {prev:?} -> {wp:?})"
                    );
                    if sample.distance(goal) > approach_r + 16.0 {
                        assert!(
                            !hold_front.is_in_frontline_transit_band(sample, rear_clearance - 16.0),
                            "{label} transited through holding frontline troops at {sample:?} instead of behind the line"
                        );
                    }
                }
                prev = wp;
            }
        }
    }

    #[test]
    fn single_sector_ns_adjacent_to_horizontal_line_forms_outer_l_corner() {
        use crate::battle_groups::{
            BattleGroup, BattleGroupsState, SectorLineOrientation, sector_cell_center,
        };

        let cfg = GameConfig::load_from_disk();
        let blue_hub = Vec2::new(-1800.0, 0.0);
        let red_hub = Vec2::new(1800.0, 0.0);
        let blue_cell = crate::battle_groups::sector_cell_for_pos(blue_hub, &cfg);
        let (_, rows) = crate::battle_groups::sector_grid_dims(&cfg);
        let c = blue_cell.0 + 2;
        let r = blue_cell.1.saturating_sub(2).min(rows.saturating_sub(4));

        // Exact screenshot layout:
        // BG 1 vertical [(c, r+2), (c, r+1)], BG 2 2-sec [(c, r), (c+1, r)], BG 3 1-sec N/S [(c+2, r)]
        let mut bgs = BattleGroupsState::new();
        for id in 1..=3 {
            bgs.blue_groups.push(BattleGroup::new(id, Faction::Blue));
        }
        bgs.next_blue_id = 4;
        assert!(bgs.set_group_hold_line(
            Faction::Blue,
            1,
            vec![(c, r + 2), (c, r + 1)],
            Some(blue_hub),
            &cfg
        ));
        assert!(bgs.set_group_hold_line(
            Faction::Blue,
            2,
            vec![(c, r), (c + 1, r)],
            Some(blue_hub),
            &cfg
        ));
        assert!(bgs.set_group_hold_line(Faction::Blue, 3, vec![(c + 2, r)], Some(blue_hub), &cfg));

        let res2 = bgs
            .resolve_group_line(Faction::Blue, 2, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        let res3 = bgs
            .resolve_group_line(Faction::Blue, 3, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        let c3 = sector_cell_center((c + 2, r), &cfg);

        assert!(
            res3.is_auto_corner && !res3.is_locked_corner,
            "1-sector N/S adjacent to horizontal West neighbor must auto-form an open outer L-corner"
        );
        assert_eq!(res3.points.len(), 3);
        assert!(res3.has_horizontal && res3.has_vertical);
        assert!(
            res3.ew_normal.y > 0.9,
            "Outer L-corner horizontal leg must face North (+Y), got {:?}",
            res3.ew_normal
        );
        assert!(
            res3.points[2].y < c3.y - 100.0,
            "Outer L-corner vertical leg must extend South inside (c+2, r), got {:?}",
            res3.points[2]
        );
        assert!(
            res2.points.last().unwrap().distance(res3.points[0]) < 1.0,
            "BG 2 east end ({:?}) must connect flush to BG 3 west leg ({:?})",
            res2.points.last().unwrap(),
            res3.points[0]
        );

        // Flipping facing on BG 3 swings the outer vertical leg North (facing South)
        bgs.flip_group_hold_facing(Faction::Blue, 3);
        let res3_flip = bgs
            .resolve_group_line(Faction::Blue, 3, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        assert!(res3_flip.ew_normal.y < -0.9);
        assert!(res3_flip.points[2].y > c3.y + 100.0);

        // Toggling BG 3 from N/S to E/W straightens it into a horizontal continuation
        bgs.flip_group_hold_facing(Faction::Blue, 3);
        bgs.set_group_hold_orientation(Faction::Blue, 3, SectorLineOrientation::EastWest);
        let res3_ew = bgs
            .resolve_group_line(Faction::Blue, 3, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        assert!(!res3_ew.is_auto_corner && res3_ew.has_horizontal && !res3_ew.has_vertical);
    }

    #[test]
    fn obstacle_aware_bg_line_trims_partial_lake_pulls_back_submerged_shore_and_spills_ranks() {
        use crate::battle_groups::{
            BattleGroup, BattleGroupMember, BattleGroupsState, SectorLineOrientation,
            sector_cell_center,
        };
        use crate::map::world_to_build_grid;

        let cfg = GameConfig::load_from_disk();
        let g = cfg.map.build_grid_size;
        let blue_hub = Vec2::new(-1800.0, 0.0);
        let red_hub = Vec2::new(1800.0, 0.0);

        // 1. Partial lake covering eastern ~40% of a southern E/W Hold sector (facing North):
        //    Lights and Heavies must distribute evenly across the dry western 60% with zero
        //    shoreline clumping.
        let cell_partial = (9usize, 2usize);
        let center_p = sector_cell_center(cell_partial, &cfg);
        let sector_sz = sector_cell_size(&cfg);
        let mut water_cells: Vec<(i32, i32)> = Vec::new();
        let east_lake_start_x = center_p.x + 50.0;
        let east_lake_end_x = center_p.x + sector_sz.x * 0.48;
        let east_lake_south_y = center_p.y - sector_sz.y * 0.48;
        for wx in (east_lake_start_x as i32..=east_lake_end_x as i32).step_by(g as usize) {
            for wy in (east_lake_south_y as i32..=(center_p.y + 120.0) as i32).step_by(g as usize) {
                water_cells.push(world_to_build_grid(Vec2::new(wx as f32, wy as f32), &cfg));
            }
        }
        let mut nav = NavGrid::new(&cfg);
        nav.rebuild_from_shapes_and_water(&[], &[], &water_cells);

        let mut app = App::new();
        app.insert_resource(cfg.clone());
        app.insert_resource(nav);
        let mut terr = TerritoryState::new(&cfg);
        terr.blue_front.init(blue_hub, Faction::Blue, &cfg);
        terr.red_front.init(red_hub, Faction::Red, &cfg);
        app.insert_resource(terr);

        let mut bgs = BattleGroupsState::new();
        bgs.blue_groups.push(BattleGroup::new(1, Faction::Blue));
        bgs.next_blue_id = 2;
        assert!(bgs.set_group_hold_line(
            Faction::Blue,
            1,
            vec![cell_partial],
            Some(blue_hub),
            &cfg
        ));
        bgs.set_group_hold_orientation(Faction::Blue, 1, SectorLineOrientation::EastWest);
        app.insert_resource(bgs);
        app.add_systems(Update, assign_combat_positions);

        let spawn_unit = |app: &mut App, kind: DroneKind, gid: u32, pos: Vec2| -> Entity {
            let stats = kind.stats(&cfg);
            let mut cu = CombatUnit::new(kind, stats.storage_capacity);
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            let e = app
                .world_mut()
                .spawn((
                    Faction::Blue,
                    Drone { kind },
                    Transform::from_xyz(pos.x, pos.y, 1.0),
                    Health::new(stats.max_health),
                    cu,
                    BattleGroupMember { group_id: gid },
                ))
                .id();
            if kind.uses_diesel() {
                app.world_mut()
                    .entity_mut(e)
                    .insert(Fuel::new(stats.max_power));
            } else {
                app.world_mut()
                    .entity_mut(e)
                    .insert(Power::new(stats.max_power));
            }
            e
        };

        let lights_p: Vec<Entity> = (0..12)
            .map(|i| {
                spawn_unit(
                    &mut app,
                    DroneKind::LightCombat,
                    1,
                    center_p + Vec2::new(-180.0 + i as f32 * 16.0, -15.0),
                )
            })
            .collect();
        let heavies_p: Vec<Entity> = (0..4)
            .map(|i| {
                spawn_unit(
                    &mut app,
                    DroneKind::HeavyCombat,
                    1,
                    center_p + Vec2::new(-160.0 + i as f32 * 45.0, -80.0),
                )
            })
            .collect();

        app.update();

        let light_pts: Vec<Vec2> = lights_p
            .iter()
            .map(|&e| {
                app.world()
                    .entity(e)
                    .get::<CombatUnit>()
                    .unwrap()
                    .move_target
                    .unwrap()
            })
            .collect();
        let heavy_pts: Vec<Vec2> = heavies_p
            .iter()
            .map(|&e| {
                app.world()
                    .entity(e)
                    .get::<CombatUnit>()
                    .unwrap()
                    .move_target
                    .unwrap()
            })
            .collect();

        // All Light & Heavy slots must stay dry (West of the lake), well-spaced across the dry span
        let nav_ref = app.world().resource::<NavGrid>();
        for &p in &light_pts {
            assert!(
                !nav_ref.is_water_at(p) && p.x < east_lake_start_x,
                "Trimmed Light slot {p:?} must sit on dry western ground, not in lake"
            );
        }
        // With 12 Lights on ~225u dry span (rank1_cap ~ 7), Lights must spill cleanly into a 2nd rank!
        let min_ly = light_pts.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        let max_ly = light_pts
            .iter()
            .map(|p| p.y)
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            max_ly - min_ly >= 24.0,
            "12 Lights on shortened dry frontage must form staggered 2nd rank (y range {min_ly:.1}..{max_ly:.1})"
        );
        // Heavies must sit strictly South behind ALL Light ranks and spread evenly without lake clumping
        let mut heavy_xs: Vec<f32> = heavy_pts.iter().map(|p| p.x).collect();
        heavy_xs.sort_by(|a, b| a.total_cmp(b));
        for &hp in &heavy_pts {
            assert!(!nav_ref.is_water_at(hp) && hp.x < east_lake_start_x);
            assert!(
                hp.y < min_ly - 40.0,
                "Heavy slot {hp:?} must stay strictly behind back Light rank (min_ly={min_ly:.1})"
            );
        }
        assert!(
            heavy_xs.last().unwrap() - heavy_xs.first().unwrap() > 120.0,
            "4 Heavies must distribute evenly across dry span instead of clumping at shore: {heavy_xs:?}"
        );

        // 2. Mostly submerged line (lake covering entire center of northern E/W sector facing South):
        //    Pullback must form an orderly dry shoreline contour on the friendly North side, with
        //    Heavies layered cleanly North behind Lights.
        let (_, rows) = crate::battle_groups::sector_grid_dims(&cfg);
        let sector_sz = crate::battle_groups::sector_cell_size(&cfg);
        let cell_sub = (9usize, rows.saturating_sub(2));
        let center_s = sector_cell_center(cell_sub, &cfg);
        let half_wx = (sector_sz.x * 0.48) as i32;
        let mut water_sub: Vec<(i32, i32)> = Vec::new();
        for wx in
            ((center_s.x as i32 - half_wx)..=(center_s.x as i32 + half_wx)).step_by(g as usize)
        {
            for wy in ((center_s.y - 120.0) as i32..=(center_s.y + 45.0) as i32).step_by(g as usize)
            {
                water_sub.push(world_to_build_grid(Vec2::new(wx as f32, wy as f32), &cfg));
            }
        }
        let mut nav2 = NavGrid::new(&cfg);
        nav2.rebuild_from_shapes_and_water(&[], &[], &water_sub);
        let mut bgs2 = BattleGroupsState::new();
        bgs2.blue_groups.push(BattleGroup::new(1, Faction::Blue));
        assert!(bgs2.set_group_hold_line(Faction::Blue, 1, vec![cell_sub], Some(blue_hub), &cfg));
        bgs2.set_group_hold_orientation(Faction::Blue, 1, SectorLineOrientation::EastWest);
        let res_sub = bgs2
            .resolve_group_line(Faction::Blue, 1, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        assert!(
            res_sub.ew_normal.y < -0.9,
            "Northern E/W sector faces South (-Y)"
        );

        let (spans, used_pullback) = resolve_effective_spans(
            &res_sub.points,
            &res_sub,
            &[cell_sub],
            Some(blue_hub),
            &nav2,
            cfg.drones.light_combat.body_radius,
            &|p| is_beyond_resolved_hold_line(p, &res_sub, Vec2::X),
            24.0,
            &cfg,
        );
        assert!(
            used_pullback && !spans.is_empty(),
            "Mostly submerged Hold line must pull back cleanly onto the dry friendly northern shore"
        );
        let total_shore_len: f32 = spans.iter().map(|s| s.length).sum();
        assert!(
            total_shore_len > 250.0,
            "Pulled-back shoreline contour should recover wide dry frontage (len={total_shore_len:.1})"
        );
        for s in &spans {
            for &p in &s.points {
                assert!(
                    p.y > center_s.y + 45.0 && !nav2.is_water_at(p),
                    "Pulled-back shoreline point {p:?} must sit on dry friendly North shore"
                );
            }
        }
    }

    #[test]
    fn staggered_hold_front_allows_friendly_corridor_and_flooded_sector_spreads_enroute_units() {
        use crate::battle_groups::{BattleGroup, sector_cell_center};

        let cfg = GameConfig::load_from_disk();
        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);

        // Part 1: Staggered Red echelon (BG 1 at col 6 rows [3,4], BG 2 recessed at col 7 rows [5,6]).
        // Every point in BG 1's friendly approach corridor (between col 6 and col 7, y inside
        // BG 1's vertical span) MUST be friendly, never falsely walled off by BG 2's Voronoi shadow!
        let mut bgs = BattleGroupsState::new();
        bgs.red_groups.push(BattleGroup::new(1, Faction::Red));
        bgs.red_groups.push(BattleGroup::new(2, Faction::Red));
        assert!(bgs.set_group_hold_line(
            Faction::Red,
            1,
            vec![(6, 3), (6, 4)],
            Some(red_hub),
            &cfg
        ));
        assert!(bgs.set_group_hold_line(
            Faction::Red,
            2,
            vec![(7, 5), (7, 6)],
            Some(red_hub),
            &cfg
        ));
        let hold_front = bgs
            .build_faction_hold_front(Faction::Red, Some(blue_hub), -Vec2::X, &cfg)
            .expect("Red hold front should build");

        let bg1_top = sector_cell_center((6, 4), &cfg);
        let bg2_bot = sector_cell_center((7, 5), &cfg);
        // Probe directly west of BG 2's x, inside BG 1's vertical lane near their shared row seam:
        let corridor_pt = Vec2::new(bg2_bot.x - 40.0, bg1_top.y + 80.0);
        assert!(
            !hold_front.is_beyond(corridor_pt),
            "Friendly transit corridor {corridor_pt:?} behind BG 1 must NOT be blocked by recessed BG 2"
        );
        // Probe genuinely west of BG 2 inside BG 2's own vertical lane -> still hostile!
        let beyond_bg2 = Vec2::new(bg2_bot.x - 40.0, bg2_bot.y);
        assert!(
            hold_front.is_beyond(beyond_bg2),
            "Point {beyond_bg2:?} directly in front of BG 2 must remain hostile"
        );

        // Part 2: Flooded Hold sector where a lake extends past the friendly (east) sector edge.
        // En-route Red drones approaching from the east must reach the pulled-back dry shoreline,
        // become `on_frontline = true`, and spread out instead of piling onto one cove point.
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(cfg.clone());
        let mut nav = NavGrid::new(&cfg);
        let grid = cfg.map.build_grid_size;
        let bg1_mid = (sector_cell_center((6, 3), &cfg) + sector_cell_center((6, 4), &cfg)) * 0.5;
        let mut water_cells = Vec::new();
        let gx_min = ((bg1_mid.x - 160.0) / grid).floor() as i32;
        let gx_max = ((bg1_mid.x + 190.0) / grid).ceil() as i32;
        let gy_min = ((bg1_mid.y - 260.0) / grid).floor() as i32;
        let gy_max = ((bg1_mid.y + 260.0) / grid).ceil() as i32;
        for gy in gy_min..=gy_max {
            for gx in gx_min..=gx_max {
                water_cells.push((gx, gy));
            }
        }
        nav.rebuild_from_shapes_and_water(&[], &[], &water_cells);
        app.insert_resource(nav);

        let mut terr = TerritoryState::new(&cfg);
        terr.blue_front.init(blue_hub, Faction::Blue, &cfg);
        terr.red_front.init(red_hub, Faction::Red, &cfg);
        app.insert_resource(terr);

        let mut bgs2 = BattleGroupsState::new();
        bgs2.red_groups.push(BattleGroup::new(1, Faction::Red));
        assert!(bgs2.set_group_hold_line(
            Faction::Red,
            1,
            vec![(6, 3), (6, 4)],
            Some(red_hub),
            &cfg
        ));
        app.insert_resource(bgs2);
        app.add_systems(Update, assign_combat_positions);

        let mut red_lights = Vec::new();
        for i in 0..10 {
            let mut cu = CombatUnit::new(
                DroneKind::LightCombat,
                cfg.drones.light_combat.storage_capacity,
            );
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            // Start just east of the lake (outside sector col 6!)
            let start = Vec2::new(bg1_mid.x + 225.0, bg1_mid.y - 160.0 + i as f32 * 35.0);
            let e = app
                .world_mut()
                .spawn((
                    Faction::Red,
                    Drone {
                        kind: DroneKind::LightCombat,
                    },
                    Transform::from_translation(start.extend(2.0)),
                    Health::new(cfg.drones.light_combat.max_health),
                    Power::new(cfg.drones.light_combat.max_power),
                    cu,
                    BattleGroupMember { group_id: 1 },
                ))
                .id();
            red_lights.push(e);
        }

        // Run assignment twice (first arrives at shoreline spans, second spreads cleanly)
        for _ in 0..2 {
            app.update();
            let targets: Vec<(Entity, Option<Vec2>)> = red_lights
                .iter()
                .map(|&e| (e, app.world().get::<CombatUnit>(e).unwrap().move_target))
                .collect();
            for (e, tgt) in targets {
                if let Some(t) = tgt {
                    app.world_mut().get_mut::<Transform>(e).unwrap().translation = t.extend(2.0);
                }
            }
        }

        let frontline_count = red_lights
            .iter()
            .filter(|&&e| app.world().get::<CombatUnit>(e).unwrap().on_frontline)
            .count();
        assert_eq!(
            frontline_count,
            red_lights.len(),
            "All Red drones on dry shore behind flooded sector must transition to on_frontline"
        );
        let ys: Vec<f32> = red_lights
            .iter()
            .map(|&e| {
                app.world()
                    .get::<CombatUnit>(e)
                    .unwrap()
                    .move_target
                    .unwrap()
                    .y
            })
            .collect();
        let y_span = ys.iter().copied().fold(f32::MIN, f32::max)
            - ys.iter().copied().fold(f32::MAX, f32::min);
        assert!(
            y_span > 220.0,
            "Red drones behind flooded sector must spread along dry shore instead of clumping (y_span={y_span:.1})"
        );
    }

    #[test]
    fn ew_facing_flip_no_double_negation_and_territory_snapshot_facing() {
        use crate::battle_groups::{
            BattleGroup, BattleGroupsState, SectorLineOrientation, sector_cell_center,
            sector_cell_size, sector_grid_dims,
        };

        let cfg = GameConfig::load_from_disk();
        let (cols, rows) = sector_grid_dims(&cfg);
        let c = cols / 2;
        // Upper half of the map (above enemy_hub.y == 0) where naive fallback faces South (-Y)
        let r = (rows * 3 / 4).min(rows - 2);
        let blue_hub = Vec2::new(-cfg.map.width * 0.4, 0.0);
        let red_hub = Vec2::new(cfg.map.width * 0.4, 0.0);

        // 1. Screenshot layout: BG 1 (1s N/S left) + BG 2 (1s E/W right) in upper half of map
        let mut bgs = BattleGroupsState::new();
        bgs.blue_groups.push(BattleGroup::new(1, Faction::Blue));
        bgs.blue_groups.push(BattleGroup::new(2, Faction::Blue));
        bgs.next_blue_id = 3;

        assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![(c, r)], Some(blue_hub), &cfg));
        assert!(bgs.set_group_hold_line(Faction::Blue, 2, vec![(c + 1, r)], Some(blue_hub), &cfg));
        bgs.set_group_hold_orientation(Faction::Blue, 2, SectorLineOrientation::EastWest);

        let r1_init = bgs
            .resolve_group_line(Faction::Blue, 1, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        let r2_init = bgs
            .resolve_group_line(Faction::Blue, 2, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        assert!(r1_init.is_auto_corner && !r1_init.is_locked_corner);
        assert!(
            r2_init.ew_normal.y < -0.9,
            "Without territory snapshot, upper-half defaults South"
        );
        assert!(r1_init.ew_normal.y < -0.9);

        // Flipping BG 2 (1s E/W) must flip BOTH BG 2 and its open 1s auto-corner neighbor BG 1
        // to North (+Y) without double-negating BG 2 back to South.
        bgs.flip_group_hold_facing(Faction::Blue, 2);
        let r1_flip = bgs
            .resolve_group_line(Faction::Blue, 1, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        let r2_flip = bgs
            .resolve_group_line(Faction::Blue, 2, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        let c1 = sector_cell_center((c, r), &cfg);
        assert!(
            r2_flip.ew_normal.y > 0.9,
            "Flipping 1s E/W BG next to open 1s auto-corner must face North (+Y), got {:?}",
            r2_flip.ew_normal
        );
        assert!(
            r1_flip.ew_normal.y > 0.9,
            "Open 1s auto-corner must swing to match flipped E/W neighbor (+Y), got {:?}",
            r1_flip.ew_normal
        );
        assert!(
            r1_flip.points[2].y > c1.y + 100.0,
            "Flipped auto-corner vertical leg must extend North into L-shape, got {:?}",
            r1_flip.points[2]
        );

        // Preview parity: previewing BG 2 with flip=true must match committed resolution
        let prev2 = bgs
            .preview_group_line(
                Faction::Blue,
                2,
                false,
                &[(c + 1, r)],
                SectorLineOrientation::EastWest,
                None,
                true,
                Some(red_hub),
                Vec2::X,
                &cfg,
            )
            .unwrap();
        assert_eq!(prev2.ew_normal, r2_flip.ew_normal);
        assert_eq!(prev2.points, r2_flip.points);

        // 2. Territory-aware facing: Blue owns South of (c+1, r), Red owns North of (c+1, r).
        //    Even in the upper half of the map, suggest_ew_facing_north must choose North (+Y).
        let mut territory = TerritoryState::new(&cfg);
        let center_r = sector_cell_center((c + 1, r), &cfg);
        let sz = sector_cell_size(&cfg);
        let hw = territory.map_width * 0.5;
        let hh = territory.map_height * 0.5;
        for cy in 0..territory.rows {
            let wy = (cy as f32 + 0.5) * territory.cell_size - hh;
            for cx in 0..territory.cols {
                let wx = (cx as f32 + 0.5) * territory.cell_size - hw;
                if (wx - center_r.x).abs() <= sz.x * 0.6 {
                    if wy < center_r.y && wy >= center_r.y - sz.y {
                        territory.owners[cy * territory.cols + cx] = Some(Faction::Blue);
                    } else if wy > center_r.y && wy <= center_r.y + sz.y {
                        territory.owners[cy * territory.cols + cx] = Some(Faction::Red);
                    }
                }
            }
        }
        territory.sync_known_from_owners();
        assert!(
            territory.suggest_ew_facing_north(Faction::Blue, &[(c + 1, r)], Some(red_hub), &cfg),
            "With Blue South and Red North, territory-aware facing must suggest North (+Y)"
        );

        // Snapshot that facing onto BG 2 (without manual flip): both BG 2 and BG 1 must face North
        bgs.flip_group_hold_facing(Faction::Blue, 2); // reset manual flip back to false
        bgs.set_group_hold_ew_face_north(Faction::Blue, 2, Some(true));
        let r1_snap = bgs
            .resolve_group_line(Faction::Blue, 1, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        let r2_snap = bgs
            .resolve_group_line(Faction::Blue, 2, false, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        assert!(r2_snap.ew_normal.y > 0.9);
        assert!(r1_snap.ew_normal.y > 0.9);
        assert!(r1_snap.points[2].y > c1.y + 100.0);

        // Neutral tie falls back to enemy Hub Y (upper half -> South)
        let empty_territory = TerritoryState::new(&cfg);
        assert!(
            !empty_territory.suggest_ew_facing_north(
                Faction::Blue,
                &[(c + 1, r)],
                Some(red_hub),
                &cfg
            ),
            "Neutral tie in upper half of map must fall back to facing South toward enemy Hub Y"
        );
    }

    #[test]
    fn majority_lake_sector_invalid_when_revealed_and_hidden_order_abandoned_on_reveal() {
        use crate::battle_groups::{
            BattleGroup, BattleGroupsState, abandon_revealed_majority_lake_orders,
            is_sector_known_majority_lake, is_sector_majority_lake, sector_cell_center,
            sector_cell_size,
        };
        use crate::fog::FogOfWar;

        let cfg = GameConfig::load_from_disk();
        let grid = cfg.map.build_grid_size;
        let blue_hub = Vec2::new(-cfg.map.width * 0.4, 0.0);

        let lake_cell = (10usize, 5usize);
        let partial_cell = (11usize, 5usize);
        let lake_center = sector_cell_center(lake_cell, &cfg);
        let partial_center = sector_cell_center(partial_cell, &cfg);
        let sz = sector_cell_size(&cfg);

        // Paint ~75% water in `lake_cell` (majority lake) and ~30% water in `partial_cell` (valid)
        let mut water_cells = Vec::new();
        for (center, x_frac, y_frac) in [
            (lake_center, 0.45_f32, 0.45_f32),    // 90% x 90% = ~81% water
            (partial_center, 0.20_f32, 0.20_f32), // ~40% x ~40% (rounded to 40u tiles) = ~25% water
        ] {
            let gx_min = ((center.x - sz.x * x_frac) / grid).floor() as i32;
            let gx_max = ((center.x + sz.x * x_frac) / grid).floor() as i32;
            let gy_min = ((center.y - sz.y * y_frac) / grid).floor() as i32;
            let gy_max = ((center.y + sz.y * y_frac) / grid).floor() as i32;
            for gy in gy_min..=gy_max {
                for gx in gx_min..=gx_max {
                    water_cells.push((gx, gy));
                }
            }
        }
        let mut nav = NavGrid::new(&cfg);
        nav.rebuild_from_shapes_and_water(&[], &[], &water_cells);
        let fog = FogOfWar::new(&cfg);

        assert!(is_sector_majority_lake(lake_cell, &nav, &cfg));
        assert!(!is_sector_majority_lake(partial_cell, &nav, &cfg));

        // While hidden in fog, `lake_cell` is NOT known to be majority lake (selectable!)
        assert!(
            !is_sector_known_majority_lake(lake_cell, Faction::Blue, &nav, &fog, &cfg),
            "Hidden majority-lake sector must remain selectable until revealed"
        );

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(cfg.clone());
        app.insert_resource(nav);
        app.insert_resource(fog);

        let mut terr = TerritoryState::new(&cfg);
        terr.blue_front.hub_pos = Some(blue_hub);
        // Paint friendly Blue territory on `(9, 5)` (taken by BG 3) and `(8, 5)` (nearest free friendly),
        // plus hostile Red territory on `(10, 4)` so relocation must skip both occupied and hostile cells.
        let occupied_friendly = (9usize, 5usize);
        let nearest_free_friendly = (8usize, 5usize);
        let nearby_hostile = (10usize, 4usize);
        for (cell, owner) in [
            (occupied_friendly, Some(Faction::Blue)),
            (nearest_free_friendly, Some(Faction::Blue)),
            (nearby_hostile, Some(Faction::Red)),
        ] {
            let center = sector_cell_center(cell, &cfg);
            let gx_min = ((center.x - sz.x * 0.45) / terr.cell_size).floor() as isize;
            let gx_max = ((center.x + sz.x * 0.45) / terr.cell_size).ceil() as isize;
            let gy_min = ((center.y - sz.y * 0.45) / terr.cell_size).floor() as isize;
            let gy_max = ((center.y + sz.y * 0.45) / terr.cell_size).ceil() as isize;
            for wy in gy_min..=gy_max {
                for wx in gx_min..=gx_max {
                    let p = Vec2::new(wx as f32 * terr.cell_size, wy as f32 * terr.cell_size);
                    let cx = (((p.x + terr.map_width * 0.5) / terr.cell_size).floor() as isize)
                        .clamp(0, terr.cols as isize - 1) as usize;
                    let cy = (((p.y + terr.map_height * 0.5) / terr.cell_size).floor() as isize)
                        .clamp(0, terr.rows as isize - 1) as usize;
                    let idx = cy * terr.cols + cx;
                    terr.owners[idx] = owner;
                }
            }
        }
        terr.sync_known_from_owners();
        app.insert_resource(terr);

        let mut bgs = BattleGroupsState::new();
        bgs.blue_groups.push(BattleGroup::new(1, Faction::Blue));
        bgs.blue_groups.push(BattleGroup::new(2, Faction::Blue));
        bgs.blue_groups.push(BattleGroup::new(3, Faction::Blue));
        assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![lake_cell], Some(blue_hub), &cfg));
        assert!(bgs.set_group_hold_line(
            Faction::Blue,
            2,
            vec![partial_cell],
            Some(blue_hub),
            &cfg
        ));
        assert!(bgs.set_group_hold_line(
            Faction::Blue,
            3,
            vec![occupied_friendly],
            Some(blue_hub),
            &cfg
        ));
        app.insert_resource(bgs);
        app.add_systems(Update, abandon_revealed_majority_lake_orders);

        // Tick while hidden: BG 1's Hold order on the hidden lake must stay active
        app.update();
        assert_eq!(
            app.world()
                .resource::<BattleGroupsState>()
                .group(Faction::Blue, 1)
                .unwrap()
                .hold_sector_line,
            vec![lake_cell],
            "Hold order on unexplored majority-lake sector must persist while hidden"
        );

        // Now reveal all sectors in Blue fog-of-war:
        // BG 1's invalid Hold order on `lake_cell` must relocate to the nearest friendly,
        // unoccupied sector (`nearest_free_friendly`, skipping occupied `(9, 5)` and hostile `(10, 4)`),
        // instead of returning to the Hub!
        app.world_mut().resource_mut::<FogOfWar>().debug_reveal_all = true;
        {
            let nav_r = app.world().resource::<NavGrid>();
            let fog_r = app.world().resource::<FogOfWar>();
            assert!(is_sector_known_majority_lake(
                lake_cell,
                Faction::Blue,
                nav_r,
                fog_r,
                &cfg
            ));
            assert!(!is_sector_known_majority_lake(
                partial_cell,
                Faction::Blue,
                nav_r,
                fog_r,
                &cfg
            ));
        }
        app.update();

        let bgs_after = app.world().resource::<BattleGroupsState>();
        assert_eq!(
            bgs_after.group(Faction::Blue, 1).unwrap().hold_sector_line,
            vec![nearest_free_friendly],
            "Abandoned majority-lake Hold order must relocate to nearest friendly unoccupied sector"
        );
        assert_eq!(
            bgs_after.group(Faction::Blue, 2).unwrap().hold_sector_line,
            vec![partial_cell],
            "Hold order on revealed minority-lake sector must remain active"
        );
    }

    #[test]
    fn ns_line_east_of_enemy_hub_faces_hub_and_flips_cleanly_for_encirclement() {
        use crate::battle_groups::{
            BattleGroup, BattleGroupsState, sector_cell_center, sector_cell_for_pos,
        };

        let cfg = GameConfig::load_from_disk();
        let blue_hub = Vec2::new(-cfg.map.width * 0.4, 0.0);
        let red_hub = Vec2::new(cfg.map.width * 0.35, 0.0);
        let (red_col, red_row) = sector_cell_for_pos(red_hub, &cfg);
        let east_of_red = (red_col + 1, red_row);
        let west_of_red = (red_col.saturating_sub(2), red_row);

        let mut bgs = BattleGroupsState::new();
        bgs.blue_groups.push(BattleGroup::new(1, Faction::Blue));
        bgs.blue_groups.push(BattleGroup::new(2, Faction::Blue));
        assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![east_of_red], Some(blue_hub), &cfg));
        assert!(bgs.set_group_hold_line(Faction::Blue, 2, vec![west_of_red], Some(blue_hub), &cfg));

        // 1. N/S line east of Red Hub automatically faces West (-X) toward Red Hub
        let res_east = bgs
            .resolve_group_line(Faction::Blue, 1, false, Some(red_hub), Vec2::X, &cfg)
            .expect("resolve east line");
        assert!(
            res_east.ns_normal.x < -0.5 && res_east.segment_normals.iter().all(|n| n.x < -0.5),
            "Blue N/S line east of Red Hub must auto-face West toward Red Hub, got {:?}",
            res_east.ns_normal
        );

        // 2. Unified FactionHoldFront keeps rear (east of BG 1) friendly and pocket (Red Hub) hostile
        let front = bgs
            .build_faction_hold_front(Faction::Blue, Some(red_hub), Vec2::X, &cfg)
            .expect("build hold front");
        let bg1_center = sector_cell_center(east_of_red, &cfg);
        assert!(
            !front.is_beyond(bg1_center + Vec2::new(120.0, 0.0)),
            "Rear side (east) of west-facing Blue encircling line must remain friendly"
        );
        assert!(
            front.is_beyond(red_hub),
            "Red Hub trapped between west- and east-facing Blue Hold lines must be hostile"
        );

        // 3. Flipping Hold facing on an N/S line reverses its facing (West <-> East)
        bgs.flip_group_hold_facing(Faction::Blue, 1);
        let res_flipped = bgs
            .resolve_group_line(Faction::Blue, 1, false, Some(red_hub), Vec2::X, &cfg)
            .expect("resolve flipped east line");
        assert!(
            res_flipped.ns_normal.x > 0.5 && res_flipped.segment_normals.iter().all(|n| n.x > 0.5),
            "Flipping facing on an N/S line must reverse its East/West normal, got {:?}",
            res_flipped.ns_normal
        );
    }

    #[test]
    fn ai_aggressiveness_prevents_static_frontline_containment_and_scales_bravery() {
        use crate::battle_groups::BattleGroup;
        use crate::enemy_ai::combat::intel::SectorIntelGrid;
        use crate::enemy_ai::combat::tactics::should_elastic_retreat;

        let cfg = GameConfig::load_from_disk();
        let terr = TerritoryState::new(&cfg);
        let mut intel = SectorIntelGrid::default();
        intel.ensure_dims(&cfg);

        // Static Blue defender sitting on `front_col` on Blue's/mid side (`prev == observed -> delta == 0`)
        // must NOT trigger defensive ContainThrust pullback!
        let blue_col = 2usize;
        let front_col = 8usize;
        let red_col = 18usize;
        let idx = 4 * intel.cols + front_col;
        intel.cells[idx].observed_blue_power = 22.0;
        intel.cells[idx].prev_blue_power = 22.0;
        assert!(
            intel
                .detect_blue_thrust(front_col, red_col, blue_col, &terr, 0.55, &cfg)
                .is_none(),
            "Static Blue defender on mid-map front_col must not trigger ContainThrust pullback"
        );

        // Active eastern penetration (`col > front_col`) MUST still trigger ContainThrust
        let pen_idx = 4 * intel.cols + (front_col + 1);
        intel.cells[pen_idx].observed_blue_power = 12.0;
        intel.cells[pen_idx].prev_blue_power = 0.0;
        assert!(
            intel
                .detect_blue_thrust(front_col, red_col, blue_col, &terr, 0.85, &cfg)
                .is_some(),
            "Eastern Blue penetration past front_col must trigger ContainThrust"
        );

        // Higher aggressiveness makes Elastic Retreat braver (holds ground at 35% Lights & 1.75x
        // local odds vs retreating at low aggressiveness)
        let mut bg = BattleGroup::new(1, Faction::Red);
        bg.hold_sector_line = vec![(front_col, 4)];
        bg.peak_count = cfg.battle_groups.max_light_combat.max(20);
        bg.light_count = ((cfg.battle_groups.max_light_combat as f32) * 0.35).round() as usize;
        bg.heavy_count = 3;
        let my_power = bg.light_count as f32 + bg.heavy_count as f32 * 3.0;
        let target_local_blue = my_power * 1.75;
        // `lane_blue_power` adds 0.50 * cell(front_col + 1) (= 6.0 from pen_idx), so set `idx` accordingly.
        intel.cells[idx].observed_blue_power = (target_local_blue - 6.0).max(1.0);
        assert!(
            should_elastic_retreat(&bg, &intel, 0.30, 0.25, false, &cfg),
            "Low-aggressiveness AI should elastically retreat at 35% Lights / 1.75x odds"
        );
        assert!(
            !should_elastic_retreat(&bg, &intel, 0.30, 0.85, false, &cfg),
            "High-aggressiveness AI should stay committed and fight at 35% Lights / 1.75x odds"
        );
        assert!(
            !should_elastic_retreat(&bg, &intel, 0.30, 0.25, true, &cfg),
            "Even low-aggressiveness AI must NOT elastically retreat when defending Red's Hub doorstep"
        );
    }

    #[test]
    fn disabled_drones_excluded_from_battle_groups_and_reassigned_on_recovery() {
        use crate::battle_groups::{BattleGroup, BattleGroupMember, BattleGroupsState};

        let cfg = GameConfig::load_from_disk();
        let mut app = App::new();
        app.insert_resource(cfg.clone());
        let mut bgs = BattleGroupsState::new();
        bgs.blue_groups.push(BattleGroup::new(1, Faction::Blue));
        bgs.blue_groups.push(BattleGroup::new(2, Faction::Blue));
        app.insert_resource(bgs);
        app.add_systems(Update, sync_battle_groups);

        // Spawn 6 active Lights in BG 1 (3 will become disabled) + 2 active Lights in BG 2,
        // plus 1 active Heavy in BG 1 (will run out of fuel).
        let mut bg1_lights = Vec::new();
        for i in 0..6 {
            let e = app
                .world_mut()
                .spawn((
                    Faction::Blue,
                    Drone {
                        kind: DroneKind::LightCombat,
                    },
                    Health::new(cfg.drones.light_combat.max_health),
                    Power::new(cfg.drones.light_combat.max_power),
                    BattleGroupMember { group_id: 1 },
                    Transform::from_xyz(i as f32 * 10.0, 0.0, 1.0),
                ))
                .id();
            bg1_lights.push(e);
        }
        for i in 0..2 {
            app.world_mut().spawn((
                Faction::Blue,
                Drone {
                    kind: DroneKind::LightCombat,
                },
                Health::new(cfg.drones.light_combat.max_health),
                Power::new(cfg.drones.light_combat.max_power),
                BattleGroupMember { group_id: 2 },
                Transform::from_xyz(i as f32 * 10.0, 50.0, 1.0),
            ));
        }
        let bg1_heavy = app
            .world_mut()
            .spawn((
                Faction::Blue,
                Drone {
                    kind: DroneKind::HeavyCombat,
                },
                Health::new(cfg.drones.heavy_combat.max_health),
                Fuel::new(cfg.drones.heavy_combat.max_power),
                BattleGroupMember { group_id: 1 },
                Transform::from_xyz(0.0, -50.0, 1.0),
            ))
            .id();

        app.update();
        {
            let bgs = app.world().resource::<BattleGroupsState>();
            assert_eq!(bgs.group(Faction::Blue, 1).unwrap().light_count, 6);
            assert_eq!(bgs.group(Faction::Blue, 1).unwrap().heavy_count, 1);
            assert_eq!(bgs.group(Faction::Blue, 2).unwrap().light_count, 2);
        }

        // Disable 3 Lights in BG 1 via 3 distinct causes + Heavy via empty Diesel fuel:
        //  - light[0]: Heavy damage (disabled)
        //  - light[1]: OverCapDisabled
        //  - light[2]: Empty battery (Power == 0)
        //  - bg1_heavy: Empty diesel (Fuel == 0)
        {
            let mut h = app
                .world_mut()
                .get_mut::<Health>(bg1_lights[0])
                .expect("health");
            h.current = h.max * (cfg.health.heavy_threshold * 0.5);
            assert!(h.is_disabled(&cfg.health));
        }
        app.world_mut()
            .entity_mut(bg1_lights[1])
            .insert(OverCapDisabled);
        app.world_mut()
            .get_mut::<Power>(bg1_lights[2])
            .expect("power")
            .current = 0.0;
        app.world_mut()
            .get_mut::<Fuel>(bg1_heavy)
            .expect("fuel")
            .current = 0.0;

        app.update();
        {
            let bgs = app.world().resource::<BattleGroupsState>();
            assert_eq!(
                bgs.group(Faction::Blue, 1).unwrap().light_count,
                3,
                "Damage-, overcap-, and battery-disabled Lights must not count in BG 1"
            );
            assert_eq!(
                bgs.group(Faction::Blue, 1).unwrap().heavy_count,
                0,
                "Out-of-fuel Heavy must not count in BG 1"
            );
            assert_eq!(bgs.group(Faction::Blue, 2).unwrap().light_count, 2);
            for &e in &[bg1_lights[0], bg1_lights[1], bg1_lights[2], bg1_heavy] {
                assert!(
                    app.world().entity(e).get::<BattleGroupMember>().is_none(),
                    "Disabled drone must lose BattleGroupMember so it is reassigned fresh on recovery"
                );
            }
        }

        // Recover light[0] (repaired): BG 2 currently has fewer Lights (2 vs BG 1's 3), so
        // standard new-drone assignment MUST assign the recovered drone to BG 2!
        {
            let mut h = app
                .world_mut()
                .get_mut::<Health>(bg1_lights[0])
                .expect("health");
            h.current = h.max;
        }
        app.update();
        assert_eq!(
            app.world()
                .entity(bg1_lights[0])
                .get::<BattleGroupMember>()
                .copied(),
            Some(BattleGroupMember { group_id: 2 }),
            "Recovered Light should be assigned to fewest-Lights BG (BG 2), not blindly back to BG 1"
        );

        // Recover remaining disabled drones (cap restored, recharged, refueled): all get reassigned
        app.world_mut()
            .entity_mut(bg1_lights[1])
            .remove::<OverCapDisabled>();
        app.world_mut()
            .get_mut::<Power>(bg1_lights[2])
            .expect("power")
            .current = cfg.drones.light_combat.max_power;
        app.world_mut()
            .get_mut::<Fuel>(bg1_heavy)
            .expect("fuel")
            .current = cfg.drones.heavy_combat.max_power;

        app.update();
        let bgs = app.world().resource::<BattleGroupsState>();
        let g1 = bgs.group(Faction::Blue, 1).unwrap();
        let g2 = bgs.group(Faction::Blue, 2).unwrap();
        assert_eq!(g1.light_count + g2.light_count, 8);
        assert_eq!(g1.light_count, 4);
        assert_eq!(g2.light_count, 4);
        assert_eq!(g1.heavy_count + g2.heavy_count, 1);
        assert!(
            app.world()
                .entity(bg1_heavy)
                .get::<BattleGroupMember>()
                .is_some()
        );
    }

    #[test]
    fn red_ai_flanks_center_wall_double_envelops_and_breaks_out_of_contain_thrust() {
        use crate::battle_groups::{BattleGroup, BattleGroupsState, sector_grid_dims};
        use crate::enemy_ai::combat::frontline::FrontStrategy;
        use crate::enemy_ai::combat::intel::SectorIntelGrid;
        use crate::enemy_ai::combat::operations::{
            OperationKind, OperationState, apply_coordinated_operation, update_operation_plan,
        };
        use crate::enemy_ai::combat::tactics::{LaneDoctrine, build_lane_bands};

        let cfg = GameConfig::load_from_disk();
        let nav = NavGrid::new(&cfg);
        let terr = TerritoryState::new(&cfg);
        let (cols, rows) = sector_grid_dims(&cfg);
        assert!(rows >= 6, "Test requires at least 6 sector rows");

        // 1. Seeded LaneDoctrine varies across seeds and OuterPincer prioritizes outer edges first
        let mut seen = std::collections::HashSet::new();
        for seed in 0..32u64 {
            seen.insert(LaneDoctrine::from_seed(seed));
        }
        assert_eq!(seen.len(), 4, "Seeds must cover all 4 lane doctrines");
        let pincer_bands = build_lane_bands(rows / 2, rows, LaneDoctrine::OuterPincer);
        assert!(
            pincer_bands[0].contains(&(rows - 1)) && pincer_bands[1].contains(&0),
            "OuterPincer must prioritize North and South outer map edges first: {pincer_bands:?}"
        );

        // 2. Centered mid-map Blue brick wall (avg_row == mid_row) with open North & South flanks
        //    must trigger FlankingHook AND launch a double-envelopment pincer on both edges with 3 BGs!
        let front_col = cols / 2;
        let red_hub_pos = Vec2::new(cfg.map.start_x_offset, 0.0);
        let (red_col, red_row) = sector_cell_for_pos(red_hub_pos, &cfg);
        let hub_shield_col = red_col - 1;
        let blue_col = sector_cell_for_pos(Vec2::new(-cfg.map.start_x_offset, 0.0), &cfg).0;
        let mut intel = SectorIntelGrid::default();
        intel.ensure_dims(&cfg);
        let mid_a = (rows / 2).saturating_sub(1);
        let mid_b = rows / 2;
        intel.cells[mid_a * cols + (front_col - 1)].observed_blue_power = 24.0;
        intel.cells[mid_b * cols + (front_col - 1)].observed_blue_power = 24.0;
        let no_hub_threat = intel.assess_hub_threat(red_col, red_row, blue_col, &terr, &cfg);

        let mut op = OperationState {
            elapsed_secs: 10.0,
            ..Default::default()
        };
        let ready = vec![(1, 0), (2, 1), (3, 2)];
        let arrived: std::collections::HashMap<u32, bool> =
            [(1, true), (2, true), (3, true)].into_iter().collect();

        let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);
        update_operation_plan(
            1.0,
            &mut op,
            front_col,
            red_col,
            blue_col,
            cols,
            rows,
            red_hub,
            &ready,
            &arrived,
            &no_hub_threat,
            &intel,
            &nav,
            &terr,
            &FrontStrategy::default(),
            0.85,
            &cfg,
        );
        assert!(
            matches!(op.kind, OperationKind::FlankingHook { .. }),
            "Centered mid-map Blue wall with open outer flanks must trigger FlankingHook, got {:?}",
            op.kind
        );

        let mut bgs = BattleGroupsState::new();
        for id in 1..=3 {
            let mut g = BattleGroup::new(id, Faction::Red);
            g.light_count = 16;
            bgs.red_groups.push(g);
        }
        let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);
        let blue_hub = Some(Vec2::new(-cfg.map.start_x_offset, 0.0));
        let mut fc = front_col;
        let applied = apply_coordinated_operation(
            &mut op,
            &mut bgs,
            &ready,
            &mut fc,
            red_col,
            red_row,
            hub_shield_col,
            blue_col,
            rows / 2,
            cols,
            rows,
            &pincer_bands,
            red_hub,
            blue_hub,
            &nav,
            &terr,
            &no_hub_threat,
            &intel,
            &FrontStrategy::default(),
            0.85,
            &cfg,
        );
        assert!(applied);
        let g2_row = bgs.group(Faction::Red, 2).unwrap().hold_sector_line[0].1;
        let g3_row = bgs.group(Faction::Red, 3).unwrap().hold_sector_line[0].1;
        assert!(
            (g2_row >= rows - 2 && g3_row <= 1) || (g3_row >= rows - 2 && g2_row <= 1),
            "3-BG FlankingHook against centered wall must double-envelop North & South edges (g2_row={g2_row}, g3_row={g3_row}, rows={rows})"
        );

        // 3. Mid-map ContainThrust with 3 ready BGs:
        //    (a) Surplus BG 3 actively counter-flanks WEST of `block_col` instead of parking on it
        //    (b) After contain_counter_secs, Red breaks out of ContainThrust into FlankingHook!
        let thrust_col = front_col + 1;
        intel.cells[mid_b * cols + thrust_col].observed_blue_power = 20.0;
        let mid_threat = intel.assess_hub_threat(red_col, red_row, blue_col, &terr, &cfg);
        let mut contain_op = OperationState::default();
        contain_op.switch_to(OperationKind::ContainThrust {
            thrust_col,
            thrust_row: mid_b,
            is_northern_half: true,
        });
        let block_col = (thrust_col + 1).min(hub_shield_col);
        let mut bgs2 = BattleGroupsState::new();
        for id in 1..=3 {
            let mut g = BattleGroup::new(id, Faction::Red);
            g.light_count = 16;
            bgs2.red_groups.push(g);
        }
        let mut fc2 = front_col;
        apply_coordinated_operation(
            &mut contain_op,
            &mut bgs2,
            &ready,
            &mut fc2,
            red_col,
            red_row,
            hub_shield_col,
            blue_col,
            rows / 2,
            cols,
            rows,
            &pincer_bands,
            red_hub,
            blue_hub,
            &nav,
            &terr,
            &mid_threat,
            &intel,
            &FrontStrategy::default(),
            0.85,
            &cfg,
        );
        let surplus_col = bgs2.group(Faction::Red, 3).unwrap().hold_sector_line[0].0;
        assert!(
            surplus_col < block_col,
            "Surplus BG 3 during ContainThrust must counter-flank west of block_col ({surplus_col} < {block_col})"
        );

        // Advance ContainThrust elapsed past counter-offensive timeout -> breaks out into FlankingHook
        contain_op.elapsed_secs = 20.0;
        update_operation_plan(
            1.0,
            &mut contain_op,
            front_col,
            red_col,
            blue_col,
            cols,
            rows,
            red_hub,
            &ready,
            &arrived,
            &mid_threat,
            &intel,
            &nav,
            &terr,
            &FrontStrategy::default(),
            0.85,
            &cfg,
        );
        assert!(
            matches!(contain_op.kind, OperationKind::FlankingHook { .. }),
            "Stalled mid-map ContainThrust with surplus BGs must break out into FlankingHook, got {:?}",
            contain_op.kind
        );
        assert!(
            contain_op.contain_cooldown_secs > 0.0,
            "Breaking out of ContainThrust must set contain_cooldown_secs to prevent immediate re-freeze"
        );
    }

    #[test]
    fn hub_proximity_prioritizes_defend_hub_and_counterattack_over_northern_flanking_lanes() {
        use crate::battle_groups::{
            BattleGroup, BattleGroupsState, SectorLineOrientation, sector_cell_for_pos,
            sector_grid_dims,
        };
        use crate::enemy_ai::combat::frontline::FrontStrategy;
        use crate::enemy_ai::combat::intel::{HubThreatLevel, SectorIntelGrid};
        use crate::enemy_ai::combat::operations::{
            OperationKind, OperationState, apply_coordinated_operation, update_operation_plan,
        };
        use crate::enemy_ai::combat::tactics::{
            LaneDoctrine, build_lane_bands, red_hub_shield_col,
        };

        let cfg = GameConfig::load_from_disk();
        let (cols, rows) = sector_grid_dims(&cfg);
        let nav = NavGrid::new(&cfg);
        let terr = TerritoryState::new(&cfg);
        let sx = crate::map::effective_start_x_offset(&cfg);
        let red_hub = crate::map::snap_hub_to_grid(Vec2::new(sx, 0.0), &cfg);
        let blue_hub = crate::map::snap_hub_to_grid(Vec2::new(-sx, 0.0), &cfg);
        let (red_col, red_row) = sector_cell_for_pos(red_hub, &cfg);
        let (blue_col, blue_row) = sector_cell_for_pos(blue_hub, &cfg);
        let hub_shield_col = red_hub_shield_col(red_hub, red_col, red_row, blue_col, &cfg);
        let north_bands = build_lane_bands(red_row, rows, LaneDoctrine::NorthEdgeFirst);

        // 1. Reproduce the screenshot failure: Blue parks TWO stationary BGs right next to / on
        //    Red's Hub (`(red_col - 1, red_row)` and `(red_col, red_row)`), while Red was
        //    previously running a North-edge FlankingHook with contain_cooldown active!
        let mut intel = SectorIntelGrid::default();
        intel.ensure_dims(&cfg);
        let bg1_cell = (red_col - 1, red_row);
        let bg2_cell = (red_col, red_row);
        for &c in &[bg1_cell, bg2_cell] {
            let idx = c.1 * cols + c.0;
            intel.cells[idx].observed_blue_power = 22.0;
            intel.cells[idx].prev_blue_power = 22.0; // stationary!
        }

        let threat = intel.assess_hub_threat(red_col, red_row, blue_col, &terr, &cfg);
        assert_eq!(
            threat.level,
            HubThreatLevel::Critical,
            "Blue forces on & adjacent to Red's Hub must trigger Critical Hub threat even when stationary"
        );
        assert_eq!(
            (threat.primary_col, threat.primary_row),
            bg2_cell,
            "The Blue force directly inside Red's Hub sector must be ranked highest urgency"
        );

        let mut op = OperationState {
            kind: OperationKind::FlankingHook {
                hook_north: true,
                hook_col: red_col - 5,
                turn_inward: false,
            },
            elapsed_secs: 25.0,
            contain_cooldown_secs: 15.0, // even with cooldown active, Hub defense must override!
            last_contained_col: red_col,
            ..Default::default()
        };
        let ready = vec![(1, 0), (2, 1)];
        let arrived: std::collections::HashMap<u32, bool> =
            [(1, true), (2, true)].into_iter().collect();

        update_operation_plan(
            1.0,
            &mut op,
            hub_shield_col.saturating_sub(4),
            red_col,
            blue_col,
            cols,
            rows,
            red_hub,
            &ready,
            &arrived,
            &threat,
            &intel,
            &nav,
            &terr,
            &FrontStrategy::default(),
            0.85,
            &cfg,
        );
        assert!(
            matches!(
                op.kind,
                OperationKind::DefendHub {
                    level: HubThreatLevel::Critical,
                    ..
                }
            ),
            "Critical Hub threat must immediately override northern FlankingHook, got {:?}",
            op.kind
        );

        let mut bgs = BattleGroupsState::new();
        for id in 1..=2 {
            let mut g = BattleGroup::new(id, Faction::Red);
            g.light_count = 18;
            g.heavy_count = 4;
            bgs.red_groups.push(g);
        }
        let mut fc = hub_shield_col.saturating_sub(4);
        assert!(apply_coordinated_operation(
            &mut op,
            &mut bgs,
            &ready,
            &mut fc,
            red_col,
            red_row,
            hub_shield_col,
            blue_col,
            blue_row,
            cols,
            rows,
            &north_bands,
            red_hub,
            Some(blue_hub),
            &nav,
            &terr,
            &threat,
            &intel,
            &FrontStrategy::default(),
            0.85,
            &cfg,
        ));
        let g1_cell = bgs.group(Faction::Red, 1).unwrap().hold_sector_line[0];
        let g2_cell = bgs.group(Faction::Red, 2).unwrap().hold_sector_line[0];
        assert!(
            g1_cell.0 >= red_col - 2 && g1_cell.1.abs_diff(red_row) <= 1,
            "Red BG 1 must directly counterattack Blue near Red's Hub (not wander north), got {g1_cell:?}"
        );
        assert!(
            g2_cell.0 >= red_col - 2 && g2_cell.1.abs_diff(red_row) <= 1,
            "Red BG 2 must directly counterattack Blue near Red's Hub (not wander north), got {g2_cell:?}"
        );
        assert!(
            g1_cell == bg2_cell || g2_cell == bg2_cell,
            "At least one Red BG must counterattack directly into the besieged Hub sector {bg2_cell:?} (got {g1_cell:?}, {g2_cell:?})"
        );

        // 2. Blue sneaking behind (East of) Red's Hub must trigger Critical DefendHub facing East!
        let mut intel_rear = SectorIntelGrid::default();
        intel_rear.ensure_dims(&cfg);
        let rear_cell = (red_col + 1, red_row);
        intel_rear.cells[rear_cell.1 * cols + rear_cell.0].observed_blue_power = 18.0;
        let rear_threat = intel_rear.assess_hub_threat(red_col, red_row, blue_col, &terr, &cfg);
        assert_eq!(rear_threat.level, HubThreatLevel::Critical);
        let mut op_rear = OperationState::default();
        let ready_one = vec![(1, 0)];
        update_operation_plan(
            1.0,
            &mut op_rear,
            hub_shield_col,
            red_col,
            blue_col,
            cols,
            rows,
            red_hub,
            &ready_one,
            &arrived,
            &rear_threat,
            &intel_rear,
            &nav,
            &terr,
            &FrontStrategy::default(),
            0.70,
            &cfg,
        );
        let mut bgs_rear = BattleGroupsState::new();
        let mut g1 = BattleGroup::new(1, Faction::Red);
        g1.light_count = 18;
        bgs_rear.red_groups.push(g1);
        let mut fc_r = hub_shield_col;
        apply_coordinated_operation(
            &mut op_rear,
            &mut bgs_rear,
            &ready_one,
            &mut fc_r,
            red_col,
            red_row,
            hub_shield_col,
            blue_col,
            blue_row,
            cols,
            rows,
            &north_bands,
            red_hub,
            Some(blue_hub),
            &nav,
            &terr,
            &rear_threat,
            &intel_rear,
            &FrontStrategy::default(),
            0.70,
            &cfg,
        );
        let resolved_rear = bgs_rear
            .resolve_group_line(Faction::Red, 1, false, Some(blue_hub), -Vec2::X, &cfg)
            .expect("Rear defense line should resolve");
        assert_eq!(
            bgs_rear
                .group(Faction::Red, 1)
                .unwrap()
                .hold_single_orientation,
            SectorLineOrientation::NorthSouth
        );
        assert!(
            resolved_rear.ns_normal.x > 0.5,
            "Red BG counterattacking Blue behind Red's Hub must face East (+X), got {:?}",
            resolved_rear.ns_normal
        );

        // 3. High threat (inside ~3000u high-alert perimeter, outside ~1480u critical perimeter)
        //    commits majority (2 of 3) to defend/counterattack, whereas distant Blue force near
        //    Blue's Hub (`HubThreatLevel::None`) leaves full offensive priority.
        let mut intel_high = SectorIntelGrid::default();
        intel_high.ensure_dims(&cfg);
        let high_offset = ((3000.0 / sector_cell_size(&cfg).x).floor() as usize).clamp(3, 5);
        let high_cell = (red_col - high_offset, red_row);
        intel_high.cells[high_cell.1 * cols + high_cell.0].observed_blue_power = 14.0;
        let high_threat = intel_high.assess_hub_threat(red_col, red_row, blue_col, &terr, &cfg);
        assert_eq!(high_threat.level, HubThreatLevel::High);

        let mut intel_far = SectorIntelGrid::default();
        intel_far.ensure_dims(&cfg);
        let far_cell = (blue_col + 2, blue_row);
        intel_far.cells[far_cell.1 * cols + far_cell.0].observed_blue_power = 24.0;
        let far_threat = intel_far.assess_hub_threat(red_col, red_row, blue_col, &terr, &cfg);
        assert_eq!(
            far_threat.level,
            HubThreatLevel::None,
            "Blue forces near Blue's own Hub must NOT trigger Red Hub defense"
        );
    }

    #[test]
    fn reassigned_bg_retreating_from_hostile_side_spreads_cleanly_without_spinning_pairs() {
        use crate::battle_groups::{
            BattleGroup, BattleGroupMember, BattleGroupsState, SectorLineOrientation,
            sector_cell_center,
        };
        use crate::combat::move_combat_units;
        use crate::fog::FogOfWar;
        use crate::nav::{HoldFrontMaskCache, resolve_collisions};

        let cfg = GameConfig::load_from_disk();
        let mut app = App::new();
        app.insert_resource(cfg.clone());
        let mut time: Time = Time::default();
        time.advance_by(std::time::Duration::from_millis(50));
        app.insert_resource(time);

        let mut nav = NavGrid::new(&cfg);
        nav.rebuild_from_shapes_and_water(&[], &[], &[]);
        app.insert_resource(nav);
        app.insert_resource(FogOfWar::new(&cfg));
        app.insert_resource(HoldFrontMaskCache::default());

        let blue_hub = Vec2::new(-cfg.map.width * 0.40, 0.0);
        let red_hub = Vec2::new(cfg.map.width * 0.40, 0.0);
        let mut terr = TerritoryState::new(&cfg);
        terr.blue_front.hub_pos = Some(blue_hub);
        terr.red_front.hub_pos = Some(red_hub);
        app.insert_resource(terr);

        // Exact screenshot layout:
        // - BG 1 reassigned to `1s (E/W, S)` at (5, 3)
        // - BG 2 holding adjacent L-shape at (6, 3) (which places northeast drones strictly in
        //   hostile territory `pos.x > max_x + 36`!)
        let mut bgs = BattleGroupsState::new();
        bgs.blue_groups.push(BattleGroup::new(1, Faction::Blue));
        bgs.blue_groups.push(BattleGroup::new(2, Faction::Blue));
        assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![(5, 3)], Some(blue_hub), &cfg));
        bgs.set_group_hold_orientation(Faction::Blue, 1, SectorLineOrientation::EastWest);
        assert!(bgs.set_group_hold_line(Faction::Blue, 2, vec![(6, 3)], Some(blue_hub), &cfg));
        app.insert_resource(bgs);

        app.add_systems(
            Update,
            (
                assign_combat_positions,
                move_combat_units,
                resolve_collisions,
            )
                .chain(),
        );

        let bg1_center = sector_cell_center((5, 3), &cfg);
        let ne_base = sector_cell_center((7, 4), &cfg);

        // Spawn 6 BG 1 drones far to the northeast (in 3 close pairs, deep in `is_forbidden == true`!)
        // plus 6 BG 1 drones clustered near BG 1's E/W line.
        let mut bg1_drones = Vec::new();
        let mut spawn_positions = Vec::new();
        for pair in 0..3 {
            for side in [-1.0_f32, 1.0_f32] {
                spawn_positions.push(ne_base + Vec2::new(pair as f32 * 95.0 + side * 12.0, 0.0));
            }
        }
        for i in 0..6 {
            spawn_positions.push(bg1_center + Vec2::new((i as f32 - 2.5) * 24.0, 10.0));
        }
        {
            let mut cmds = app.world_mut().commands();
            for p in spawn_positions {
                let e = crate::map::spawn_drone(
                    &mut cmds,
                    &cfg,
                    Faction::Blue,
                    DroneKind::LightCombat,
                    p,
                );
                cmds.entity(e)
                    .insert((BattleGroupMember { group_id: 1 }, UnlimitedSupplies));
                bg1_drones.push(e);
            }
        }
        app.world_mut().flush();
        for &e in &bg1_drones {
            let mut entity_mut = app.world_mut().entity_mut(e);
            let mut cu = entity_mut.get_mut::<CombatUnit>().unwrap();
            cu.ammo = 20.0;
            cu.ready_to_deploy = true;
        }

        // Simulate enough time for the farthest NE drones (~1.5k+ on 20k map at light speed) to arrive
        let travel_secs =
            (ne_base.distance(bg1_center) + 280.0) / cfg.drones.light_combat.speed.max(1.0);
        let sim_ticks = ((travel_secs + 8.0) * 20.0).ceil() as usize;
        for _ in 0..sim_ticks.max(500) {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(50));
            app.update();
        }

        // 1. All 6 NE drones must have exited hostile territory and reached BG 1's sector (not stuck spinning!)
        // 2. All 12 BG 1 drones must spread horizontally across BG 1's E/W Hold line (> 300u span)
        let mut xs = Vec::new();
        for &e in &bg1_drones {
            let p = app
                .world()
                .entity(e)
                .get::<Transform>()
                .unwrap()
                .translation
                .truncate();
            assert!(
                p.distance(bg1_center) < 460.0,
                "BG 1 drone got stuck/spun far from assigned sector (5, 3)! pos={p:?}, center={bg1_center:?}"
            );
            xs.push(p.x);
        }
        let min_x = xs.iter().copied().fold(f32::INFINITY, f32::min);
        let max_x = xs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!(
            max_x - min_x > 300.0,
            "BG 1 drones should spread cleanly across the E/W Hold line instead of bunching! span={:.1}",
            max_x - min_x
        );
    }

    #[test]
    fn territory_changes_never_leak_through_shrouded_or_unexplored_fog_for_either_faction() {
        use crate::battle_groups::sector_cell_center;
        use crate::fog::{FogCellState, FogOfWar, update_fog_of_war};

        let cfg = GameConfig::load_from_disk();
        let mut app = App::new();
        app.insert_resource(cfg.clone());
        let mut time: Time = Time::default();
        time.advance_by(std::time::Duration::from_millis(300));
        app.insert_resource(time);
        app.insert_resource(FogOfWar::new(&cfg));
        app.insert_resource(TerritoryState::new(&cfg));
        app.add_systems(
            Update,
            (update_fog_of_war, update_territory_and_frontline).chain(),
        );

        let step = |app: &mut App| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(300));
            app.update();
        };

        let north_sector = (6, 5);
        let south_sector = (5, 1);
        let north_pos = sector_cell_center(north_sector, &cfg);
        let south_pos = sector_cell_center(south_sector, &cfg);

        // 1. Blue scout reveals `north_sector` while it is empty, then leaves -> `Shrouded`.
        let blue_scout = {
            let mut cmds = app.world_mut().commands();
            crate::map::spawn_drone(
                &mut cmds,
                &cfg,
                Faction::Blue,
                DroneKind::Surveillance,
                north_pos,
            )
        };
        app.world_mut().flush();
        step(&mut app);
        assert_eq!(
            app.world()
                .resource::<FogOfWar>()
                .state_at(Faction::Blue, north_pos),
            FogCellState::Visible
        );
        // Move Blue scout far away so `north_sector` becomes `Shrouded`
        app.world_mut()
            .entity_mut(blue_scout)
            .get_mut::<Transform>()
            .unwrap()
            .translation = Vec3::new(-4000.0, -1500.0, 3.2);
        step(&mut app);
        assert_eq!(
            app.world()
                .resource::<FogOfWar>()
                .state_at(Faction::Blue, north_pos),
            FogCellState::Shrouded
        );

        // 2. Red Light Combat drone moves into Blue's `Shrouded` north_sector and claims Red territory!
        {
            let mut cmds = app.world_mut().commands();
            let e = crate::map::spawn_drone(
                &mut cmds,
                &cfg,
                Faction::Red,
                DroneKind::LightCombat,
                north_pos,
            );
            let mut cu = CombatUnit::new(DroneKind::LightCombat, 20.0);
            cu.ammo = 20.0;
            cu.ready_to_deploy = true;
            cmds.entity(e).insert((cu, UnlimitedSupplies));
        }
        app.world_mut().flush();
        step(&mut app);

        {
            let terr = app.world().resource::<TerritoryState>();
            assert_eq!(
                terr.owner_at(north_pos),
                Some(Faction::Red),
                "Ground truth at north_pos should be Red"
            );
            assert_eq!(
                terr.known_owner_at(Faction::Blue, north_pos),
                None,
                "Blue must NOT see Red territorial changes inside Shrouded fog!"
            );
            assert!(
                terr.blue_known_red_border_segments.is_empty(),
                "Blue must see zero Red border segments when Red only expanded under Shrouded fog"
            );
            assert!(
                !terr.red_border_segments.is_empty(),
                "Ground-truth Red border segments should exist"
            );
        }

        // 3. Toggling `debug_reveal_all` ON must NOT pollute `blue_known_owners`!
        app.world_mut().resource_mut::<FogOfWar>().debug_reveal_all = true;
        step(&mut app);
        assert_eq!(
            app.world()
                .resource::<TerritoryState>()
                .known_owner_at(Faction::Blue, north_pos),
            None,
            "debug_reveal_all must not permanently pollute blue_known_owners"
        );
        app.world_mut().resource_mut::<FogOfWar>().debug_reveal_all = false;

        // 4. Blue scout flies back over `north_pos` (`Visible`) -> NOW Blue discovers Red territory!
        app.world_mut()
            .entity_mut(blue_scout)
            .get_mut::<Transform>()
            .unwrap()
            .translation = Vec3::new(north_pos.x, north_pos.y, 12.0);
        step(&mut app);
        {
            let terr = app.world().resource::<TerritoryState>();
            assert_eq!(
                terr.known_owner_at(Faction::Blue, north_pos),
                Some(Faction::Red),
                "Blue should reveal Red territory once actively visible"
            );
            assert!(
                !terr.blue_known_red_border_segments.is_empty(),
                "Blue should now have Red border segments where it actively spotted Red territory"
            );
        }

        // 5. Symmetrical test for Red: Red scout reveals `south_sector` while empty, then leaves
        //    (`Shrouded`). Blue claims `south_sector` -> Red MUST NOT know until Red sees it!
        let red_scout = {
            let mut cmds = app.world_mut().commands();
            crate::map::spawn_drone(
                &mut cmds,
                &cfg,
                Faction::Red,
                DroneKind::Surveillance,
                south_pos,
            )
        };
        app.world_mut().flush();
        step(&mut app);
        app.world_mut()
            .entity_mut(red_scout)
            .get_mut::<Transform>()
            .unwrap()
            .translation = Vec3::new(4000.0, 1500.0, 3.2);
        step(&mut app);
        assert_eq!(
            app.world()
                .resource::<FogOfWar>()
                .state_at(Faction::Red, south_pos),
            FogCellState::Shrouded
        );

        {
            let mut cmds = app.world_mut().commands();
            let e = crate::map::spawn_drone(
                &mut cmds,
                &cfg,
                Faction::Blue,
                DroneKind::LightCombat,
                south_pos,
            );
            let mut cu = CombatUnit::new(DroneKind::LightCombat, 20.0);
            cu.ammo = 20.0;
            cu.ready_to_deploy = true;
            cmds.entity(e).insert((cu, UnlimitedSupplies));
        }
        app.world_mut().flush();
        step(&mut app);
        {
            let terr = app.world().resource::<TerritoryState>();
            assert_eq!(terr.owner_at(south_pos), Some(Faction::Blue));
            let (bf_red_known, _) =
                terr.sector_territory_fractions_for(Faction::Red, south_sector, &cfg);
            assert_eq!(
                bf_red_known, 0.0,
                "Red AI must NOT see Blue territorial changes inside Shrouded fog!"
            );
        }

        // Red scout flies back over `south_pos` -> Red now perceives Blue's territory
        app.world_mut()
            .entity_mut(red_scout)
            .get_mut::<Transform>()
            .unwrap()
            .translation = Vec3::new(south_pos.x, south_pos.y, 12.0);
        step(&mut app);
        {
            let terr = app.world().resource::<TerritoryState>();
            let (bf_red_known, _) =
                terr.sector_territory_fractions_for(Faction::Red, south_sector, &cfg);
            assert!(
                bf_red_known > 0.0,
                "Red AI should perceive Blue territory once actively visible"
            );
        }
    }

    #[test]
    fn deep_rear_hold_line_does_not_shadow_forward_bg_and_advances_preserve_lane_continuity() {
        use crate::battle_groups::{BattleGroup, sector_cell_center};
        use crate::enemy_ai::combat::intel::SectorIntelGrid;
        use crate::enemy_ai::combat::tactics::{
            LaneDoctrine, build_lane_bands, pick_advance_lane_cells,
        };

        let cfg = GameConfig::load_from_disk();
        let (_, rows) = crate::battle_groups::sector_grid_dims(&cfg);
        let top_a = rows - 2;
        let top_b = rows - 1;
        let mid_a = rows / 2;
        let mid_b = (mid_a + 1).min(top_a);
        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);

        // 1. Rear BG 2 at col 7 top rows must NOT shadow forward BG 1's corridor at col 4 top rows
        //    when BG 1 holds col 2 mid rows, while still guarding immediately in front of BG 2!
        let mut bgs = BattleGroupsState::new();
        bgs.red_groups.push(BattleGroup::new(1, Faction::Red));
        bgs.red_groups.push(BattleGroup::new(2, Faction::Red));
        assert!(bgs.set_group_hold_line(
            Faction::Red,
            1,
            vec![(2, mid_a), (2, mid_b)],
            Some(red_hub),
            &cfg
        ));
        assert!(bgs.set_group_hold_line(
            Faction::Red,
            2,
            vec![(7, top_a), (7, top_b)],
            Some(red_hub),
            &cfg
        ));
        let hold_front = bgs
            .build_faction_hold_front(Faction::Red, Some(blue_hub), -Vec2::X, &cfg)
            .expect("Red hold front should build");

        let forward_corridor_pt = sector_cell_center((4, top_a), &cfg);
        assert!(
            !hold_front.is_beyond(forward_corridor_pt),
            "Rear staging BG 2 at col 7 must NOT cast a forbidden shadow onto forward corridor {forward_corridor_pt:?}"
        );
        let right_in_front_of_bg2 = sector_cell_center((7, top_a), &cfg) + Vec2::new(-50.0, 0.0);
        assert!(
            hold_front.is_beyond(right_in_front_of_bg2),
            "Local guard zone immediately in front of rear BG 2 must still block crossing"
        );
        let past_bg1 = sector_cell_center((2, mid_a), &cfg) + Vec2::new(-60.0, 0.0);
        assert!(
            hold_front.is_beyond(past_bg1),
            "Enemy territory past forwardmost BG 1 must remain strictly forbidden"
        );

        // 2. Lane continuity: a forward-deployed BG on its current band at col 10 advancing to
        //    col 9 must stay on that band even if an adjacent band has higher staleness!
        let bands = build_lane_bands(mid_a, rows, LaneDoctrine::OuterPincer);
        let top_band: Vec<usize> = bands
            .iter()
            .find(|b| b.len() >= 2 && b[0] >= mid_a)
            .cloned()
            .unwrap_or_else(|| vec![top_a, top_b]);
        let adj_band: Vec<usize> = bands
            .iter()
            .find(|b| b.len() >= 2 && **b != top_band && b[0] >= mid_a)
            .or_else(|| bands.iter().find(|b| **b != top_band))
            .cloned()
            .unwrap_or_else(|| vec![top_a.saturating_sub(2), top_a.saturating_sub(1)]);
        let mut bgs2 = BattleGroupsState::new();
        bgs2.red_groups.push(BattleGroup::new(1, Faction::Red));
        let start_cells: Vec<(usize, usize)> = top_band.iter().map(|&r| (10, r)).collect();
        let expected_cells: Vec<(usize, usize)> = top_band.iter().map(|&r| (9, r)).collect();
        assert!(bgs2.set_group_hold_line(Faction::Red, 1, start_cells, Some(red_hub), &cfg));
        let mut nav = NavGrid::new(&cfg);
        nav.rebuild_from_shapes_and_water(&[], &[], &[]);
        let terr = TerritoryState::new(&cfg);
        let mut intel = SectorIntelGrid::default();
        intel.ensure_dims(&cfg);
        // Make current band freshly scouted (staleness = 0) while adjacent band is very stale
        for &r in &top_band {
            let idx = r * intel.cols + 9;
            intel.cells[idx].staleness_secs = 0.0;
        }
        for &r in &adj_band {
            let idx = r * intel.cols + 9;
            intel.cells[idx].staleness_secs = 90.0;
        }
        let picked = pick_advance_lane_cells(
            &bgs2,
            1,
            9,
            intel.cols - 2,
            2,
            mid_a,
            intel.cols - 2,
            &bands,
            0,
            Vec2::new(cfg.map.start_x_offset, 0.0),
            &nav,
            &terr,
            &intel,
            0.72,
            &cfg,
        )
        .expect("should pick lane");
        assert_eq!(
            picked, expected_cells,
            "Forward BG on {top_band:?} should preserve lane continuity instead of zig-zagging onto {adj_band:?}"
        );
    }

    #[test]
    fn bg_units_east_of_deep_rear_l_corner_cross_back_and_form_up_without_stalling() {
        use crate::battle_groups::{
            BattleGroup, BattleGroupMember, SectorLineOrientation, sector_cell_center,
        };
        use crate::combat::move_combat_units;
        use crate::nav::{HoldFrontMaskCache, NavPath, resolve_collisions};

        let cfg = GameConfig::load_from_disk();
        let mut app = App::new();
        app.insert_resource(cfg.clone());
        let mut time: Time = Time::default();
        time.advance_by(std::time::Duration::from_millis(50));
        app.insert_resource(time);
        let mut nav = NavGrid::new(&cfg);
        nav.rebuild_from_shapes_and_water(&[], &[], &[]);
        app.insert_resource(nav);
        let mut fog = FogOfWar::new(&cfg);
        fog.debug_reveal_all = true;
        app.insert_resource(fog);
        app.insert_resource(HoldFrontMaskCache::default());

        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);
        let mut terr = TerritoryState::new(&cfg);
        terr.blue_front.init(blue_hub, Faction::Blue, &cfg);
        terr.red_front.init(red_hub, Faction::Red, &cfg);
        app.insert_resource(terr);

        // Reproduce the exact screenshot layout:
        // - BG 1 holds N/S directly north of BG 2 at `(8, 6)`
        // - BG 2 holds an L-corner `1s (L, S)` at `(8, 5)` (vertical arm facing East, horizontal facing South)
        // - BG 3 holds forward at `(11, 7)` (> 600u east), triggering `is_deep_rear_seg` (220u slab) on BG 1 + BG 2!
        let mut bgs = BattleGroupsState::new();
        for id in 1..=3 {
            bgs.blue_groups.push(BattleGroup::new(id, Faction::Blue));
        }
        assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![(8, 6)], Some(blue_hub), &cfg));
        assert!(bgs.set_group_hold_line(Faction::Blue, 2, vec![(8, 5)], Some(blue_hub), &cfg));
        bgs.set_group_hold_orientation(Faction::Blue, 2, SectorLineOrientation::EastWest);
        if let Some(res) =
            bgs.resolve_group_line(Faction::Blue, 2, false, Some(red_hub), Vec2::X, &cfg)
            && res.ew_normal.y > 0.0
        {
            bgs.flip_group_hold_facing(Faction::Blue, 2);
        }
        assert!(bgs.set_group_hold_line(Faction::Blue, 3, vec![(11, 7)], Some(blue_hub), &cfg));

        // Verify BG 2 resolved to an L-corner facing East & South, and its `HoldFront` blocks
        // outward crossing from the NW friendly side while permitting inward retreat from East/SE.
        let bg2_res = bgs
            .resolve_group_line(Faction::Blue, 2, false, Some(red_hub), Vec2::X, &cfg)
            .expect("BG 2 L-corner should resolve");
        assert!(bg2_res.has_vertical && bg2_res.has_horizontal && bg2_res.ew_normal.y < -0.5);
        let hf = bgs
            .build_faction_hold_front(Faction::Blue, Some(red_hub), Vec2::X, &cfg)
            .expect("HoldFront should build");
        let bg2_center = sector_cell_center((8, 5), &cfg);
        assert!(
            !hf.allows_retreat_step(
                bg2_center + Vec2::new(-10.0, 60.0),
                bg2_center + Vec2::new(25.0, 60.0),
                false,
            ),
            "Friendly-side unit must still be blocked from stepping East past BG 2's Hold line"
        );
        assert!(
            hf.allows_retreat_step(
                bg2_center + Vec2::new(226.0, -40.0),
                bg2_center + Vec2::new(210.0, -40.0),
                false,
            ),
            "Unit east of BG 2's 220u deep-rear guard slab must be allowed to retreat West toward its line"
        );
        app.insert_resource(bgs);

        // Spawn 3 Lights + 2 Heavies already on the NW friendly side, AND 3 Lights + 2 Heavies
        // starting right on the east edge of BG 2's sector (`center.x + 224` in both NE & SE quadrants).
        let mut stuck_candidates = Vec::new();
        for (i, pos) in [
            bg2_center + Vec2::new(-40.0, 40.0),
            bg2_center + Vec2::new(-90.0, 40.0),
            bg2_center + Vec2::new(-40.0, 110.0),
            bg2_center + Vec2::new(224.0, 120.0),
            bg2_center + Vec2::new(224.0, -40.0),
            bg2_center + Vec2::new(224.0, -140.0),
        ]
        .into_iter()
        .enumerate()
        {
            let mut cu = CombatUnit::new(
                DroneKind::LightCombat,
                cfg.drones.light_combat.storage_capacity,
            );
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            let e = app
                .world_mut()
                .spawn((
                    Faction::Blue,
                    Drone {
                        kind: DroneKind::LightCombat,
                    },
                    Transform::from_translation(pos.extend(1.0)),
                    Health::new(cfg.drones.light_combat.max_health),
                    Power::new(cfg.drones.light_combat.max_power),
                    cu,
                    MovementFlag::default(),
                    NavPath::default(),
                    BattleGroupMember { group_id: 2 },
                ))
                .id();
            if i >= 3 {
                stuck_candidates.push(e);
            }
        }
        for (i, pos) in [
            bg2_center + Vec2::new(-110.0, 110.0),
            bg2_center + Vec2::new(-130.0, 70.0),
            bg2_center + Vec2::new(224.0, 20.0),
            bg2_center + Vec2::new(224.0, -70.0),
        ]
        .into_iter()
        .enumerate()
        {
            let mut cu = CombatUnit::new(
                DroneKind::HeavyCombat,
                cfg.drones.heavy_combat.storage_capacity,
            );
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            let e = app
                .world_mut()
                .spawn((
                    Faction::Blue,
                    Drone {
                        kind: DroneKind::HeavyCombat,
                    },
                    Transform::from_translation(pos.extend(1.0)),
                    Health::new(cfg.drones.heavy_combat.max_health),
                    Fuel::new(cfg.drones.heavy_combat.max_power),
                    cu,
                    MovementFlag::default(),
                    NavPath::default(),
                    BattleGroupMember { group_id: 2 },
                ))
                .id();
            if i >= 2 {
                stuck_candidates.push(e);
            }
        }

        app.add_systems(
            Update,
            (
                assign_combat_positions,
                move_combat_units,
                resolve_collisions,
            )
                .chain(),
        );

        // Simulate 10 seconds (200 ticks @ 50ms): every unit that started on the east border must
        // cross back cleanly onto/behind BG 2's L-line (x <= bg2_center.x + 25) instead of
        // stalling against the east sector edge!
        for _ in 0..200 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(50));
            app.update();
        }

        for e in stuck_candidates {
            let p = app
                .world()
                .entity(e)
                .get::<Transform>()
                .unwrap()
                .translation
                .truncate();
            let kind = app.world().entity(e).get::<Drone>().unwrap().kind;
            assert!(
                p.x <= bg2_center.x + 25.0 && p.y >= bg2_center.y - 25.0,
                "BG 2 {kind:?} starting on east edge must cross back and form up on/behind the L-line (bg2_center={bg2_center:?}, got {p:?})"
            );
        }
    }

    #[test]
    fn wide_open_single_sector_hold_splits_light_combat_into_balanced_rows_and_shifts_backline() {
        use crate::battle_groups::{
            BattleGroup, BattleGroupMember, BattleGroupsState, SectorLineOrientation,
            sector_cell_center,
        };

        let cfg = GameConfig::load_from_disk();
        let blue_hub = Vec2::new(-3600.0, 0.0);
        let red_hub = Vec2::new(3600.0, 0.0);
        let hold_cell = (7usize, 5usize);
        let center = sector_cell_center(hold_cell, &cfg);

        let mut app = App::new();
        app.insert_resource(cfg.clone());
        app.insert_resource(NavGrid::new(&cfg));
        let mut terr = TerritoryState::new(&cfg);
        terr.blue_front.init(blue_hub, Faction::Blue, &cfg);
        terr.red_front.init(red_hub, Faction::Red, &cfg);
        app.insert_resource(terr);

        let mut bgs = BattleGroupsState::new();
        bgs.blue_groups.push(BattleGroup::new(1, Faction::Blue));
        bgs.next_blue_id = 2;
        assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![hold_cell], Some(blue_hub), &cfg));
        bgs.set_group_hold_orientation(Faction::Blue, 1, SectorLineOrientation::NorthSouth);
        app.insert_resource(bgs);
        app.add_systems(Update, assign_combat_positions);

        let spawn_unit = |app: &mut App, kind: DroneKind, pos: Vec2| -> Entity {
            let stats = kind.stats(&cfg);
            let mut cu = CombatUnit::new(kind, stats.storage_capacity);
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            let e = app
                .world_mut()
                .spawn((
                    Faction::Blue,
                    Drone { kind },
                    Transform::from_xyz(pos.x, pos.y, 1.0),
                    Health::new(stats.max_health),
                    cu,
                    BattleGroupMember { group_id: 1 },
                ))
                .id();
            if kind.uses_diesel() {
                app.world_mut()
                    .entity_mut(e)
                    .insert(Fuel::new(stats.max_power));
            } else {
                app.world_mut()
                    .entity_mut(e)
                    .insert(Power::new(stats.max_power));
            }
            e
        };

        // Full BG Light Combat (`max_light_combat`) + 3 Heavy Combat + 2 Artillery on a single wide-open N/S sector
        let n_lights = cfg.battle_groups.max_light_combat;
        let half_lights = n_lights / 2;
        let lights: Vec<Entity> = (0..n_lights)
            .map(|i| {
                let col = i / half_lights.max(1);
                let row = i % half_lights.max(1);
                let y_off = if half_lights > 1 {
                    -240.0 + (row as f32 / (half_lights - 1) as f32) * 480.0
                } else {
                    0.0
                };
                spawn_unit(
                    &mut app,
                    DroneKind::LightCombat,
                    center + Vec2::new(-10.0 - col as f32 * 38.0, y_off),
                )
            })
            .collect();
        let heavies: Vec<Entity> = (0..3)
            .map(|i| {
                spawn_unit(
                    &mut app,
                    DroneKind::HeavyCombat,
                    center + Vec2::new(-110.0, -80.0 + i as f32 * 80.0),
                )
            })
            .collect();
        let artys: Vec<Entity> = (0..2)
            .map(|i| {
                spawn_unit(
                    &mut app,
                    DroneKind::Artillery,
                    center + Vec2::new(-190.0, -60.0 + i as f32 * 120.0),
                )
            })
            .collect();

        app.update();

        let slot_of = |e: Entity| -> Vec2 {
            app.world()
                .entity(e)
                .get::<CombatUnit>()
                .unwrap()
                .move_target
                .unwrap()
        };
        let light_slots: Vec<Vec2> = lights.iter().map(|&e| slot_of(e)).collect();
        let heavy_slots: Vec<Vec2> = heavies.iter().map(|&e| slot_of(e)).collect();
        let arty_slots: Vec<Vec2> = artys.iter().map(|&e| slot_of(e)).collect();

        // 1. Full BG Lights (`max_light_combat` = 24) on a 1-sector line must split into 2 balanced rows
        let expected_per_row = lights.len() / 2;
        let front_row: Vec<Vec2> = light_slots
            .iter()
            .copied()
            .filter(|p| (p.x - center.x).abs() < 12.0)
            .collect();
        let back_row: Vec<Vec2> = light_slots
            .iter()
            .copied()
            .filter(|p| p.x < center.x - 24.0)
            .collect();
        assert_eq!(
            front_row.len(),
            expected_per_row,
            "Expected {expected_per_row} Lights in front row on 1-sector hold, got {} (slots={light_slots:?})",
            front_row.len()
        );
        assert_eq!(
            back_row.len(),
            lights.len() - expected_per_row,
            "Expected {} Lights in 2nd row on 1-sector hold, got {} (slots={light_slots:?})",
            lights.len() - expected_per_row,
            back_row.len()
        );

        // 2. Every pair of Light slots must have comfortable separation (>= 32u, well above 22u body diameter)
        for i in 0..light_slots.len() {
            for j in (i + 1)..light_slots.len() {
                let d = light_slots[i].distance(light_slots[j]);
                assert!(
                    d >= 32.0,
                    "Light slots {i} and {j} are too crowded (dist={d:.1}, a={:?}, b={:?})",
                    light_slots[i],
                    light_slots[j]
                );
            }
        }

        // 3. Backline (Heavies and Artillery) must shift back behind Rank 1 of Lights
        let back_light_x = back_row.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
        let expected_heavy_x = center.x - cfg.territory.heavy_offset_behind - 48.0;
        for &hp in &heavy_slots {
            assert!(
                hp.x <= expected_heavy_x + 4.0 && hp.x < back_light_x - 60.0,
                "Heavy slot {hp:?} must shift behind 2nd Light rank (back_light_x={back_light_x:.1}, expected_x<={expected_heavy_x:.1})"
            );
        }
        let min_heavy_x = heavy_slots
            .iter()
            .map(|p| p.x)
            .fold(f32::INFINITY, f32::min);
        for &ap in &arty_slots {
            assert!(
                ap.x < min_heavy_x - 50.0,
                "Artillery slot {ap:?} must shift back behind shifted Heavy line (min_heavy_x={min_heavy_x:.1})"
            );
        }
    }
}
