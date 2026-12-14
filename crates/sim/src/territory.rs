use bevy::prelude::*;
use std::collections::{HashSet, VecDeque};

use crate::config::GameConfig;
use crate::core::{MatchResetWorld, SimSet};
use crate::map::clamp_to_map;
use crate::nav::NavGrid;
use crate::types::*;

pub const NUM_SECTORS: usize = 36;
/// Distance from the active frontline (or support band) within which an en-route combat unit
/// is considered to have arrived and is folded into the formation's slot layout.
pub const FRONTLINE_JOIN_DIST: f32 = 165.0;

/// Returns `(cols, rows)` for the strategic map sector grid.
#[inline]
pub fn sector_grid_dims(cfg: &GameConfig) -> (usize, usize) {
    (
        cfg.territory.sector_grid_cols.max(2),
        cfg.territory.sector_grid_rows.max(1),
    )
}

/// Returns the world `(width, height)` of a single strategic map sector.
#[inline]
pub fn sector_cell_size(cfg: &GameConfig) -> Vec2 {
    let (cols, rows) = sector_grid_dims(cfg);
    Vec2::new(
        (cfg.map.width / cols as f32).max(1.0),
        (cfg.map.height / rows as f32).max(1.0),
    )
}

/// Maps a world `(x, y)` position into a strategic sector cell `(col, row)` in `0..cols, 0..rows`.
#[inline]
pub fn sector_cell_for_pos(pos: Vec2, cfg: &GameConfig) -> (usize, usize) {
    let (cols, rows) = sector_grid_dims(cfg);
    let sz = sector_cell_size(cfg);
    let hw = cfg.map.width * 0.5;
    let hh = cfg.map.height * 0.5;
    let col = (((pos.x + hw) / sz.x).floor() as isize).clamp(0, cols as isize - 1) as usize;
    let row = (((pos.y + hh) / sz.y).floor() as isize).clamp(0, rows as isize - 1) as usize;
    (col, row)
}

/// Returns the world-space center of strategic sector `(col, row)`.
#[inline]
pub fn sector_cell_center(cell: (usize, usize), cfg: &GameConfig) -> Vec2 {
    let (cols, rows) = sector_grid_dims(cfg);
    let sz = sector_cell_size(cfg);
    let hw = cfg.map.width * 0.5;
    let hh = cfg.map.height * 0.5;
    let c = cell.0.min(cols - 1);
    let r = cell.1.min(rows - 1);
    Vec2::new(-hw + (c as f32 + 0.5) * sz.x, -hh + (r as f32 + 0.5) * sz.y)
}

/// Returns `true` iff two strategic sectors share an orthogonal edge (strictly 4-neighbor, no diagonals).
#[inline]
pub fn are_sectors_orthogonal_adjacent(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0.abs_diff(b.0) + a.1.abs_diff(b.1) == 1
}

/// Validates that `cells` is a non-empty, in-bounds, duplicate-free, 4-connected (no-diagonal)
/// contiguous sequence of strategic sectors.
pub fn is_contiguous_sector_line(cells: &[(usize, usize)], cfg: &GameConfig) -> bool {
    if cells.is_empty() {
        return false;
    }
    let (cols, rows) = sector_grid_dims(cfg);
    let mut seen = HashSet::with_capacity(cells.len());
    for (idx, &cell) in cells.iter().enumerate() {
        if cell.0 >= cols || cell.1 >= rows || !seen.insert(cell) {
            return false;
        }
        if idx > 0 && !are_sectors_orthogonal_adjacent(cells[idx - 1], cell) {
            return false;
        }
    }
    true
}

/// Extends an in-progress sector line draft orthogonally (4-neighbor only, never diagonal) toward
/// `target`. Dragging back onto an already-drafted sector truncates the tail back to that sector.
/// If the cursor jumped across multiple sectors or diagonally in one frame, routes the shortest
/// valid 4-connected path that avoids duplicates and invalid cells.
pub fn extend_sector_draft_orthogonally(
    draft: &mut Vec<(usize, usize)>,
    target: (usize, usize),
    cfg: &GameConfig,
    can_visit: impl Fn((usize, usize)) -> bool,
) {
    let (cols, rows) = sector_grid_dims(cfg);
    if target.0 >= cols || target.1 >= rows {
        return;
    }
    if draft.is_empty() {
        if can_visit(target) {
            draft.push(target);
        }
        return;
    }
    if *draft.last().unwrap() == target {
        return;
    }
    if let Some(pos) = draft.iter().position(|&c| c == target) {
        draft.truncate(pos + 1);
        return;
    }
    if !can_visit(target) {
        return;
    }

    let start = *draft.last().unwrap();
    if are_sectors_orthogonal_adjacent(start, target) {
        draft.push(target);
        return;
    }

    // Order cardinal steps toward `target` (dominant axis first) so orthogonal bridges feel crisp.
    let dx = target.0 as isize - start.0 as isize;
    let dy = target.1 as isize - start.1 as isize;
    let sx = if dx >= 0 { 1isize } else { -1 };
    let sy = if dy >= 0 { 1isize } else { -1 };
    let dirs: [(isize, isize); 4] = if dx.abs() >= dy.abs() {
        [(sx, 0), (0, sy), (-sx, 0), (0, -sy)]
    } else {
        [(0, sy), (sx, 0), (0, -sy), (-sx, 0)]
    };

    let blocked: HashSet<(usize, usize)> = draft.iter().copied().collect();
    let total = cols * rows;
    let idx_of = |c: (usize, usize)| c.1 * cols + c.0;
    let mut visited = vec![false; total];
    let mut parent: Vec<Option<(usize, usize)>> = vec![None; total];
    let mut queue = VecDeque::new();
    visited[idx_of(start)] = true;
    queue.push_back(start);

    let mut found = false;
    while let Some(cur) = queue.pop_front() {
        if cur == target {
            found = true;
            break;
        }
        for (ox, oy) in dirs {
            let nx = cur.0 as isize + ox;
            let ny = cur.1 as isize + oy;
            if nx < 0 || ny < 0 || nx >= cols as isize || ny >= rows as isize {
                continue;
            }
            let next = (nx as usize, ny as usize);
            let nidx = idx_of(next);
            if visited[nidx] || blocked.contains(&next) || !can_visit(next) {
                continue;
            }
            visited[nidx] = true;
            parent[nidx] = Some(cur);
            queue.push_back(next);
        }
    }

    if !found {
        return;
    }
    let mut path = Vec::new();
    let mut cur = target;
    while cur != start {
        path.push(cur);
        cur = parent[idx_of(cur)].unwrap();
    }
    path.reverse();
    draft.extend(path);
}

/// Returns `true` if `candidate` is a valid retreat sector given a Hub at `hub_pos` and a drawn
/// `hold_line`: it must NOT overlap any Hold sector and must lie between the Hub and the Hold line.
pub fn is_valid_retreat_sector(
    hub_pos: Vec2,
    hold_line: &[(usize, usize)],
    candidate: (usize, usize),
    cfg: &GameConfig,
) -> bool {
    let (cols, rows) = sector_grid_dims(cfg);
    if hold_line.is_empty()
        || candidate.0 >= cols
        || candidate.1 >= rows
        || hold_line.contains(&candidate)
    {
        return false;
    }
    let hub_col = sector_cell_for_pos(hub_pos, cfg).0;

    // Use Hold sectors in the same row; if none, fall back to Hold sectors on the nearest row(s).
    let min_row_dist = hold_line
        .iter()
        .map(|&(_, r)| r.abs_diff(candidate.1))
        .min()
        .unwrap_or(usize::MAX);
    let mut min_hc = usize::MAX;
    let mut max_hc = 0usize;
    for &(hc, hr) in hold_line {
        if hr.abs_diff(candidate.1) == min_row_dist {
            min_hc = min_hc.min(hc);
            max_hc = max_hc.max(hc);
        }
    }
    if min_hc == usize::MAX {
        return false;
    }
    if min_hc > hub_col {
        candidate.0 >= hub_col && candidate.0 < min_hc
    } else if max_hc < hub_col {
        candidate.0 > max_hc && candidate.0 <= hub_col
    } else {
        false
    }
}

/// Validates that an entire drawn retreat sector line is contiguous (no diagonals) and every
/// sector in it satisfies `is_valid_retreat_sector`.
pub fn is_valid_retreat_sector_line(
    hub_pos: Vec2,
    hold_line: &[(usize, usize)],
    retreat_line: &[(usize, usize)],
    cfg: &GameConfig,
) -> bool {
    is_contiguous_sector_line(retreat_line, cfg)
        && retreat_line
            .iter()
            .all(|&cell| is_valid_retreat_sector(hub_pos, hold_line, cell, cfg))
}

/// Converts a contiguous drawn sector line into a world-space polyline used to position combat
/// units. Single-sector lines expand into a segment perpendicular to `front_dir` across the sector
/// so units spread cleanly; multi-sector lines pass through sector centers with slight end
/// extensions that remain inside the outer drawn sectors.
pub fn sector_line_polyline(
    cells: &[(usize, usize)],
    front_dir: Vec2,
    cfg: &GameConfig,
) -> Vec<Vec2> {
    if cells.is_empty() {
        return Vec::new();
    }
    let sz = sector_cell_size(cfg);
    if cells.len() == 1 {
        let center = sector_cell_center(cells[0], cfg);
        let fwd = if front_dir.length_squared() > 0.001 {
            front_dir.normalize()
        } else {
            Vec2::X
        };
        let lat = Vec2::new(-fwd.y, fwd.x);
        let span = if lat.y.abs() >= lat.x.abs() {
            sz.y * 0.40
        } else {
            sz.x * 0.40
        };
        return vec![
            clamp_to_map(center - lat * span, cfg, 30.0),
            clamp_to_map(center + lat * span, cfg, 30.0),
        ];
    }
    let mut pts: Vec<Vec2> = cells.iter().map(|&c| sector_cell_center(c, cfg)).collect();
    let first_dir = (pts[1] - pts[0]).normalize_or_zero();
    let last_idx = pts.len() - 1;
    let last_dir = (pts[last_idx] - pts[last_idx - 1]).normalize_or_zero();
    let start_ext = if first_dir.x.abs() >= first_dir.y.abs() {
        sz.x * 0.35
    } else {
        sz.y * 0.35
    };
    let end_ext = if last_dir.x.abs() >= last_dir.y.abs() {
        sz.x * 0.35
    } else {
        sz.y * 0.35
    };
    let start_pt = clamp_to_map(pts[0] - first_dir * start_ext, cfg, 30.0);
    let end_pt = clamp_to_map(pts[last_idx] + last_dir * end_ext, cfg, 30.0);
    pts.insert(0, start_pt);
    pts.push(end_pt);
    pts
}

/// Samples `count` evenly spaced points along an open world-space polyline.
fn sample_polyline_even_slots(pts: &[Vec2], count: usize) -> Vec<Vec2> {
    if count == 0 || pts.is_empty() {
        return Vec::new();
    }
    if pts.len() == 1 {
        return vec![pts[0]; count];
    }
    let mut seg_lens = Vec::with_capacity(pts.len() - 1);
    let mut total_len = 0.0_f32;
    for i in 0..(pts.len() - 1) {
        let len = pts[i].distance(pts[i + 1]);
        seg_lens.push(len);
        total_len += len;
    }
    if total_len <= 0.001 {
        return vec![pts[0]; count];
    }
    if count == 1 {
        return vec![sample_polyline_at(pts, &seg_lens, false, total_len * 0.5)];
    }
    (0..count)
        .map(|i| {
            let t = i as f32 / (count - 1) as f32;
            sample_polyline_at(pts, &seg_lens, false, t * total_len)
        })
        .collect()
}

/// Translates every vertex of `pts` by `shift` and clamps inside map bounds.
fn offset_polyline_points(pts: &[Vec2], shift: Vec2, cfg: &GameConfig, margin: f32) -> Vec<Vec2> {
    pts.iter()
        .map(|&p| clamp_to_map(p + shift, cfg, margin))
        .collect()
}

#[derive(Clone, Debug)]
pub struct SectorState {
    pub angle: f32,
    pub radius: f32,
    pub max_map_radius: f32,
    pub retreat_timer: f32,
    pub contested: bool,
}

#[derive(Clone, Debug)]
pub struct FactionFrontline {
    pub hub_pos: Option<Vec2>,
    pub front_dir: Vec2,
    pub formation: PerimeterFormation,
    pub stance: MovementStance,
    pub map_half_w: f32,
    pub map_half_h: f32,
    pub sectors: Vec<SectorState>,
    /// Forward distance along `front_dir` from `hub_pos` used when `formation == PerimeterFormation::Line`.
    pub line_depth: f32,
    /// Current half-span perpendicular to `front_dir` used when `formation == PerimeterFormation::Line`.
    pub line_half_span: f32,
    /// Whether `line_depth` has been initialized for the active `Line` formation.
    pub line_initialized: bool,
    /// Remaining pause duration (seconds) before the next discrete `SlowAdvance` step.
    pub slow_advance_timer: f32,
    /// Contiguous (non-diagonal) strategic sector line where the army holds in `MovementStance::Hold`.
    pub hold_sector_line: Vec<(usize, usize)>,
    /// Contiguous (non-diagonal) strategic sector line where the army retreats in `MovementStance::Retreat`.
    pub retreat_sector_line: Vec<(usize, usize)>,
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
            formation: PerimeterFormation::Arc,
            stance: MovementStance::Hold,
            map_half_w: 1755.0,
            map_half_h: 1155.0,
            sectors: Vec::new(),
            line_depth: 0.0,
            line_half_span: 0.0,
            line_initialized: false,
            slow_advance_timer: 0.0,
            hold_sector_line: Vec::new(),
            retreat_sector_line: Vec::new(),
        }
    }

    #[inline]
    pub fn has_hold_sector_line(&self) -> bool {
        !self.hold_sector_line.is_empty()
    }

    #[inline]
    pub fn has_retreat_sector_line(&self) -> bool {
        !self.retreat_sector_line.is_empty()
    }

    /// Returns the drawn sector line active for the current stance, if one is assigned.
    #[inline]
    pub fn active_stance_sector_line(&self) -> Option<&[(usize, usize)]> {
        match self.stance {
            MovementStance::Hold if !self.hold_sector_line.is_empty() => {
                Some(&self.hold_sector_line)
            }
            MovementStance::Retreat if !self.retreat_sector_line.is_empty() => {
                Some(&self.retreat_sector_line)
            }
            _ => None,
        }
    }

    /// Sets or clears the drawn Hold sector line. Must be orthogonally contiguous (no diagonals).
    /// Clearing Hold also clears Retreat; moving Hold invalidates an existing Retreat line if any
    /// Retreat sector is no longer between the Hub and Hold.
    pub fn set_hold_sector_line(
        &mut self,
        cells: Vec<(usize, usize)>,
        hub_fallback: Option<Vec2>,
        cfg: &GameConfig,
    ) -> bool {
        if cells.is_empty() {
            self.hold_sector_line.clear();
            self.retreat_sector_line.clear();
            return true;
        }
        if !is_contiguous_sector_line(&cells, cfg) {
            return false;
        }
        self.hold_sector_line = cells;
        if !self.retreat_sector_line.is_empty() {
            let hub = self.hub_pos.or(hub_fallback);
            if hub.is_none_or(|h| {
                !is_valid_retreat_sector_line(
                    h,
                    &self.hold_sector_line,
                    &self.retreat_sector_line,
                    cfg,
                )
            }) {
                self.retreat_sector_line.clear();
            }
        }
        true
    }

    /// Sets or clears the drawn Retreat sector line. Requires Hold to be set first, and every
    /// sector in the contiguous (no-diagonal) line to lie strictly between the Hub and Hold.
    pub fn set_retreat_sector_line(
        &mut self,
        cells: Vec<(usize, usize)>,
        hub_fallback: Option<Vec2>,
        cfg: &GameConfig,
    ) -> bool {
        if cells.is_empty() {
            self.retreat_sector_line.clear();
            return true;
        }
        if self.hold_sector_line.is_empty() {
            return false;
        }
        let Some(hub) = self.hub_pos.or(hub_fallback) else {
            return false;
        };
        if is_valid_retreat_sector_line(hub, &self.hold_sector_line, &cells, cfg) {
            self.retreat_sector_line = cells;
            true
        } else {
            false
        }
    }

    /// Computes mean forward depth from `hub_pos` along `front_dir` for a drawn sector line.
    pub fn target_depth_for_sector_line(&self, cells: &[(usize, usize)], cfg: &GameConfig) -> f32 {
        let min_depth = cfg.territory.hub_initial_radius * 0.65;
        if cells.is_empty() {
            return min_depth;
        }
        let hub = self.hub_pos.unwrap_or(Vec2::ZERO);
        let fwd = self.normalized_front_dir();
        let sum: f32 = cells
            .iter()
            .map(|&c| (sector_cell_center(c, cfg) - hub).dot(fwd))
            .sum();
        let mean = sum / cells.len() as f32;
        mean.clamp(min_depth, self.max_forward_depth())
    }

    pub fn init(&mut self, hub_pos: Vec2, faction: Faction, cfg: &GameConfig) {
        self.hub_pos = Some(hub_pos);
        self.front_dir = match faction {
            Faction::Blue => Vec2::X,
            Faction::Red => -Vec2::X,
        };
        self.sectors.clear();
        self.line_depth = cfg.territory.hub_initial_radius;
        self.line_half_span = cfg.territory.hub_initial_radius * 0.85;
        self.line_initialized = false;
        self.slow_advance_timer = 0.0;
        let hw = cfg.map.width * 0.5 - 45.0;
        let hh = cfg.map.height * 0.5 - 45.0;
        self.map_half_w = hw;
        self.map_half_h = hh;
        for i in 0..NUM_SECTORS {
            let angle = (i as f32 / NUM_SECTORS as f32) * std::f32::consts::TAU;
            let dir = Vec2::from_angle(angle);
            let max_r = ray_box_distance(hub_pos, dir, hw, hh).max(60.0);
            self.sectors.push(SectorState {
                angle,
                radius: cfg.territory.hub_initial_radius.min(max_r),
                max_map_radius: max_r,
                retreat_timer: 0.0,
                contested: false,
            });
        }
    }

    /// Switches formation while preserving the frontline's current forward depth smoothly.
    pub fn set_formation(&mut self, formation: PerimeterFormation, cfg: &GameConfig) {
        if self.formation == formation {
            return;
        }
        let fwd = self.normalized_front_dir();
        if formation == PerimeterFormation::Line {
            self.line_depth = self.current_forward_depth(cfg);
            self.line_initialized = true;
        } else if self.formation == PerimeterFormation::Line && self.line_initialized {
            for s in &mut self.sectors {
                if Vec2::from_angle(s.angle).dot(fwd) > 0.15 {
                    s.radius = s.radius.max(self.line_depth).min(s.max_map_radius);
                }
            }
        }
        self.formation = formation;
    }

    #[inline]
    pub fn normalized_front_dir(&self) -> Vec2 {
        if self.front_dir.length_squared() > 0.001 {
            self.front_dir.normalize()
        } else {
            Vec2::X
        }
    }

    pub fn current_forward_depth(&self, cfg: &GameConfig) -> f32 {
        let fwd = self.normalized_front_dir();
        self.sectors
            .iter()
            .max_by(|a, b| {
                Vec2::from_angle(a.angle)
                    .dot(fwd)
                    .total_cmp(&Vec2::from_angle(b.angle).dot(fwd))
            })
            .map(|s| s.radius)
            .unwrap_or(cfg.territory.hub_initial_radius)
            .max(cfg.territory.hub_initial_radius * 0.65)
    }

    pub fn max_forward_depth(&self) -> f32 {
        let Some(hub) = self.hub_pos else {
            return 1000.0;
        };
        let fwd = self.normalized_front_dir();
        ray_box_distance(hub, fwd, self.map_half_w, self.map_half_h).max(60.0)
    }

    /// Computes `(start_pt, end_pt, fwd_normal)` for `PerimeterFormation::Line`,
    /// guaranteed perpendicular to `front_dir` and clamped inside the map bounds.
    pub fn line_endpoints(&self, cfg: &GameConfig, armed_light_count: usize) -> (Vec2, Vec2, Vec2) {
        let hub = self.hub_pos.unwrap_or(Vec2::ZERO);
        let fwd = self.normalized_front_dir();
        let lat = Vec2::new(-fwd.y, fwd.x);
        let min_depth = cfg.territory.hub_initial_radius * 0.65;
        let max_depth = self.max_forward_depth();
        let depth = if self.line_initialized {
            self.line_depth
        } else {
            self.current_forward_depth(cfg)
        }
        .clamp(min_depth, max_depth);

        let center = clamp_to_map(hub + fwd * depth, cfg, 45.0);
        let desired_half_span =
            ((armed_light_count.max(6) as f32 - 1.0) * 0.5 * cfg.territory.light_perimeter_spacing)
                .max(cfg.territory.hub_initial_radius * 0.75);
        let max_pos = ray_box_distance(center, lat, self.map_half_w, self.map_half_h);
        let max_neg = ray_box_distance(center, -lat, self.map_half_w, self.map_half_h);
        let half_pos = desired_half_span.min(max_pos);
        let half_neg = desired_half_span.min(max_neg);
        (center - lat * half_neg, center + lat * half_pos, fwd)
    }

    /// Samples `count` evenly spaced slots along the perpendicular line, shifted by
    /// `forward_offset` along `front_dir` (negative = behind the line, positive = ahead).
    pub fn sample_line_slots(
        &self,
        cfg: &GameConfig,
        count: usize,
        armed_light_count: usize,
        forward_offset: f32,
    ) -> Vec<Vec2> {
        if count == 0 {
            return Vec::new();
        }
        let (start_pt, end_pt, fwd) = self.line_endpoints(cfg, armed_light_count);
        let shift = fwd * forward_offset;
        if count == 1 {
            return vec![clamp_to_map((start_pt + end_pt) * 0.5 + shift, cfg, 30.0)];
        }
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let t = i as f32 / (count - 1) as f32;
            let raw = start_pt.lerp(end_pt, t) + shift;
            out.push(clamp_to_map(raw, cfg, 30.0));
        }
        out
    }

    /// Returns true if this sector terminates on (or at a corner of) the opposite map edge
    /// in `front_dir`. Frontline drones should hold those sectors when they reach the edge
    /// instead of dropping them as inactive rear/side walls.
    pub fn is_opposite_edge_sector(&self, idx: usize) -> bool {
        let Some(hub) = self.hub_pos else {
            return false;
        };
        let s = &self.sectors[idx];
        let dir = Vec2::from_angle(s.angle);
        if dir.dot(self.front_dir) <= 0.1 {
            return false;
        }
        let hit = hub + dir * s.max_map_radius;
        let corner_margin = 180.0;
        if self.front_dir.x.abs() >= self.front_dir.y.abs() {
            if self.front_dir.x >= 0.0 {
                hit.x >= self.map_half_w - corner_margin
            } else {
                hit.x <= -self.map_half_w + corner_margin
            }
        } else if self.front_dir.y >= 0.0 {
            hit.y >= self.map_half_h - corner_margin
        } else {
            hit.y <= -self.map_half_h + corner_margin
        }
    }

    /// Returns true if this sector belongs to the active `PerimeterFormation`
    /// (all sectors for `Circle`; the 180-degree enemy-facing half-circle for `Arc`).
    pub fn is_in_formation(&self, idx: usize) -> bool {
        match self.formation {
            PerimeterFormation::Circle => true,
            PerimeterFormation::Arc | PerimeterFormation::Line => {
                Vec2::from_angle(self.sectors[idx].angle).dot(self.front_dir) >= -0.01
            }
        }
    }

    pub fn is_valid_sector(&self, idx: usize) -> bool {
        if !self.is_in_formation(idx) {
            return false;
        }
        let s = &self.sectors[idx];
        s.radius < s.max_map_radius - 12.0 || self.is_opposite_edge_sector(idx)
    }

    pub fn sector_point(&self, idx: usize, offset: f32) -> Vec2 {
        let hub = self.hub_pos.unwrap_or(Vec2::ZERO);
        let s = &self.sectors[idx];
        let r = (s.radius + offset).clamp(45.0, s.max_map_radius);
        hub + Vec2::from_angle(s.angle) * r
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
    pub pocket_decay: Vec<f32>,
    pub blue_border_segments: Vec<(Vec2, Vec2)>,
    pub red_border_segments: Vec<(Vec2, Vec2)>,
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
            pocket_decay: vec![0.0; total],
            blue_border_segments: Vec::new(),
            red_border_segments: Vec::new(),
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
                if Vec2::new(wx - hub_pos.x, wy - hub_pos.y).length() < radius {
                    let idx = cy * cols + cx;
                    if self.owners[idx].is_none() {
                        self.owners[idx] = Some(faction);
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

        for faction in [Faction::Blue, Faction::Red] {
            let mut connected = vec![false; total];
            let mut queue: VecDeque<(usize, usize)> = VecDeque::new();

            // Seed 1: faction's deployed Hub cell (if still owned by this faction)
            if let Some(hub_pos) = self.front(faction).hub_pos {
                let hcx = (((hub_pos.x + hw) / cell).floor() as isize).clamp(0, cols as isize - 1)
                    as usize;
                let hcy = (((hub_pos.y + hh) / cell).floor() as isize).clamp(0, rows as isize - 1)
                    as usize;
                let hidx = hcy * cols + hcx;
                if self.owners[hidx] == Some(faction) {
                    connected[hidx] = true;
                    queue.push_back((hcx, hcy));
                }
            }

            // Seed 2: any cell currently defended by active friendly Light Combat drone exertion
            let exertion = match faction {
                Faction::Blue => &self.blue_exertion,
                Faction::Red => &self.red_exertion,
            };
            for cy in 0..rows {
                for cx in 0..cols {
                    let idx = cy * cols + cx;
                    if !connected[idx] && self.owners[idx] == Some(faction) && exertion[idx] > 0.18
                    {
                        connected[idx] = true;
                        queue.push_back((cx, cy));
                    }
                }
            }

            // Flood-fill all cells connected to Hub or active defenders
            while let Some((cx, cy)) = queue.pop_front() {
                for (dx, dy) in [(-1isize, 0), (1, 0), (0, -1), (0, 1)] {
                    let nx = cx as isize + dx;
                    let ny = cy as isize + dy;
                    if nx < 0 || ny < 0 || nx >= cols as isize || ny >= rows as isize {
                        continue;
                    }
                    let (ux, uy) = (nx as usize, ny as usize);
                    let nidx = uy * cols + ux;
                    if !connected[nidx] && self.owners[nidx] == Some(faction) {
                        connected[nidx] = true;
                        queue.push_back((ux, uy));
                    }
                }
            }

            // Reset decay timer on all connected/defended cells
            for idx in 0..total {
                if self.owners[idx] == Some(faction) && connected[idx] {
                    self.pocket_decay[idx] = 0.0;
                }
            }

            // Group disconnected, undefended cells into components and decay them
            let mut visited = vec![false; total];
            for sy in 0..rows {
                for sx in 0..cols {
                    let sidx = sy * cols + sx;
                    if self.owners[sidx] != Some(faction) || connected[sidx] || visited[sidx] {
                        continue;
                    }
                    let mut comp: Vec<usize> = Vec::new();
                    let mut touches_enemy = false;
                    let mut cq: VecDeque<(usize, usize)> = VecDeque::new();
                    visited[sidx] = true;
                    cq.push_back((sx, sy));

                    while let Some((cx, cy)) = cq.pop_front() {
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
                                && !connected[nidx]
                                && !visited[nidx]
                            {
                                visited[nidx] = true;
                                cq.push_back((ux, uy));
                            }
                        }
                    }

                    let collapse_to = if touches_enemy {
                        Some(faction.enemy())
                    } else {
                        None
                    };
                    for idx in comp {
                        self.pocket_decay[idx] += step_dt;
                        if self.pocket_decay[idx] >= decay_time {
                            self.owners[idx] = collapse_to;
                            self.pocket_decay[idx] = 0.0;
                        }
                    }
                }
            }
        }

        // Clean up decay timers on unclaimed cells and seal stray 1-cell unclaimed dimples
        // completely enclosed by a single faction (e.g. along map edges).
        let owners_snap = self.owners.clone();
        for cy in 0..rows {
            for cx in 0..cols {
                let idx = cy * cols + cx;
                if owners_snap[idx].is_some() {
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
                    let n_owner = owners_snap[ny as usize * cols + nx as usize];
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
                    self.owners[idx] = Some(f);
                }
            }
        }
    }
}

pub struct TerritoryPlugin;

impl Plugin for TerritoryPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, init_territory_resource)
            .add_observer(on_match_reset_territory)
            .add_systems(
                FixedUpdate,
                (update_territory_and_frontline, assign_combat_positions)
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
>;

fn update_territory_and_frontline(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    nav: Res<NavGrid>,
    mut territory: ResMut<TerritoryState>,
    hubs_q: Query<(&Faction, &Transform, &HubState, &Health)>,
    combat_q: TerritoryUpdateCombatQuery,
) {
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

    // Collect effective Light Combat drone positions per faction (separating armed drones
    // that can actually fight/advance from out-of-ammo drones holding positions)
    let mut blue_lights: Vec<Vec2> = Vec::new();
    let mut red_lights: Vec<Vec2> = Vec::new();
    let mut blue_armed_lights: Vec<(Vec2, bool, Option<Vec2>)> = Vec::new();
    let mut red_armed_lights: Vec<(Vec2, bool, Option<Vec2>)> = Vec::new();
    let mut blue_armed_combat: Vec<Vec2> = Vec::new();
    let mut red_armed_combat: Vec<Vec2> = Vec::new();

    for (faction, drone, tf, health, power, fuel, combat, over_cap) in combat_q.iter() {
        if over_cap
            || health.is_disabled(&cfg.health)
            || health.is_destroyed()
            || drone_is_offline(power, fuel)
        {
            continue;
        }
        let pos = tf.translation.truncate();
        let has_ammo = combat.ammo >= 1.0;
        if *faction == Faction::Blue {
            if has_ammo {
                blue_armed_combat.push(pos);
            }
            if drone.kind == DroneKind::LightCombat && combat.ready_to_deploy {
                blue_lights.push(pos);
                if has_ammo {
                    blue_armed_lights.push((pos, combat.on_frontline, combat.move_target));
                }
            }
        } else {
            if has_ammo {
                red_armed_combat.push(pos);
            }
            if drone.kind == DroneKind::LightCombat && combat.ready_to_deploy {
                red_lights.push(pos);
                if has_ammo {
                    red_armed_lights.push((pos, combat.on_frontline, combat.move_target));
                }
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
            for cx in min_cx..=max_cx {
                let wx = (cx as f32 + 0.5) * cell - hw;
                let d = Vec2::new(wx - center.x, wy - center.y).length();
                if d < radius {
                    let falloff = (1.0 - d / radius).powf(0.65);
                    grid[cy * cols + cx] += strength * falloff;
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
        if b > r + 0.08 && b > 0.18 {
            territory.owners[idx] = Some(Faction::Blue);
        } else if r > b + 0.08 && r > 0.18 {
            territory.owners[idx] = Some(Faction::Red);
        }
    }

    // Decay disconnected, undefended pockets (e.g. tiny edge slivers left behind an enemy advance)
    territory.decay_isolated_pockets(step_dt, cfg.territory.pocket_decay_time);

    // 3. Evolve each faction's dynamic perimeter (surplus expansion, salients, lateral spread, coordinated retreat)
    let owners_snapshot = territory.owners.clone();
    let owner_lookup = |pos: Vec2| -> Option<Faction> {
        let cx = (((pos.x + hw) / cell).floor() as isize).clamp(0, cols as isize - 1) as usize;
        let cy = (((pos.y + hh) / cell).floor() as isize).clamp(0, rows as isize - 1) as usize;
        owners_snapshot[cy * cols + cx]
    };

    for (faction, my_armed_lights, enemy_combat, enemy_hub) in [
        (
            Faction::Blue,
            &blue_armed_lights,
            &red_armed_combat,
            red_hub,
        ),
        (
            Faction::Red,
            &red_armed_lights,
            &blue_armed_combat,
            blue_hub,
        ),
    ] {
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

        // Always cool down the SlowAdvance pause timer so switching Hold -> SlowAdvance
        // gives prompt feedback without letting toggle-spam bypass the pause interval.
        front.slow_advance_timer = (front.slow_advance_timer - step_dt).max(0.0);

        // Perpendicular straight-line evolution for `PerimeterFormation::Line`
        if front.formation == PerimeterFormation::Line {
            evolve_line_front(front, my_armed_lights, enemy_combat, step_dt, &cfg);
            continue;
        }

        // Measure true Euclidean polyline length of the active perimeter arc and count ONLY
        // armed Light Combat drones actually occupying that perimeter (not distant reinforcements
        // or out-of-ammo drones).
        let (arc_sectors, arc_closed) = primary_valid_arc(front);
        let arc_pts: Vec<Vec2> = arc_sectors
            .iter()
            .map(|&s| front.sector_point(s, 0.0))
            .collect();
        let valid_perimeter_len = polyline_length(&arc_pts, arc_closed);
        let capacity = (valid_perimeter_len / cfg.territory.light_perimeter_spacing).max(4.0);
        let light_r = cfg.drones.light_combat.body_radius;
        let occupied_on_perimeter = my_armed_lights
            .iter()
            .filter(|&&(p, on_fl, move_target)| {
                dist_to_polyline(p, &arc_pts, arc_closed) <= 165.0
                    || (on_fl && move_target.is_some_and(|t| p.distance(t) <= 165.0))
            })
            .count();
        let occupancy_ratio = occupied_on_perimeter as f32 / capacity;
        let army_on_perimeter_ratio =
            occupied_on_perimeter as f32 / my_armed_lights.len().max(1) as f32;
        let surplus = occupied_on_perimeter as f32 - capacity;
        let stance = front.stance;
        let fwd = front.normalized_front_dir();
        // Frontline is ready for SlowAdvance when armed units are actually manning the perimeter
        // (either enough to cover >= 35% of perimeter length OR at least half of all armed
        // Light Combat drones have arrived on the perimeter, so small/medium Arc & Circle armies
        // advance smoothly without stalling while depleted fronts still wait for reinforcements).
        let slow_advance_ready = occupied_on_perimeter >= 1
            && (occupancy_ratio >= 0.35 || army_on_perimeter_ratio >= 0.50);

        // First pass: evaluate pressure, contact, and (in SlowAdvance) coordinated emergency retreat
        let mut retreat_triggers: Vec<usize> = Vec::new();
        for (i, s) in front.sectors.iter_mut().enumerate().take(NUM_SECTORS) {
            if s.retreat_timer > 0.0 {
                s.retreat_timer = (s.retreat_timer - step_dt).max(0.0);
            }
            let dir = Vec2::from_angle(s.angle);
            let p = hub + dir * s.radius;
            let sample_p = if nav.is_water_at(p) {
                nav.nearest_clear_point(p, light_r, Some(p + dir * 40.0))
            } else {
                p
            };
            let probe = clamp_to_map(p + dir * 130.0, &cfg, 20.0);

            let local_friends = my_armed_lights
                .iter()
                .filter(|(fp, _, _)| fp.distance(sample_p) < 165.0)
                .count();
            let local_enemies = enemy_combat
                .iter()
                .filter(|ep| ep.distance(p) < 230.0)
                .count();
            let probe_enemy_terr = owner_lookup(probe) == Some(faction.enemy());
            s.contested = local_enemies > 0 || probe_enemy_terr;

            // Emergency local pullback applies in cautious SlowAdvance when severely outnumbered
            if stance == MovementStance::SlowAdvance
                && local_enemies >= 2
                && (local_enemies as f32)
                    >= (local_friends.max(1) as f32) * cfg.territory.retreat_pressure_ratio
                && s.retreat_timer <= 0.0
            {
                retreat_triggers.push(i);
            }
        }

        // Hold stance: if a Hold sector line is drawn, smoothly move the perimeter forward or
        // backward to that line's depth; otherwise keep current radii fixed in place.
        if stance == MovementStance::Hold {
            if !front.hold_sector_line.is_empty() {
                let target_r = front.target_depth_for_sector_line(&front.hold_sector_line, &cfg);
                let move_step = cfg.territory.perimeter_expand_rate * 2.4 * step_dt;
                for i in 0..NUM_SECTORS {
                    if !front.is_in_formation(i) {
                        continue;
                    }
                    let s = &mut front.sectors[i];
                    let clamped_target = target_r.min(s.max_map_radius);
                    if s.radius < clamped_target {
                        s.radius = (s.radius + move_step).min(clamped_target);
                    } else if s.radius > clamped_target {
                        s.radius = (s.radius - move_step).max(clamped_target);
                    }
                }
            }
            continue;
        }

        // Retreat stance: if a Retreat sector line is drawn, pull sectors back to that line
        // (never advancing forward); otherwise pull all valid sectors smoothly back toward the Hub.
        if stance == MovementStance::Retreat {
            let min_r = if !front.retreat_sector_line.is_empty() {
                front.target_depth_for_sector_line(&front.retreat_sector_line, &cfg)
            } else {
                cfg.territory.hub_initial_radius * 0.65
            };
            let pull_step = cfg.territory.perimeter_expand_rate * 2.2 * step_dt;
            for i in 0..NUM_SECTORS {
                if !front.is_in_formation(i) {
                    continue;
                }
                let s = &mut front.sectors[i];
                if s.radius > min_r {
                    s.radius = (s.radius - pull_step).max(min_r);
                }
            }
            continue;
        }

        for idx in retreat_triggers {
            let min_r = cfg.territory.hub_initial_radius * 0.55;
            for offset in [-1isize, 0, 1] {
                let ni = (idx as isize + offset).rem_euclid(NUM_SECTORS as isize) as usize;
                if !front.is_valid_sector(ni) {
                    continue;
                }
                let s = &mut front.sectors[ni];
                s.radius = (s.radius - cfg.territory.retreat_distance).max(min_r);
                s.retreat_timer = cfg.territory.retreat_duration;
            }
        }

        // Second pass: advance sectors according to SlowAdvance vs RapidAdvance
        let slow_step_ready =
            stance == MovementStance::SlowAdvance && front.slow_advance_timer <= 0.0;
        let mut did_slow_advance_step = false;
        for i in 0..NUM_SECTORS {
            let is_valid = front.is_valid_sector(i);
            let s = &mut front.sectors[i];
            if !is_valid || s.retreat_timer > 0.0 {
                continue;
            }
            let dir = Vec2::from_angle(s.angle);
            let p = hub + dir * s.radius;
            let sample_p = if nav.is_water_at(p) {
                nav.nearest_clear_point(p, light_r, Some(p + dir * 40.0))
            } else {
                p
            };
            let friend_radius = if stance == MovementStance::RapidAdvance {
                260.0
            } else {
                175.0
            };
            let local_friends = my_armed_lights
                .iter()
                .filter(|(fp, _, _)| fp.distance(sample_p) < friend_radius)
                .count();
            let local_enemies = enemy_combat
                .iter()
                .filter(|ep| ep.distance(p) < 220.0)
                .count();

            // Bias slightly toward enemy Hub so fronts naturally converge
            let toward_enemy_bonus = enemy_hub
                .map(|eh| {
                    let to_e = (eh - hub).normalize_or_zero();
                    dir.dot(to_e).clamp(0.0, 1.0) * 0.65 + 0.55
                })
                .unwrap_or(1.0);

            if stance == MovementStance::RapidAdvance {
                // Aggressive push: advances briskly whenever friendly drones are near the front.
                // On centered Arc formations, limit the unmanned-sector nose fallback to the narrow
                // forward center cone so distant empty wings do not race ahead of small squads.
                let nose_fallback = match front.formation {
                    PerimeterFormation::Arc => dir.dot(fwd) > 0.85,
                    PerimeterFormation::Circle | PerimeterFormation::Line => dir.dot(fwd) > 0.25,
                };
                if local_friends >= 1 || (occupied_on_perimeter >= 1 && nose_fallback) {
                    let probe = clamp_to_map(p + dir * 110.0, &cfg, 20.0);
                    let salient_mult =
                        if owner_lookup(probe) == Some(faction.enemy()) && local_enemies == 0 {
                            1.35
                        } else {
                            1.0
                        };
                    s.radius = (s.radius
                        + cfg.territory.perimeter_expand_rate
                            * 2.4
                            * toward_enemy_bonus
                            * salient_mult
                            * step_dt)
                        .min(s.max_map_radius);
                }
                continue;
            }

            // SlowAdvance: methodical step-and-pause bounds, halting locally at equal/greater
            // enemy contact and holding steady for `slow_advance_pause_secs` between steps.
            if !slow_step_ready || (local_enemies > 0 && local_friends <= local_enemies) {
                continue;
            }

            let prev_r = s.radius;
            if surplus > 0.0 && local_friends >= 1 {
                let step_scale =
                    (surplus / 8.0).clamp(1.0, 1.25) * toward_enemy_bonus.clamp(0.8, 1.15);
                let probe = clamp_to_map(p + dir * 110.0, &cfg, 20.0);
                let salient_mult =
                    if owner_lookup(probe) == Some(faction.enemy()) && local_enemies == 0 {
                        1.2
                    } else {
                        1.0
                    };
                s.radius = (s.radius
                    + cfg.territory.slow_advance_step_distance * step_scale * salient_mult)
                    .min(s.max_map_radius);
            } else if slow_advance_ready {
                let can_push_sector = if local_enemies > 0 {
                    local_friends > local_enemies
                } else if s.contested {
                    local_friends >= 1
                } else {
                    true
                };
                if can_push_sector {
                    let bonus = toward_enemy_bonus.clamp(0.8, 1.1);
                    s.radius = (s.radius + cfg.territory.slow_advance_step_distance * bonus)
                        .min(s.max_map_radius);
                }
            }
            if s.radius > prev_r + 0.1 {
                did_slow_advance_step = true;
            }
        }
        if did_slow_advance_step {
            front.slow_advance_timer = cfg.territory.slow_advance_pause_secs;
        }

        // Gentle neighbor smoothing so frontline remains contiguous (design.txt L138),
        // without letting wall-clamped side/rear sectors drag the active front backward
        // or pulling opposite-edge sectors off the far map border.
        let old_radii: Vec<f32> = front.sectors.iter().map(|s| s.radius).collect();
        for i in 0..NUM_SECTORS {
            let max_r = front.sectors[i].max_map_radius;
            let r_i = old_radii[i];

            // Opposite-edge sectors hold their line at the far map edge unless forced to retreat.
            if front.is_opposite_edge_sector(i)
                && r_i >= max_r - 12.0
                && front.sectors[i].retreat_timer <= 0.0
            {
                front.sectors[i].radius = max_r;
                continue;
            }

            let prev_idx = (i + NUM_SECTORS - 1) % NUM_SECTORS;
            let next_idx = (i + 1) % NUM_SECTORS;
            let prev_inactive = !front.is_in_formation(prev_idx)
                || old_radii[prev_idx] >= front.sectors[prev_idx].max_map_radius - 12.0;
            let next_inactive = !front.is_in_formation(next_idx)
                || old_radii[next_idx] >= front.sectors[next_idx].max_map_radius - 12.0;

            // Side/rear wall-capped or out-of-formation neighbors must not drag active front sectors inward.
            let eff_prev = if prev_inactive && old_radii[prev_idx] < r_i {
                r_i
            } else {
                old_radii[prev_idx]
            };
            let eff_next = if next_inactive && old_radii[next_idx] < r_i {
                r_i
            } else {
                old_radii[next_idx]
            };

            let blended = r_i * 0.82 + (eff_prev + eff_next) * 0.09;
            // Keep side/rear sectors already at their wall pinned there (don't oscillate off the wall).
            let next_r = if front.sectors[i].retreat_timer <= 0.0 && r_i >= max_r - 12.0 {
                blended.max(r_i)
            } else {
                blended
            };
            front.sectors[i].radius = next_r.clamp(cfg.territory.hub_initial_radius * 0.5, max_r);
        }
    }

    // 4. Extract crisp visual border segments from the territory grid (design.txt L143)
    territory.blue_border_segments =
        extract_border_segments(&territory.owners, cols, rows, cell, hw, hh, Faction::Blue);
    territory.red_border_segments =
        extract_border_segments(&territory.owners, cols, rows, cell, hw, hh, Faction::Red);
}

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
    let owned = |cx: isize, cy: isize| -> bool {
        if cx < 0 || cy < 0 || cx >= cols as isize || cy >= rows as isize {
            return false;
        }
        owners[cy as usize * cols + cx as usize] == Some(faction)
    };

    for cy in 0..rows {
        let y0 = (cy as f32 * cell - hh).clamp(-hh, hh);
        let y1 = (y0 + cell).clamp(-hh, hh);
        if y1 <= y0 + 0.01 {
            continue;
        }
        for cx in 0..cols {
            if !owned(cx as isize, cy as isize) {
                continue;
            }
            let x0 = (cx as f32 * cell - hw).clamp(-hw, hw);
            let x1 = (x0 + cell).clamp(-hw, hw);
            if x1 <= x0 + 0.01 {
                continue;
            }
            // Only draw interior/active borders (skip outer map edges for clean frontline look)
            if cx > 0 && !owned(cx as isize - 1, cy as isize) {
                segs.push((Vec2::new(x0, y0), Vec2::new(x0, y1)));
            }
            if cx + 1 < cols && !owned(cx as isize + 1, cy as isize) {
                segs.push((Vec2::new(x1, y0), Vec2::new(x1, y1)));
            }
            if cy > 0 && !owned(cx as isize, cy as isize - 1) {
                segs.push((Vec2::new(x0, y0), Vec2::new(x1, y0)));
            }
            if cy + 1 < rows && !owned(cx as isize, cy as isize + 1) {
                segs.push((Vec2::new(x0, y1), Vec2::new(x1, y1)));
            }
        }
    }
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
        &'static Transform,
        &'static Health,
        (Option<&'static Power>, Option<&'static Fuel>),
        &'static mut CombatUnit,
        Option<&'static CarriedBy>,
        Has<UnlimitedSupplies>,
        (Has<MarkedForDecommission>, Has<OverCapDisabled>),
    ),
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

fn assign_combat_positions(
    cfg: Res<GameConfig>,
    territory: Res<TerritoryState>,
    nav: Res<NavGrid>,
    hubs_q: Query<(&Faction, &Transform, &HubState, &Inventory), Without<CombatUnit>>,
    mut trenches_q: Query<
        (Entity, &Faction, &Building, &Transform, &mut TrenchState),
        Without<CombatUnit>,
    >,
    depots_q: DepotSupplyQuery,
    mut combat_q: TerritoryCombatQuery,
) {
    // Prune dead/disabled occupants from trenches
    let mut active_combat_set: HashSet<Entity> = HashSet::new();
    for (e, _, _, _, h, _, _, carried, _, (marked_decomm, over_cap)) in combat_q.iter() {
        if !h.is_destroyed()
            && !h.is_disabled(&cfg.health)
            && carried.is_none()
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

        // Collect deployed units by class, un-armed waiting units, and low-fuel units seeking a FuelingStation bay
        let mut lights: Vec<(Entity, Vec2, Option<Entity>, bool)> = Vec::new();
        let mut heavies: Vec<(Entity, Vec2, bool)> = Vec::new();
        let mut artys: Vec<(Entity, Vec2, bool)> = Vec::new();
        let mut waiting_ammo: Vec<(Entity, Vec2, ResourceKind, f32)> = Vec::new();
        let mut seeking_fuel: Vec<(Entity, Vec2)> = Vec::new();

        for (e, f, d, tf, h, (p, fl), mut c, carried, unlimited, (marked_decomm, over_cap)) in
            combat_q.iter_mut()
        {
            if *f != faction {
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
                if marked_decomm || over_cap {
                    c.trench = None;
                    c.move_target = None;
                }
                continue;
            }
            let pos = tf.translation.truncate();
            // Low-fuel Diesel combat units route to an open FuelingStation bay when one has Diesel
            if !unlimited
                && d.kind.uses_diesel()
                && !fuel_bay_positions.is_empty()
                && let Some(fuel) = fl
                && (fuel.fraction() <= 0.30 || (c.resupplying && fuel.fraction() < 0.95))
            {
                c.on_frontline = false;
                seeking_fuel.push((e, pos));
                continue;
            }
            // Pre-deployment ammo fetch (design.txt L95)
            if !c.ready_to_deploy {
                if c.ammo >= c.max_ammo * 0.5 {
                    c.ready_to_deploy = true;
                } else {
                    c.on_frontline = false;
                    waiting_ammo.push((e, pos, c.ammo_kind, d.kind.stats(&cfg).body_radius));
                    continue;
                }
            }

            match d.kind {
                DroneKind::LightCombat => lights.push((e, pos, c.trench, c.on_frontline)),
                DroneKind::HeavyCombat => heavies.push((e, pos, c.on_frontline)),
                DroneKind::Artillery => artys.push((e, pos, c.on_frontline)),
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

        // Extract active perimeter geometry:
        // - If the current stance has a drawn Hold/Retreat sector line, deploy along that polyline
        // - Otherwise for `Line`: straight segment perpendicular to `front_dir`
        // - Otherwise for `Circle` / `Arc`: primary contiguous non-map-edge sector arc
        let formation = front.formation;
        let use_line = formation == PerimeterFormation::Line;
        let custom_poly = front
            .active_stance_sector_line()
            .map(|cells| sector_line_polyline(cells, front.normalized_front_dir(), &cfg));
        let (valid_sectors, is_closed_ring) = if custom_poly.is_some() || use_line {
            (Vec::new(), false)
        } else {
            primary_valid_arc(front)
        };
        if custom_poly.is_none() && !use_line && valid_sectors.is_empty() {
            continue;
        }

        // Active "front" sectors: contested sectors, or sectors facing enemy Hub
        let front_dir = enemy_hub_pos
            .map(|eh| (eh - hub_pos).normalize_or_zero())
            .unwrap_or_else(|| {
                if faction == Faction::Blue {
                    Vec2::X
                } else {
                    -Vec2::X
                }
            });

        let is_front_sector = |i: usize| {
            let s = &front.sectors[i];
            s.contested || Vec2::from_angle(s.angle).dot(front_dir) > 0.15
        };
        let mut front_sectors: Vec<usize> = if is_closed_ring {
            // Start scanning right after a non-front sector so a wrap-around run (e.g. -80°..+80°)
            // stays contiguous instead of splitting across index 0 with a chord through the Hub.
            if let Some(first_non_front) = valid_sectors.iter().position(|&i| !is_front_sector(i)) {
                let len = valid_sectors.len();
                (1..=len)
                    .map(|off| valid_sectors[(first_non_front + off) % len])
                    .filter(|&i| is_front_sector(i))
                    .collect()
            } else {
                valid_sectors.clone()
            }
        } else {
            valid_sectors
                .iter()
                .copied()
                .filter(|&i| is_front_sector(i))
                .collect()
        };
        if front_sectors.is_empty() {
            front_sectors = valid_sectors.clone();
        }

        // 1. Light Combat Drone slot assignment:
        //    - Existing frontline units keep their formation count untouched while newly created
        //      units are still marching to the frontline.
        //    - En-route units join the frontline (and trigger formation adjustment) only once
        //      they come within `FRONTLINE_JOIN_DIST` of the active frontline.
        let mut frontline_light_count = 0usize;
        if !lights.is_empty() {
            let light_r = cfg.drones.light_combat.body_radius;
            let light_spacing = cfg.territory.light_perimeter_spacing;
            let existing_fl_lights = lights.iter().filter(|l| l.3).count();

            let (active_light_poly, active_light_closed) = if let Some(ref poly) = custom_poly {
                (poly.clone(), false)
            } else {
                match formation {
                    PerimeterFormation::Line => {
                        let (sp, ep, _) = front.line_endpoints(&cfg, existing_fl_lights);
                        (vec![sp, ep], false)
                    }
                    PerimeterFormation::Arc => (
                        centered_arc_sub_polyline(
                            front,
                            &valid_sectors,
                            existing_fl_lights,
                            0.0,
                            light_spacing,
                        ),
                        false,
                    ),
                    PerimeterFormation::Circle => (
                        valid_sectors
                            .iter()
                            .map(|&s| front.sector_point(s, 0.0))
                            .collect(),
                        is_closed_ring,
                    ),
                }
            };

            let mut frontline_lights: Vec<(Entity, Vec2, Option<Entity>)> = Vec::new();
            let mut enroute_lights: Vec<(Entity, Vec2, Option<Entity>, Vec2)> = Vec::new();

            for (e, pos, cur_trench, was_on_fl) in lights {
                if was_on_fl {
                    frontline_lights.push((e, pos, cur_trench));
                } else {
                    let (approach_pt, raw_dist) =
                        nearest_point_on_polyline(pos, &active_light_poly, active_light_closed);
                    let clear_approach = clamp_to_map(
                        nav.nearest_clear_point(
                            clamp_to_map(approach_pt, &cfg, 24.0),
                            light_r,
                            Some(pos),
                        ),
                        &cfg,
                        24.0,
                    );
                    if raw_dist.min(pos.distance(clear_approach)) <= FRONTLINE_JOIN_DIST {
                        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                            c.on_frontline = true;
                        }
                        frontline_lights.push((e, pos, cur_trench));
                    } else {
                        enroute_lights.push((e, pos, cur_trench, clear_approach));
                    }
                }
            }

            frontline_light_count = frontline_lights.len();

            if !frontline_lights.is_empty() {
                let fl_n = frontline_lights.len();
                let raw_slots = if let Some(ref poly) = custom_poly {
                    sample_polyline_even_slots(poly, fl_n)
                } else {
                    match formation {
                        PerimeterFormation::Line => front.sample_line_slots(&cfg, fl_n, fl_n, 0.0),
                        PerimeterFormation::Arc => sample_centered_arc_slots_with_offset(
                            front,
                            &valid_sectors,
                            fl_n,
                            0.0,
                            light_spacing,
                        ),
                        PerimeterFormation::Circle => {
                            sample_arc_length_slots(front, &valid_sectors, is_closed_ring, fl_n)
                        }
                    }
                };
                let mut slots: Vec<Vec2> = Vec::with_capacity(fl_n);
                for raw_pt in raw_slots {
                    let outward = raw_pt + (raw_pt - hub_pos).normalize_or_zero() * 40.0;
                    let clear_pt = nav.nearest_clear_point(
                        clamp_to_map(raw_pt, &cfg, 24.0),
                        light_r,
                        Some(outward),
                    );
                    slots.push(clamp_to_map(clear_pt, &cfg, 24.0));
                }

                // Greedy nearest-slot assignment (deterministic by entity order -> minimal crossing)
                frontline_lights.sort_by_key(|(e, _, _)| e.index());
                let mut used_slots = vec![false; slots.len()];

                // Snapshot friendly trenches near perimeter
                let trench_list: Vec<(Entity, Vec2, usize)> = trenches_q
                    .iter()
                    .filter(|(_, f, b, _, _)| **f == faction && b.kind == BuildingKind::Trench)
                    .map(|(e, _, _, tf, ts)| (e, tf.translation.truncate(), ts.occupants.len()))
                    .collect();
                let mut trench_counts: std::collections::HashMap<Entity, usize> =
                    trench_list.iter().map(|&(e, _, c)| (e, c)).collect();
                let max_occ = cfg.buildings.trench.max_occupancy.max(1);

                for (e, pos, cur_trench) in frontline_lights {
                    // Find closest unused perimeter slot
                    let mut best_slot = 0usize;
                    let mut best_dist = f32::MAX;
                    for (si, &sp) in slots.iter().enumerate() {
                        if !used_slots[si] {
                            let d = pos.distance(sp);
                            if d < best_dist {
                                best_dist = d;
                                best_slot = si;
                            }
                        }
                    }
                    used_slots[best_slot] = true;
                    let slot_pos = slots[best_slot];

                    // Check if already in a trench near this slot, or if an open trench is nearby (design.txt L120)
                    let mut chosen_trench: Option<(Entity, Vec2)> = None;
                    if let Some(te) = cur_trench
                        && let Some(&(_, tpos, _)) =
                            trench_list.iter().find(|&&(e2, _, _)| e2 == te)
                        && tpos.distance(slot_pos) <= cfg.territory.trench_search_radius
                    {
                        chosen_trench = Some((te, tpos));
                    }
                    if chosen_trench.is_none()
                        && let Some(&(te, tpos, _)) = trench_list
                            .iter()
                            .filter(|&&(te, tpos, _)| {
                                tpos.distance(slot_pos) <= cfg.territory.trench_search_radius
                                    && trench_counts.get(&te).copied().unwrap_or(0) < max_occ
                            })
                            .min_by(|a, b| {
                                a.1.distance(slot_pos).total_cmp(&b.1.distance(slot_pos))
                            })
                    {
                        *trench_counts.entry(te).or_insert(0) += 1;
                        chosen_trench = Some((te, tpos));
                    }

                    // Update trench occupancy component if changed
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

            // En-route Light Combat drones march toward the active frontline without shifting
            // existing frontline units until they arrive.
            for (e, pos, cur_trench, approach_pt) in enroute_lights {
                if let Some(old_te) = cur_trench
                    && let Ok((_, _, _, _, mut ts)) = trenches_q.get_mut(old_te)
                {
                    ts.occupants.retain(|&u| u != e);
                }
                let clear_pt = clamp_to_map(
                    nav.nearest_clear_point(
                        clamp_to_map(approach_pt, &cfg, 24.0),
                        light_r,
                        Some(pos),
                    ),
                    &cfg,
                    24.0,
                );
                if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                    c.trench = None;
                    c.move_target = Some(clear_pt);
                }
            }
        }

        // 2. Heavy Combat Drone positioning: evenly spaced behind the Light Combat perimeter/line,
        //    with frontline-arrival gating so newly produced Heavies do not shift existing ones.
        let front_is_closed = is_closed_ring && front_sectors.len() == valid_sectors.len();
        if !heavies.is_empty() {
            let heavy_r = cfg.drones.heavy_combat.body_radius;
            let heavy_offset = -cfg.territory.heavy_offset_behind;
            let heavy_base_spacing = cfg.territory.light_perimeter_spacing.max(heavy_r * 3.0);
            let existing_fl_heavies = heavies.iter().filter(|h| h.2).count();

            let custom_heavy_poly = custom_poly.as_ref().map(|poly| {
                offset_polyline_points(
                    poly,
                    front.normalized_front_dir() * heavy_offset,
                    &cfg,
                    30.0,
                )
            });
            let (active_heavy_poly, active_heavy_closed) = if let Some(ref poly) = custom_heavy_poly
            {
                (poly.clone(), false)
            } else {
                match formation {
                    PerimeterFormation::Line => {
                        let (sp, ep, fwd) = front.line_endpoints(&cfg, frontline_light_count);
                        let shift = fwd * heavy_offset;
                        (
                            vec![
                                clamp_to_map(sp + shift, &cfg, 30.0),
                                clamp_to_map(ep + shift, &cfg, 30.0),
                            ],
                            false,
                        )
                    }
                    PerimeterFormation::Arc => (
                        centered_arc_sub_polyline(
                            front,
                            &front_sectors,
                            existing_fl_heavies,
                            heavy_offset,
                            heavy_base_spacing,
                        ),
                        false,
                    ),
                    PerimeterFormation::Circle => (
                        front_sectors
                            .iter()
                            .map(|&s| front.sector_point(s, heavy_offset))
                            .collect(),
                        front_is_closed,
                    ),
                }
            };

            let mut frontline_heavies: Vec<(Entity, Vec2)> = Vec::new();
            let mut enroute_heavies: Vec<(Entity, Vec2, Vec2)> = Vec::new();
            for (e, pos, was_on_fl) in heavies {
                if was_on_fl {
                    frontline_heavies.push((e, pos));
                } else {
                    let (approach_pt, raw_dist) =
                        nearest_point_on_polyline(pos, &active_heavy_poly, active_heavy_closed);
                    let clear_approach = clamp_to_map(
                        nav.nearest_clear_point(
                            clamp_to_map(approach_pt, &cfg, 30.0),
                            heavy_r,
                            Some(pos),
                        ),
                        &cfg,
                        30.0,
                    );
                    if raw_dist.min(pos.distance(clear_approach)) <= FRONTLINE_JOIN_DIST {
                        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                            c.on_frontline = true;
                        }
                        frontline_heavies.push((e, pos));
                    } else {
                        enroute_heavies.push((e, pos, clear_approach));
                    }
                }
            }

            if !frontline_heavies.is_empty() {
                frontline_heavies.sort_by_key(|(e, _)| e.index());
                let fl_n = frontline_heavies.len();
                let raw_slots = if let Some(ref poly) = custom_heavy_poly {
                    sample_polyline_even_slots(poly, fl_n)
                } else {
                    match formation {
                        PerimeterFormation::Line => {
                            front.sample_line_slots(&cfg, fl_n, frontline_light_count, heavy_offset)
                        }
                        PerimeterFormation::Arc => sample_centered_arc_slots_with_offset(
                            front,
                            &front_sectors,
                            fl_n,
                            heavy_offset,
                            heavy_base_spacing,
                        ),
                        PerimeterFormation::Circle => sample_arc_length_slots_with_offset(
                            front,
                            &front_sectors,
                            front_is_closed,
                            fl_n,
                            heavy_offset,
                        ),
                    }
                };
                let slots: Vec<Vec2> = raw_slots
                    .into_iter()
                    .map(|raw| {
                        let clamped = clamp_to_map(raw, &cfg, 30.0);
                        let inward = clamped - (clamped - hub_pos).normalize_or_zero() * 32.0;
                        clamp_to_map(
                            nav.nearest_clear_point(clamped, heavy_r, Some(inward)),
                            &cfg,
                            30.0,
                        )
                    })
                    .collect();

                let mut used_slots = vec![false; slots.len()];
                for (e, pos) in frontline_heavies {
                    let mut best_slot = 0usize;
                    let mut best_dist = f32::MAX;
                    for (si, &sp) in slots.iter().enumerate() {
                        if !used_slots[si] {
                            let d = pos.distance(sp);
                            if d < best_dist {
                                best_dist = d;
                                best_slot = si;
                            }
                        }
                    }
                    used_slots[best_slot] = true;
                    if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                        c.move_target = Some(slots[best_slot]);
                    }
                }
            }

            if !enroute_heavies.is_empty() {
                if existing_fl_heavies == 0 {
                    // No frontline heavies yet: distribute approaching heavies cleanly along the
                    // support band so large waves never clump on a single point.
                    enroute_heavies.sort_by_key(|(e, _, _)| e.index());
                    let en_n = enroute_heavies.len();
                    let raw_slots = if let Some(ref poly) = custom_heavy_poly {
                        sample_polyline_even_slots(poly, en_n)
                    } else {
                        match formation {
                            PerimeterFormation::Line => front.sample_line_slots(
                                &cfg,
                                en_n,
                                frontline_light_count,
                                heavy_offset,
                            ),
                            PerimeterFormation::Arc => sample_centered_arc_slots_with_offset(
                                front,
                                &front_sectors,
                                en_n,
                                heavy_offset,
                                heavy_base_spacing,
                            ),
                            PerimeterFormation::Circle => sample_arc_length_slots_with_offset(
                                front,
                                &front_sectors,
                                front_is_closed,
                                en_n,
                                heavy_offset,
                            ),
                        }
                    };
                    let slots: Vec<Vec2> = raw_slots
                        .into_iter()
                        .map(|raw| {
                            let clamped = clamp_to_map(raw, &cfg, 30.0);
                            let inward = clamped - (clamped - hub_pos).normalize_or_zero() * 32.0;
                            clamp_to_map(
                                nav.nearest_clear_point(clamped, heavy_r, Some(inward)),
                                &cfg,
                                30.0,
                            )
                        })
                        .collect();
                    let mut used_slots = vec![false; slots.len()];
                    for (e, pos, _) in enroute_heavies {
                        let mut best_slot = 0usize;
                        let mut best_dist = f32::MAX;
                        for (si, &sp) in slots.iter().enumerate() {
                            if !used_slots[si] {
                                let d = pos.distance(sp);
                                if d < best_dist {
                                    best_dist = d;
                                    best_slot = si;
                                }
                            }
                        }
                        used_slots[best_slot] = true;
                        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                            c.move_target = Some(slots[best_slot]);
                        }
                    }
                } else {
                    for (e, pos, approach_pt) in enroute_heavies {
                        let clamped = clamp_to_map(approach_pt, &cfg, 30.0);
                        let clear_pt = clamp_to_map(
                            nav.nearest_clear_point(clamped, heavy_r, Some(pos)),
                            &cfg,
                            30.0,
                        );
                        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                            c.move_target = Some(clear_pt);
                        }
                    }
                }
            }
        }

        // 3. Artillery positioning: evenly spaced behind Heavy drones with matching continuous
        //    aim targets just beyond the perimeter (design.txt L122), with frontline-arrival gating.
        if !artys.is_empty() {
            let arty_r = cfg.drones.artillery.body_radius;
            let arty_range = cfg.weapons.heavy_cannon.range;
            let desired_behind = cfg.territory.artillery_offset_behind.min(arty_range * 0.58);
            let target_beyond = (arty_range - desired_behind) * 0.55;
            let arty_base_spacing = cfg.territory.light_perimeter_spacing.max(arty_r * 3.0);
            let existing_fl_artys = artys.iter().filter(|a| a.2).count();

            let custom_arty_poly = custom_poly.as_ref().map(|poly| {
                offset_polyline_points(
                    poly,
                    front.normalized_front_dir() * (-desired_behind),
                    &cfg,
                    34.0,
                )
            });
            let custom_arty_aim_poly = custom_poly.as_ref().map(|poly| {
                offset_polyline_points(
                    poly,
                    front.normalized_front_dir() * target_beyond,
                    &cfg,
                    24.0,
                )
            });
            let (active_arty_poly, active_arty_closed) = if let Some(ref poly) = custom_arty_poly {
                (poly.clone(), false)
            } else {
                match formation {
                    PerimeterFormation::Line => {
                        let (sp, ep, fwd) = front.line_endpoints(&cfg, frontline_light_count);
                        let shift = fwd * (-desired_behind);
                        (
                            vec![
                                clamp_to_map(sp + shift, &cfg, 34.0),
                                clamp_to_map(ep + shift, &cfg, 34.0),
                            ],
                            false,
                        )
                    }
                    PerimeterFormation::Arc => (
                        centered_arc_sub_polyline(
                            front,
                            &front_sectors,
                            existing_fl_artys,
                            -desired_behind,
                            arty_base_spacing,
                        ),
                        false,
                    ),
                    PerimeterFormation::Circle => (
                        front_sectors
                            .iter()
                            .map(|&s| front.sector_point(s, -desired_behind))
                            .collect(),
                        front_is_closed,
                    ),
                }
            };

            let mut frontline_artys: Vec<(Entity, Vec2)> = Vec::new();
            let mut enroute_artys: Vec<(Entity, Vec2, Vec2)> = Vec::new();
            for (e, pos, was_on_fl) in artys {
                if was_on_fl {
                    frontline_artys.push((e, pos));
                } else {
                    let (approach_pt, raw_dist) =
                        nearest_point_on_polyline(pos, &active_arty_poly, active_arty_closed);
                    let clear_approach = clamp_to_map(
                        nav.nearest_clear_point(
                            clamp_to_map(approach_pt, &cfg, 34.0),
                            arty_r,
                            Some(pos),
                        ),
                        &cfg,
                        34.0,
                    );
                    if raw_dist.min(pos.distance(clear_approach)) <= FRONTLINE_JOIN_DIST {
                        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                            c.on_frontline = true;
                        }
                        frontline_artys.push((e, pos));
                    } else {
                        enroute_artys.push((e, pos, clear_approach));
                    }
                }
            }

            let sample_arty_pos_and_aim = |count: usize| -> Vec<(Vec2, Vec2)> {
                let (raw_positions, raw_aims) = if let (Some(pos_poly), Some(aim_poly)) =
                    (custom_arty_poly.as_ref(), custom_arty_aim_poly.as_ref())
                {
                    (
                        sample_polyline_even_slots(pos_poly, count),
                        sample_polyline_even_slots(aim_poly, count),
                    )
                } else {
                    match formation {
                        PerimeterFormation::Line => (
                            front.sample_line_slots(
                                &cfg,
                                count,
                                frontline_light_count,
                                -desired_behind,
                            ),
                            front.sample_line_slots(
                                &cfg,
                                count,
                                frontline_light_count,
                                target_beyond,
                            ),
                        ),
                        PerimeterFormation::Arc => {
                            let fracs = sample_centered_arc_fractions(
                                front,
                                &front_sectors,
                                count,
                                -desired_behind,
                                arty_base_spacing,
                            );
                            (
                                sample_arc_at_fractions(
                                    front,
                                    &front_sectors,
                                    -desired_behind,
                                    &fracs,
                                ),
                                sample_arc_at_fractions(
                                    front,
                                    &front_sectors,
                                    target_beyond,
                                    &fracs,
                                ),
                            )
                        }
                        PerimeterFormation::Circle => (
                            sample_arc_length_slots_with_offset(
                                front,
                                &front_sectors,
                                front_is_closed,
                                count,
                                -desired_behind,
                            ),
                            sample_arc_length_slots_with_offset(
                                front,
                                &front_sectors,
                                front_is_closed,
                                count,
                                target_beyond,
                            ),
                        ),
                    }
                };
                raw_positions
                    .into_iter()
                    .zip(raw_aims)
                    .map(|(raw_p, raw_aim)| {
                        let clamped_p = clamp_to_map(raw_p, &cfg, 34.0);
                        let inward = clamped_p - (clamped_p - hub_pos).normalize_or_zero() * 32.0;
                        let pos_pt = clamp_to_map(
                            nav.nearest_clear_point(clamped_p, arty_r, Some(inward)),
                            &cfg,
                            34.0,
                        );
                        let aim_pt = clamp_to_map(raw_aim, &cfg, 24.0);
                        (pos_pt, aim_pt)
                    })
                    .collect()
            };

            if !frontline_artys.is_empty() {
                frontline_artys.sort_by_key(|(e, _)| e.index());
                let slots = sample_arty_pos_and_aim(frontline_artys.len());
                let mut used_slots = vec![false; slots.len()];
                for (e, pos) in frontline_artys {
                    let mut best_slot = 0usize;
                    let mut best_dist = f32::MAX;
                    for (si, &(sp, _)) in slots.iter().enumerate() {
                        if !used_slots[si] {
                            let d = pos.distance(sp);
                            if d < best_dist {
                                best_dist = d;
                                best_slot = si;
                            }
                        }
                    }
                    used_slots[best_slot] = true;
                    let (pos_pt, sector_aim) = slots[best_slot];
                    if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                        c.move_target = Some(pos_pt);
                        c.artillery_sector_target = Some(sector_aim);
                    }
                }
            }

            if !enroute_artys.is_empty() {
                if existing_fl_artys == 0 {
                    enroute_artys.sort_by_key(|(e, _, _)| e.index());
                    let slots = sample_arty_pos_and_aim(enroute_artys.len());
                    let mut used_slots = vec![false; slots.len()];
                    for (e, pos, _) in enroute_artys {
                        let mut best_slot = 0usize;
                        let mut best_dist = f32::MAX;
                        for (si, &(sp, _)) in slots.iter().enumerate() {
                            if !used_slots[si] {
                                let d = pos.distance(sp);
                                if d < best_dist {
                                    best_dist = d;
                                    best_slot = si;
                                }
                            }
                        }
                        used_slots[best_slot] = true;
                        let (pos_pt, sector_aim) = slots[best_slot];
                        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                            c.move_target = Some(pos_pt);
                            c.artillery_sector_target = Some(sector_aim);
                        }
                    }
                } else {
                    for (e, pos, approach_pt) in enroute_artys {
                        let clamped_p = clamp_to_map(approach_pt, &cfg, 34.0);
                        let pos_pt = clamp_to_map(
                            nav.nearest_clear_point(clamped_p, arty_r, Some(pos)),
                            &cfg,
                            34.0,
                        );
                        let aim_dir = if custom_poly.is_some() {
                            front.normalized_front_dir()
                        } else {
                            match formation {
                                PerimeterFormation::Line => front.normalized_front_dir(),
                                PerimeterFormation::Arc | PerimeterFormation::Circle => {
                                    (pos_pt - hub_pos).normalize_or_zero()
                                }
                            }
                        };
                        let sector_aim = clamp_to_map(
                            pos_pt + aim_dir * (desired_behind + target_beyond),
                            &cfg,
                            24.0,
                        );
                        if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(e) {
                            c.move_target = Some(pos_pt);
                            c.artillery_sector_target = Some(sector_aim);
                        }
                    }
                }
            }
        }
    }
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

/// Returns the primary contiguous run of valid (non-map-edge) sectors and whether it
/// forms a full 360-degree closed ring. Eliminates isolated rear-corner slivers.
pub fn primary_valid_arc(front: &FactionFrontline) -> (Vec<usize>, bool) {
    let n = front.sectors.len();
    if n == 0 {
        return (Vec::new(), false);
    }
    let valid: Vec<bool> = (0..n).map(|i| front.is_valid_sector(i)).collect();
    if valid.iter().all(|&v| v) {
        return ((0..n).collect(), true);
    }
    if valid.iter().all(|&v| !v) {
        return (Vec::new(), false);
    }

    // Start scanning right after an invalid sector so wrapped runs stay contiguous
    let first_invalid = valid.iter().position(|&v| !v).unwrap();
    let mut best_run: Vec<usize> = Vec::new();
    let mut best_arc_len = -1.0_f32;
    let mut cur_run: Vec<usize> = Vec::new();
    let mut cur_arc_len = 0.0_f32;

    for offset in 1..=n {
        let idx = (first_invalid + offset) % n;
        if valid[idx] {
            cur_run.push(idx);
            cur_arc_len += front.sectors[idx].radius;
        } else if !cur_run.is_empty() {
            if cur_arc_len > best_arc_len {
                best_arc_len = cur_arc_len;
                best_run = std::mem::take(&mut cur_run);
            } else {
                cur_run.clear();
            }
            cur_arc_len = 0.0;
        }
    }
    if !cur_run.is_empty() && cur_arc_len > best_arc_len {
        best_run = cur_run;
    }

    (best_run, false)
}

/// Evolves `PerimeterFormation::Line` along `front_dir` according to `front.stance`.
fn evolve_line_front(
    front: &mut FactionFrontline,
    my_armed_lights: &[(Vec2, bool, Option<Vec2>)],
    enemy_combat: &[Vec2],
    step_dt: f32,
    cfg: &GameConfig,
) {
    if !front.line_initialized {
        front.line_depth = front.current_forward_depth(cfg);
        front.line_initialized = true;
    }

    let frontline_count = my_armed_lights
        .iter()
        .filter(|&&(_, on_fl, _)| on_fl)
        .count();
    let (start_pt, end_pt, fwd) = front.line_endpoints(cfg, frontline_count);
    front.line_half_span = start_pt.distance(end_pt) * 0.5;
    let line_pts = [start_pt, end_pt];
    let occupied_on_line = my_armed_lights
        .iter()
        .filter(|&&(p, on_fl, move_target)| {
            dist_to_polyline(p, &line_pts, false) <= 200.0
                || (on_fl && move_target.is_some_and(|t| p.distance(t) <= 165.0))
        })
        .count();
    let line_enemies = enemy_combat
        .iter()
        .filter(|&&p| dist_to_polyline(p, &line_pts, false) <= 260.0)
        .count();

    let min_depth = cfg.territory.hub_initial_radius * 0.65;
    let max_depth = front.max_forward_depth();

    match front.stance {
        MovementStance::Hold => {
            if !front.hold_sector_line.is_empty() {
                let target_depth = front.target_depth_for_sector_line(&front.hold_sector_line, cfg);
                let move_step = cfg.territory.perimeter_expand_rate * 2.4 * step_dt;
                if front.line_depth < target_depth {
                    front.line_depth = (front.line_depth + move_step).min(target_depth);
                } else if front.line_depth > target_depth {
                    front.line_depth = (front.line_depth - move_step).max(target_depth);
                }
            }
        }
        MovementStance::Retreat => {
            let target_min = if !front.retreat_sector_line.is_empty() {
                front.target_depth_for_sector_line(&front.retreat_sector_line, cfg)
            } else {
                min_depth
            };
            let pull_step = cfg.territory.perimeter_expand_rate * 2.2 * step_dt;
            if front.line_depth > target_min {
                front.line_depth = (front.line_depth - pull_step).max(target_min);
            }
        }
        MovementStance::SlowAdvance => {
            if line_enemies >= 2
                && (line_enemies as f32)
                    >= (occupied_on_line.max(1) as f32) * cfg.territory.retreat_pressure_ratio
            {
                let back_step = cfg.territory.perimeter_expand_rate * 1.35 * step_dt;
                front.line_depth = (front.line_depth - back_step).max(min_depth);
            } else if front.slow_advance_timer <= 0.0
                && occupied_on_line >= 1
                && (line_enemies == 0 || occupied_on_line > line_enemies)
            {
                let prev = front.line_depth;
                front.line_depth =
                    (front.line_depth + cfg.territory.slow_advance_step_distance).min(max_depth);
                if front.line_depth > prev + 0.1 {
                    front.slow_advance_timer = cfg.territory.slow_advance_pause_secs;
                }
            }
        }
        MovementStance::RapidAdvance => {
            let any_near_line = my_armed_lights.iter().any(|&(p, on_fl, move_target)| {
                dist_to_polyline(p, &line_pts, false) <= 280.0
                    || (on_fl && move_target.is_some_and(|t| p.distance(t) <= 165.0))
            });
            if any_near_line {
                let advance_step = cfg.territory.perimeter_expand_rate * 2.4 * step_dt;
                front.line_depth = (front.line_depth + advance_step).min(max_depth);
            }
        }
    }

    // Keep forward sectors roughly aligned with line depth so AI anchor queries stay coherent
    for s in &mut front.sectors {
        let dir = Vec2::from_angle(s.angle);
        if dir.dot(fwd) > 0.15 {
            s.radius = front.line_depth.clamp(min_depth, s.max_map_radius);
        }
    }
}

/// Returns the total Euclidean length of a polyline (open or closed).
fn polyline_length(pts: &[Vec2], is_closed: bool) -> f32 {
    if pts.len() < 2 {
        return 0.0;
    }
    let seg_count = if is_closed { pts.len() } else { pts.len() - 1 };
    let mut total = 0.0_f32;
    for i in 0..seg_count {
        total += pts[i].distance(pts[(i + 1) % pts.len()]);
    }
    total
}

/// Minimum distance from `p` to any segment of a polyline (open or closed).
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

/// Adaptive slot spacing for `PerimeterFormation::Arc`: wider at small squad sizes so early
/// units cover a comfortable front without disconnecting territory, and progressively denser
/// as more frontline units arrive.
pub fn arc_slot_spacing(count: usize, base_spacing: f32) -> f32 {
    let extra = count.saturating_sub(1) as f32;
    let mult = 1.0 + 1.25 / (1.0 + extra / 10.0);
    base_spacing * mult
}

/// Builds `(pts, seg_lens, total_len, center_s)` for an open `Arc` sector run, where `center_s`
/// is the arc-length distance of the forward-most sector along `front.normalized_front_dir()`.
fn build_open_arc_geometry(
    front: &FactionFrontline,
    sectors: &[usize],
    radius_offset: f32,
) -> (Vec<Vec2>, Vec<f32>, f32, f32) {
    let pts: Vec<Vec2> = sectors
        .iter()
        .map(|&s| front.sector_point(s, radius_offset))
        .collect();
    if pts.len() < 2 {
        return (pts, Vec::new(), 0.0, 0.0);
    }
    let mut seg_lens = Vec::with_capacity(pts.len() - 1);
    let mut total_len = 0.0_f32;
    for i in 0..(pts.len() - 1) {
        let len = pts[i].distance(pts[i + 1]);
        seg_lens.push(len);
        total_len += len;
    }
    let fwd = front.normalized_front_dir();
    let center_idx = sectors
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| {
            let da = Vec2::from_angle(front.sectors[**a].angle).dot(fwd);
            let db = Vec2::from_angle(front.sectors[**b].angle).dot(fwd);
            da.total_cmp(&db)
        })
        .map(|(i, _)| i)
        .unwrap_or(sectors.len() / 2);
    let center_s: f32 = seg_lens[..center_idx].iter().sum();
    (pts, seg_lens, total_len, center_s)
}

/// Returns `(start_s, end_s, fills_full_arc)` for `count` slots growing outward from `center_s`.
fn centered_arc_span(
    total_len: f32,
    center_s: f32,
    count: usize,
    base_spacing: f32,
) -> (f32, f32, bool) {
    if total_len <= 0.001 || count <= 1 {
        return (center_s, center_s, false);
    }
    let spacing = arc_slot_spacing(count, base_spacing);
    let desired_span = (count - 1) as f32 * spacing;
    if desired_span >= total_len {
        (0.0, total_len, true)
    } else {
        let start_s = (center_s - desired_span * 0.5).clamp(0.0, total_len - desired_span);
        (start_s, start_s + desired_span, false)
    }
}

/// Returns the active centered sub-polyline along `sectors` occupied by `count` frontline units
/// (or `[center_pt]` when `count <= 1`), used to measure arrival and route en-route reinforcements.
fn centered_arc_sub_polyline(
    front: &FactionFrontline,
    sectors: &[usize],
    count: usize,
    radius_offset: f32,
    base_spacing: f32,
) -> Vec<Vec2> {
    if sectors.is_empty() {
        return Vec::new();
    }
    let (pts, seg_lens, total_len, center_s) =
        build_open_arc_geometry(front, sectors, radius_offset);
    if pts.len() == 1 || total_len <= 0.001 {
        return vec![pts[0]];
    }
    let (start_s, end_s, fills_full) = centered_arc_span(total_len, center_s, count, base_spacing);
    if fills_full {
        return pts;
    }
    if end_s - start_s <= 0.001 {
        return vec![sample_polyline_at(&pts, &seg_lens, false, center_s)];
    }
    let mut sub = Vec::with_capacity(pts.len() + 2);
    sub.push(sample_polyline_at(&pts, &seg_lens, false, start_s));
    let mut accum = 0.0_f32;
    for i in 0..seg_lens.len() {
        accum += seg_lens[i];
        if accum > start_s + 0.001 && accum < end_s - 0.001 {
            sub.push(pts[i + 1]);
        }
    }
    sub.push(sample_polyline_at(&pts, &seg_lens, false, end_s));
    sub
}

/// Computes normalized arc-length fractions in `[0.0, 1.0]` for `count` slots growing outward
/// from the forward center of `sectors` with adaptive spacing.
fn sample_centered_arc_fractions(
    front: &FactionFrontline,
    sectors: &[usize],
    count: usize,
    radius_offset: f32,
    base_spacing: f32,
) -> Vec<f32> {
    if count == 0 || sectors.is_empty() {
        return Vec::new();
    }
    let (pts, _seg_lens, total_len, center_s) =
        build_open_arc_geometry(front, sectors, radius_offset);
    if pts.len() == 1 || total_len <= 0.001 {
        return vec![0.5; count];
    }
    if count == 1 {
        return vec![(center_s / total_len).clamp(0.0, 1.0)];
    }
    let (start_s, end_s, fills_full) = centered_arc_span(total_len, center_s, count, base_spacing);
    if fills_full {
        (0..count)
            .map(|k| ((k as f32 + 0.5) / count as f32).clamp(0.0, 1.0))
            .collect()
    } else {
        (0..count)
            .map(|k| {
                let t = k as f32 / (count - 1) as f32;
                ((start_s + t * (end_s - start_s)) / total_len).clamp(0.0, 1.0)
            })
            .collect()
    }
}

/// Evaluates `sectors` at normalized arc-length fractions `fracs` in `[0.0, 1.0]`.
fn sample_arc_at_fractions(
    front: &FactionFrontline,
    sectors: &[usize],
    radius_offset: f32,
    fracs: &[f32],
) -> Vec<Vec2> {
    if fracs.is_empty() || sectors.is_empty() {
        return Vec::new();
    }
    if sectors.len() == 1 {
        let base = front.sector_point(sectors[0], radius_offset);
        if fracs.len() == 1 {
            return vec![base];
        }
        let radial = Vec2::from_angle(front.sectors[sectors[0]].angle);
        let tangent = Vec2::new(-radial.y, radial.x);
        let spacing = 42.0;
        let half = (fracs.len() - 1) as f32 * 0.5;
        return (0..fracs.len())
            .map(|k| base + tangent * ((k as f32 - half) * spacing))
            .collect();
    }
    let (pts, seg_lens, total_len, _) = build_open_arc_geometry(front, sectors, radius_offset);
    if total_len <= 0.001 {
        return vec![pts[0]; fracs.len()];
    }
    fracs
        .iter()
        .map(|&u| sample_polyline_at(&pts, &seg_lens, false, u.clamp(0.0, 1.0) * total_len))
        .collect()
}

/// Samples `count` slots for `PerimeterFormation::Arc`, growing symmetrically outward from the
/// forward center of `sectors` with wider spacing at small counts and denser packing at higher counts.
pub fn sample_centered_arc_slots(
    front: &FactionFrontline,
    sectors: &[usize],
    count: usize,
    base_spacing: f32,
) -> Vec<Vec2> {
    sample_centered_arc_slots_with_offset(front, sectors, count, 0.0, base_spacing)
}

/// Same as `sample_centered_arc_slots`, shifted radially by `radius_offset`.
pub fn sample_centered_arc_slots_with_offset(
    front: &FactionFrontline,
    sectors: &[usize],
    count: usize,
    radius_offset: f32,
    base_spacing: f32,
) -> Vec<Vec2> {
    if count == 0 || sectors.is_empty() {
        return Vec::new();
    }
    if sectors.len() == 1 {
        let base = front.sector_point(sectors[0], radius_offset);
        if count == 1 {
            return vec![base];
        }
        let radial = Vec2::from_angle(front.sectors[sectors[0]].angle);
        let tangent = Vec2::new(-radial.y, radial.x);
        let spacing = arc_slot_spacing(count, base_spacing);
        let half = (count - 1) as f32 * 0.5;
        return (0..count)
            .map(|k| base + tangent * ((k as f32 - half) * spacing))
            .collect();
    }
    let fracs = sample_centered_arc_fractions(front, sectors, count, radius_offset, base_spacing);
    sample_arc_at_fractions(front, sectors, radius_offset, &fracs)
}

/// Samples `count` evenly spaced points by true Euclidean arc length along `sectors`.
pub fn sample_arc_length_slots(
    front: &FactionFrontline,
    sectors: &[usize],
    is_closed_ring: bool,
    count: usize,
) -> Vec<Vec2> {
    sample_arc_length_slots_with_offset(front, sectors, is_closed_ring, count, 0.0)
}

/// Samples `count` evenly spaced points by true Euclidean arc length along `sectors`,
/// radially shifted by `radius_offset` (negative = behind perimeter, positive = ahead).
pub fn sample_arc_length_slots_with_offset(
    front: &FactionFrontline,
    sectors: &[usize],
    is_closed_ring: bool,
    count: usize,
    radius_offset: f32,
) -> Vec<Vec2> {
    if count == 0 || sectors.is_empty() {
        return Vec::new();
    }
    if sectors.len() == 1 {
        let base = front.sector_point(sectors[0], radius_offset);
        if count == 1 {
            return vec![base];
        }
        let radial = Vec2::from_angle(front.sectors[sectors[0]].angle);
        let tangent = Vec2::new(-radial.y, radial.x);
        let spacing = 42.0;
        let half = (count - 1) as f32 * 0.5;
        return (0..count)
            .map(|k| base + tangent * ((k as f32 - half) * spacing))
            .collect();
    }

    let pts: Vec<Vec2> = sectors
        .iter()
        .map(|&s| front.sector_point(s, radius_offset))
        .collect();
    let seg_count = if is_closed_ring {
        pts.len()
    } else {
        pts.len() - 1
    };

    let mut seg_lens: Vec<f32> = Vec::with_capacity(seg_count);
    let mut total_len = 0.0_f32;
    for i in 0..seg_count {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        let len = a.distance(b);
        seg_lens.push(len);
        total_len += len;
    }

    if total_len <= 0.001 {
        return vec![pts[0]; count];
    }

    let mut out = Vec::with_capacity(count);
    for k in 0..count {
        let target_d = ((k as f32 + 0.5) / count as f32) * total_len;
        let mut accum = 0.0_f32;
        let mut placed = *pts.last().unwrap();
        for i in 0..seg_count {
            let len = seg_lens[i];
            if accum + len >= target_d || i + 1 == seg_count {
                let local_t = if len > 0.001 {
                    ((target_d - accum) / len).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let a = pts[i];
                let b = pts[(i + 1) % pts.len()];
                placed = a.lerp(b, local_t);
                break;
            }
            accum += len;
        }
        out.push(placed);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn large_frontline_eliminates_rear_corners_and_distributes_slots_evenly() {
        let cfg = GameConfig::load_from_disk();
        let mut front = FactionFrontline::new();
        front.formation = PerimeterFormation::Circle;
        // Blue Hub on the left side, expanded past the left/top/bottom walls (map-size independent)
        let hub_pos = Vec2::new(-cfg.map.start_x_offset, 0.0);
        front.init(hub_pos, Faction::Blue, &cfg);
        let expand_r =
            (cfg.map.height * 0.7).max(cfg.map.width * 0.5 - cfg.map.start_x_offset + 250.0);
        for s in &mut front.sectors {
            s.radius = expand_r.min(s.max_map_radius);
        }

        let (arc, closed) = primary_valid_arc(&front);
        assert!(!closed);
        assert!(!arc.is_empty());
        // Every sector in the primary arc must face eastward (not trapped NW/SW rear corners)
        for &s_idx in &arc {
            let dir = Vec2::from_angle(front.sectors[s_idx].angle);
            assert!(
                dir.x > 0.0,
                "Primary frontline arc should not include rear-corner sector {} (dir={:?})",
                s_idx,
                dir
            );
        }

        // Sample 20 slots along the large-radius front -> no two slots may clump together
        let slots = sample_arc_length_slots(&front, &arc, closed, 20);
        assert_eq!(slots.len(), 20);
        for i in 0..slots.len() {
            for j in (i + 1)..slots.len() {
                assert!(
                    slots[i].distance(slots[j]) > 40.0,
                    "Slots {} and {} clumped together at {:?} / {:?}",
                    i,
                    j,
                    slots[i],
                    slots[j]
                );
            }
        }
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
                    if wx >= blue_hub.x && wx <= probe.x {
                        let idx = cy * cols + cx;
                        if ts.owners[idx].is_none() {
                            ts.owners[idx] = Some(Faction::Blue);
                        }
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
    fn frontline_holds_opposite_map_edge_without_retreating() {
        let cfg = GameConfig::load_from_disk();
        let mut app = make_territory_test_app();
        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        spawn_deployed_hub(&mut app, Faction::Blue, blue_hub, &cfg);
        app.update();

        // Push Blue's frontline all the way to every map edge (including the opposite east edge)
        {
            let mut ts = app.world_mut().resource_mut::<TerritoryState>();
            ts.blue_front.stance = MovementStance::SlowAdvance;
            for s in &mut ts.blue_front.sectors {
                s.radius = s.max_map_radius;
            }
        }

        // Spawn 15 Blue Light Combat drones (fewer than perimeter capacity -> surplus < 0!)
        // and zero enemies. Frontline must hold along the east edge rather than retreating!
        let mut drones = Vec::new();
        for i in 0..15 {
            let y = -900.0 + (i as f32) * 125.0;
            drones.push(spawn_ready_light_drone(
                &mut app,
                Faction::Blue,
                Vec2::new(cfg.map.width * 0.5 - 80.0, y),
                &cfg,
            ));
        }

        for _ in 0..30 {
            app.update();
        }

        let ts = app.world().resource::<TerritoryState>();
        let (arc, closed) = primary_valid_arc(&ts.blue_front);
        assert!(!closed);
        assert!(
            !arc.is_empty(),
            "Opposite-edge frontline arc must remain valid when reaching the far map border"
        );

        let min_hold_x = cfg.map.width * 0.5 - 240.0;
        for &s_idx in &arc {
            let s = &ts.blue_front.sectors[s_idx];
            assert!(
                s.radius >= s.max_map_radius - 1.0,
                "Opposite-edge sector {} retreated from {} to {}",
                s_idx,
                s.max_map_radius,
                s.radius
            );
            let pt = ts.blue_front.sector_point(s_idx, 0.0);
            assert!(
                pt.x >= min_hold_x,
                "Held sector {} point {:?} is not on the opposite east edge (expected x >= {})",
                s_idx,
                pt,
                min_hold_x
            );
        }

        for e in drones {
            let target = app
                .world()
                .get::<CombatUnit>(e)
                .unwrap()
                .move_target
                .expect("Light combat drone should hold an assigned east-edge position");
            assert!(
                target.x >= min_hold_x - 30.0,
                "Blue combat drone target {:?} retreated away from the east map edge!",
                target
            );
        }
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
    fn heavy_and_artillery_slots_never_clump_when_exceeding_sector_count() {
        let cfg = GameConfig::load_from_disk();
        let mut app = make_territory_test_app();
        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        spawn_deployed_hub(&mut app, Faction::Blue, blue_hub, &cfg);
        app.update();

        // Expand Blue's frontline to R = 2400 so only 5 front sectors remain valid (340..20 deg)
        {
            let mut ts = app.world_mut().resource_mut::<TerritoryState>();
            for s in &mut ts.blue_front.sectors {
                s.radius = 2400.0_f32.min(s.max_map_radius);
            }
        }

        // Spawn 10 Heavy Combat drones and 8 Artillery drones (more than the 5 front sectors!)
        let mut heavies = Vec::new();
        for i in 0..10 {
            let mut c = CombatUnit::new(
                DroneKind::HeavyCombat,
                cfg.drones.heavy_combat.storage_capacity,
            );
            c.ammo = c.max_ammo;
            c.ready_to_deploy = true;
            let e = app
                .world_mut()
                .spawn((
                    Faction::Blue,
                    Drone {
                        kind: DroneKind::HeavyCombat,
                    },
                    Transform::from_translation(Vec3::new(800.0, -700.0 + i as f32 * 150.0, 2.0)),
                    Health::new(cfg.drones.heavy_combat.max_health),
                    Fuel::new(cfg.drones.heavy_combat.max_power),
                    c,
                ))
                .id();
            heavies.push(e);
        }

        let mut artys = Vec::new();
        for i in 0..8 {
            let mut c =
                CombatUnit::new(DroneKind::Artillery, cfg.drones.artillery.storage_capacity);
            c.ammo = c.max_ammo;
            c.ready_to_deploy = true;
            let e = app
                .world_mut()
                .spawn((
                    Faction::Blue,
                    Drone {
                        kind: DroneKind::Artillery,
                    },
                    Transform::from_translation(Vec3::new(650.0, -700.0 + i as f32 * 190.0, 2.0)),
                    Health::new(cfg.drones.artillery.max_health),
                    Fuel::new(cfg.drones.artillery.max_power),
                    c,
                ))
                .id();
            artys.push(e);
        }

        app.update();

        let heavy_min_sep = cfg.drones.heavy_combat.body_radius * 2.5;
        let heavy_targets: Vec<Vec2> = heavies
            .iter()
            .map(|&e| {
                app.world()
                    .get::<CombatUnit>(e)
                    .unwrap()
                    .move_target
                    .unwrap()
            })
            .collect();
        for i in 0..heavy_targets.len() {
            for j in (i + 1)..heavy_targets.len() {
                assert!(
                    heavy_targets[i].distance(heavy_targets[j]) >= heavy_min_sep,
                    "Heavy Combat slots {} and {} clumped together: {:?} vs {:?}",
                    i,
                    j,
                    heavy_targets[i],
                    heavy_targets[j]
                );
            }
        }

        let arty_min_sep = cfg.drones.artillery.body_radius * 2.5;
        let arty_targets: Vec<Vec2> = artys
            .iter()
            .map(|&e| {
                app.world()
                    .get::<CombatUnit>(e)
                    .unwrap()
                    .move_target
                    .unwrap()
            })
            .collect();
        for i in 0..arty_targets.len() {
            for j in (i + 1)..arty_targets.len() {
                assert!(
                    arty_targets[i].distance(arty_targets[j]) >= arty_min_sep,
                    "Artillery slots {} and {} clumped together: {:?} vs {:?}",
                    i,
                    j,
                    arty_targets[i],
                    arty_targets[j]
                );
            }
        }
    }

    #[test]
    fn depleted_frontline_does_not_advance_until_actual_perimeter_occupancy_rebuilds() {
        let cfg = GameConfig::load_from_disk();
        let mut app = make_territory_test_app();
        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);
        spawn_deployed_hub(&mut app, Faction::Blue, blue_hub, &cfg);
        spawn_deployed_hub(&mut app, Faction::Red, red_hub, &cfg);
        app.update();

        // Set Blue's frontline to mid-map (r = 1600, capacity ~45) adjacent to Red territory
        {
            let mut ts = app.world_mut().resource_mut::<TerritoryState>();
            ts.blue_front.stance = MovementStance::SlowAdvance;
            for s in &mut ts.blue_front.sectors {
                s.radius = 1600.0_f32.min(s.max_map_radius);
            }
            // Mark cells just east of sector 0 as Red territory so sector 0 is `contested`
            let cols = ts.cols;
            let rows = ts.rows;
            let cell = ts.cell_size;
            let hw = ts.map_width * 0.5;
            for cy in 0..rows {
                for cx in 0..cols {
                    let wx = (cx as f32 + 0.5) * cell - hw;
                    if wx > 200.0 {
                        ts.owners[cy * cols + cx] = Some(Faction::Red);
                    }
                }
            }
        }

        // Only 2 armed Blue drones on the perimeter near sector 0 (massively depleted front!)
        let front_pt = Vec2::new(blue_hub.x + 1600.0, 0.0);
        spawn_ready_light_drone(
            &mut app,
            Faction::Blue,
            front_pt + Vec2::new(0.0, -25.0),
            &cfg,
        );
        spawn_ready_light_drone(
            &mut app,
            Faction::Blue,
            front_pt + Vec2::new(0.0, 25.0),
            &cfg,
        );

        // Plus 10 out-of-ammo Blue drones on the perimeter (must NOT count as advancing surplus!)
        for i in 0..10 {
            let mut c = CombatUnit::new(
                DroneKind::LightCombat,
                cfg.drones.light_combat.storage_capacity,
            );
            c.ammo = 0.0;
            c.ready_to_deploy = true;
            app.world_mut().spawn((
                Faction::Blue,
                Drone {
                    kind: DroneKind::LightCombat,
                },
                Transform::from_translation(Vec3::new(front_pt.x, -400.0 + i as f32 * 80.0, 2.0)),
                Health::new(cfg.drones.light_combat.max_health),
                Power::new(cfg.drones.light_combat.max_power),
                c,
            ));
        }

        // Plus 50 freshly-spawned armed Blue drones back at the Hub (1500 units behind the front:
        // must NOT count as occupying the perimeter until they actually arrive!)
        for i in 0..50 {
            spawn_ready_light_drone(
                &mut app,
                Faction::Blue,
                blue_hub + Vec2::new(60.0 + (i % 5) as f32 * 20.0, -100.0 + (i / 5) as f32 * 20.0),
                &cfg,
            );
        }

        let initial_r0 = app.world().resource::<TerritoryState>().blue_front.sectors[0].radius;
        for _ in 0..20 {
            app.update();
        }
        let after_r0 = app.world().resource::<TerritoryState>().blue_front.sectors[0].radius;
        assert!(
            after_r0 <= initial_r0 + 1.0,
            "Depleted frontline advanced aggressively from {:.1} to {:.1} without perimeter occupancy!",
            initial_r0,
            after_r0
        );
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
    fn arc_formation_places_half_circle_facing_enemy_base() {
        let cfg = GameConfig::load_from_disk();
        let mut front = FactionFrontline::new();
        let hub_pos = Vec2::new(-cfg.map.start_x_offset, 0.0);
        front.init(hub_pos, Faction::Blue, &cfg);

        // Default formation is Arc (open 180-degree half-circle facing +X toward enemy) and default stance is Hold
        assert_eq!(front.formation, PerimeterFormation::Arc);
        assert_eq!(front.stance, MovementStance::Hold);
        let (arc_sectors, arc_closed) = primary_valid_arc(&front);
        assert!(!arc_closed);
        assert_eq!(arc_sectors.len(), NUM_SECTORS / 2 + 1);
        for &s_idx in &arc_sectors {
            let dir = Vec2::from_angle(front.sectors[s_idx].angle);
            assert!(
                dir.x >= -0.01,
                "Arc formation sector {} should face toward enemy (+X), got dir={:?}",
                s_idx,
                dir
            );
        }

        // All sampled slots must lie on or to the right of the Hub
        let slots = sample_arc_length_slots(&front, &arc_sectors, arc_closed, 12);
        assert_eq!(slots.len(), 12);
        for pt in slots {
            assert!(
                pt.x >= hub_pos.x - 1.0,
                "Arc formation slot {:?} should be in front of Hub {:?}",
                pt,
                hub_pos
            );
        }

        // Switching to Circle produces a full 360-degree closed ring when inside map bounds
        front.set_formation(PerimeterFormation::Circle, &cfg);
        let (circle_arc, circle_closed) = primary_valid_arc(&front);
        assert!(circle_closed);
        assert_eq!(circle_arc.len(), NUM_SECTORS);
    }

    #[test]
    fn line_formation_aligns_perpendicular_to_movement_axis() {
        let cfg = GameConfig::load_from_disk();
        let mut front = FactionFrontline::new();
        let hub_pos = Vec2::new(-cfg.map.start_x_offset, 0.0);
        front.init(hub_pos, Faction::Blue, &cfg);
        // Test a diagonal axis of movement to verify strict perpendicularity!
        front.front_dir = Vec2::new(2.0, 1.0).normalize();
        front.set_formation(PerimeterFormation::Line, &cfg);

        let slots = front.sample_line_slots(&cfg, 9, 9, 0.0);
        assert_eq!(slots.len(), 9);
        let fwd = front.normalized_front_dir();
        let span_vec = slots[8] - slots[0];
        assert!(
            span_vec.length() > 150.0,
            "Line formation should span laterally across multiple drones, got {:.1}",
            span_vec.length()
        );
        // Every slot must lie at the same forward projection (perpendicular to `fwd`)
        let base_proj = (slots[0] - hub_pos).dot(fwd);
        for (i, pt) in slots.iter().enumerate() {
            let proj = (*pt - hub_pos).dot(fwd);
            assert!(
                (proj - base_proj).abs() < 1.0,
                "Line slot {} deviated from perpendicular plane: proj={:.2} vs {:.2}",
                i,
                proj,
                base_proj
            );
        }
        assert!(
            span_vec.normalize().dot(fwd).abs() < 0.01,
            "Line axis {:?} must be perpendicular to movement axis {:?}",
            span_vec.normalize(),
            fwd
        );

        // Heavy Combat slots sit behind the line along `-fwd`
        let heavy_slots = front.sample_line_slots(&cfg, 4, 9, -cfg.territory.heavy_offset_behind);
        assert_eq!(heavy_slots.len(), 4);
        for hp in heavy_slots {
            let proj = (hp - hub_pos).dot(fwd);
            assert!(
                proj < base_proj - 50.0,
                "Heavy slot {:?} should be behind light line (proj {:.1} vs {:.1})",
                hp,
                proj,
                base_proj
            );
        }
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

        // Spawn 16 armed Blue Light Combat drones along the front
        let mut drones = Vec::new();
        for i in 0..16 {
            let y = -300.0 + (i as f32 / 15.0) * 600.0;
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

        // 1. Default stance is Hold -> frontline does not move
        let r_start = app.world().resource::<TerritoryState>().blue_front.sectors[0].radius;
        assert_eq!(
            app.world().resource::<TerritoryState>().blue_front.stance,
            MovementStance::Hold
        );
        step_and_follow(&mut app, &drones, 15);
        let r_after_hold = app.world().resource::<TerritoryState>().blue_front.sectors[0].radius;
        assert!(
            (r_after_hold - r_start).abs() < 1.0,
            "Hold stance should keep perimeter radius fixed ({:.1} vs {:.1})",
            r_start,
            r_after_hold
        );

        // 2. SlowAdvance -> advances steadily
        app.world_mut()
            .resource_mut::<TerritoryState>()
            .blue_front
            .stance = MovementStance::SlowAdvance;
        step_and_follow(&mut app, &drones, 15);
        let r_after_slow = app.world().resource::<TerritoryState>().blue_front.sectors[0].radius;
        let slow_gain = r_after_slow - r_after_hold;
        assert!(
            slow_gain > 20.0,
            "SlowAdvance should advance the perimeter (gain={:.1})",
            slow_gain
        );

        // 3. RapidAdvance -> advances significantly faster than SlowAdvance
        app.world_mut()
            .resource_mut::<TerritoryState>()
            .blue_front
            .stance = MovementStance::RapidAdvance;
        step_and_follow(&mut app, &drones, 15);
        let r_after_rapid = app.world().resource::<TerritoryState>().blue_front.sectors[0].radius;
        let rapid_gain = r_after_rapid - r_after_slow;
        assert!(
            rapid_gain > slow_gain * 1.15,
            "RapidAdvance (gain={:.1}) should advance faster than SlowAdvance (gain={:.1})",
            rapid_gain,
            slow_gain
        );

        // 4. Retreat -> pulls the perimeter back toward the Hub
        app.world_mut()
            .resource_mut::<TerritoryState>()
            .blue_front
            .stance = MovementStance::Retreat;
        step_and_follow(&mut app, &drones, 15);
        let r_after_retreat = app.world().resource::<TerritoryState>().blue_front.sectors[0].radius;
        assert!(
            r_after_retreat < r_after_rapid - 40.0,
            "Retreat stance should pull perimeter back ({:.1} -> {:.1})",
            r_after_rapid,
            r_after_retreat
        );
    }

    #[test]
    fn slow_advance_works_on_arc_formation_with_small_army_and_after_expansion() {
        let cfg = GameConfig::load_from_disk();
        let mut app = make_territory_test_app();
        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);
        spawn_deployed_hub(&mut app, Faction::Blue, blue_hub, &cfg);
        spawn_deployed_hub(&mut app, Faction::Red, red_hub, &cfg);
        app.update();

        // Spawn only 3 armed Light Combat drones on the default Arc formation (far below 35% of
        // initial arc capacity ~17.5 drones) — SlowAdvance must still advance steadily!
        let mut drones = Vec::new();
        for i in 0..3 {
            let y = -120.0 + i as f32 * 120.0;
            drones.push(spawn_ready_light_drone(
                &mut app,
                Faction::Blue,
                Vec2::new(blue_hub.x + cfg.territory.hub_initial_radius, y),
                &cfg,
            ));
        }

        {
            let mut ts = app.world_mut().resource_mut::<TerritoryState>();
            assert_eq!(ts.blue_front.formation, PerimeterFormation::Arc);
            ts.blue_front.stance = MovementStance::SlowAdvance;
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

        // Run past one full pause cycle so two discrete SlowAdvance bounds occur
        let two_bound_ticks = ((cfg.territory.slow_advance_pause_secs + 2.0)
            / cfg.territory.update_interval)
            .ceil() as usize;
        let r0_start = app.world().resource::<TerritoryState>().blue_front.sectors[0].radius;
        step_and_follow(&mut app, &drones, 1);
        let r0_after_first = app.world().resource::<TerritoryState>().blue_front.sectors[0].radius;
        assert!(
            r0_after_first > r0_start + 30.0,
            "Small 3-drone Arc should take an immediate SlowAdvance step ({:.1} -> {:.1})",
            r0_start,
            r0_after_first
        );

        // During the pause window, SlowAdvance must hold steady rather than advancing again
        let mid_pause_ticks = ((cfg.territory.slow_advance_pause_secs * 0.5)
            / cfg.territory.update_interval) as usize;
        step_and_follow(&mut app, &drones, mid_pause_ticks);
        let r0_during_pause = app.world().resource::<TerritoryState>().blue_front.sectors[0].radius;
        assert!(
            r0_during_pause <= r0_after_first + 0.5
                && (r0_during_pause - r0_after_first).abs() < 6.0,
            "SlowAdvance should pause between steps ({:.1} -> {:.1} during pause)",
            r0_after_first,
            r0_during_pause
        );

        // After the pause expires, SlowAdvance takes its next bound
        step_and_follow(&mut app, &drones, two_bound_ticks - mid_pause_ticks);
        let r0_mid = app.world().resource::<TerritoryState>().blue_front.sectors[0].radius;
        assert!(
            r0_mid > r0_after_first + 30.0,
            "Small 3-drone Arc should take a second SlowAdvance step after pause ({:.1} -> {:.1})",
            r0_after_first,
            r0_mid
        );

        // Even after expanding to r = 900 (where 3 drones is < 6% of arc capacity), SlowAdvance
        // must keep advancing after each pause rather than stalling mid-map.
        {
            let mut ts = app.world_mut().resource_mut::<TerritoryState>();
            for s in &mut ts.blue_front.sectors {
                s.radius = 900.0_f32.min(s.max_map_radius);
            }
            ts.blue_front.slow_advance_timer = 0.0;
        }
        for (i, &e) in drones.iter().enumerate() {
            let angle = -0.5 + i as f32 * 0.5;
            let p = blue_hub + Vec2::from_angle(angle) * 900.0;
            app.world_mut().get_mut::<Transform>(e).unwrap().translation = p.extend(2.0);
        }
        step_and_follow(&mut app, &drones, two_bound_ticks);
        let r0_far = app.world().resource::<TerritoryState>().blue_front.sectors[0].radius;
        assert!(
            r0_far > 900.0 + 70.0,
            "Expanded Arc should keep advancing in SlowAdvance without stalling (900.0 -> {:.1})",
            r0_far
        );

        // Verify Line formation uses the same step-and-pause SlowAdvance cadence
        {
            let mut ts = app.world_mut().resource_mut::<TerritoryState>();
            ts.blue_front.set_formation(PerimeterFormation::Line, &cfg);
            ts.blue_front.line_depth = 900.0;
            ts.blue_front.line_initialized = true;
            ts.blue_front.slow_advance_timer = 0.0;
        }
        for (i, &e) in drones.iter().enumerate() {
            let y = -60.0 + i as f32 * 60.0;
            app.world_mut().get_mut::<Transform>(e).unwrap().translation =
                Vec3::new(blue_hub.x + 900.0, y, 2.0);
        }
        step_and_follow(&mut app, &drones, 1);
        let line_after_step = app
            .world()
            .resource::<TerritoryState>()
            .blue_front
            .line_depth;
        assert!(
            (line_after_step - (900.0 + cfg.territory.slow_advance_step_distance)).abs() < 0.5,
            "Line SlowAdvance should advance by slow_advance_step_distance ({:.1})",
            line_after_step
        );
        step_and_follow(&mut app, &drones, mid_pause_ticks);
        let line_during_pause = app
            .world()
            .resource::<TerritoryState>()
            .blue_front
            .line_depth;
        assert!(
            (line_during_pause - line_after_step).abs() < 0.01,
            "Line SlowAdvance must hold steady during pause ({:.1} -> {:.1})",
            line_after_step,
            line_during_pause
        );
        step_and_follow(&mut app, &drones, two_bound_ticks - mid_pause_ticks);
        let line_after_second = app
            .world()
            .resource::<TerritoryState>()
            .blue_front
            .line_depth;
        assert!(
            line_after_second > line_after_step + cfg.territory.slow_advance_step_distance * 0.9,
            "Line SlowAdvance should take its second step once the pause finishes ({:.1} -> {:.1})",
            line_after_step,
            line_after_second
        );
    }

    #[test]
    fn switching_from_line_to_arc_never_claims_territory_without_drone_capture() {
        let cfg = GameConfig::load_from_disk();
        let mut app = make_territory_test_app();
        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);
        spawn_deployed_hub(&mut app, Faction::Blue, blue_hub, &cfg);
        spawn_deployed_hub(&mut app, Faction::Red, red_hub, &cfg);
        app.update();

        // Advance Blue in Line formation straight east to depth = 1600 with drones only along y=0
        {
            let mut ts = app.world_mut().resource_mut::<TerritoryState>();
            ts.blue_front.set_formation(PerimeterFormation::Line, &cfg);
            ts.blue_front.stance = MovementStance::Hold;
            ts.blue_front.line_depth = 1600.0;
            ts.blue_front.line_initialized = true;
        }
        spawn_ready_light_drone(
            &mut app,
            Faction::Blue,
            Vec2::new(blue_hub.x + 1600.0, 0.0),
            &cfg,
        );
        app.update();

        let blue_cells_before: usize = app
            .world()
            .resource::<TerritoryState>()
            .owners
            .iter()
            .filter(|&&o| o == Some(Faction::Blue))
            .count();

        // Flank point well north of the narrow Line corridor (inside r=1600 arc, untouched by drones)
        let untouched_flank = Vec2::new(blue_hub.x + 700.0, 900.0);
        assert_eq!(
            app.world()
                .resource::<TerritoryState>()
                .owner_at(untouched_flank),
            None
        );

        // Switch Line -> Arc (and later -> Circle) WITHOUT moving the drone!
        app.world_mut()
            .resource_mut::<TerritoryState>()
            .blue_front
            .set_formation(PerimeterFormation::Arc, &cfg);
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(
            app.world()
                .resource::<TerritoryState>()
                .owner_at(untouched_flank),
            None,
            "Switching from Line to Arc must NEVER paint territory where no drone moved!"
        );
        let blue_cells_after_arc: usize = app
            .world()
            .resource::<TerritoryState>()
            .owners
            .iter()
            .filter(|&&o| o == Some(Faction::Blue))
            .count();
        assert_eq!(
            blue_cells_after_arc, blue_cells_before,
            "Switching Line -> Arc without drone movement must not increase owned territory cells"
        );

        app.world_mut()
            .resource_mut::<TerritoryState>()
            .blue_front
            .set_formation(PerimeterFormation::Circle, &cfg);
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(
            app.world()
                .resource::<TerritoryState>()
                .owner_at(untouched_flank),
            None,
            "Switching to Circle must also never claim territory without drone capture!"
        );
    }

    #[test]
    fn arc_formation_grows_from_center_outward_and_tightens_density_with_more_units() {
        let cfg = GameConfig::load_from_disk();
        let mut front = FactionFrontline::new();
        let hub_pos = Vec2::new(-cfg.map.start_x_offset, 0.0);
        front.init(hub_pos, Faction::Blue, &cfg);
        assert_eq!(front.formation, PerimeterFormation::Arc);

        // Expand Arc to R = 900 so the full 180-degree semicircle is ~2827 units long
        for s in &mut front.sectors {
            s.radius = 900.0_f32.min(s.max_map_radius);
        }
        let (arc_sectors, arc_closed) = primary_valid_arc(&front);
        assert!(!arc_closed);
        let base_spacing = cfg.territory.light_perimeter_spacing;

        // 1 unit sits dead center facing +X (y ≈ 0)
        let s1 = sample_centered_arc_slots(&front, &arc_sectors, 1, base_spacing);
        assert_eq!(s1.len(), 1);
        assert!(
            s1[0].y.abs() < 1.0 && (s1[0].x - (hub_pos.x + 900.0)).abs() < 5.0,
            "Single Arc unit should hold forward center, got {:?}",
            s1[0]
        );

        // 2 units symmetrically straddle the center rather than stretching to the ±90° wings
        let s2 = sample_centered_arc_slots(&front, &arc_sectors, 2, base_spacing);
        assert_eq!(s2.len(), 2);
        assert!(
            (s2[0].y + s2[1].y).abs() < 1.5,
            "2-unit Arc should straddle center symmetrically: {:?}",
            s2
        );
        let span2 = s2[0].distance(s2[1]);
        assert!(
            span2 > base_spacing * 1.5 && span2 < cfg.territory.light_drone_exertion_radius * 1.5,
            "2-unit Arc should be comfortably spaced yet compact around center, got span={:.1}",
            span2
        );

        // 3 units place middle slot back on center and grow outward symmetrically
        let s3 = sample_centered_arc_slots(&front, &arc_sectors, 3, base_spacing);
        assert_eq!(s3.len(), 3);
        assert!(
            s3[1].y.abs() < 1.5,
            "Middle slot of 3-unit Arc should sit on forward center, got {:?}",
            s3[1]
        );

        let arc_span =
            |pts: &[Vec2]| -> f32 { pts.windows(2).map(|w| w[0].distance(w[1])).sum::<f32>() };
        let avg_gap = |pts: &[Vec2]| -> f32 { arc_span(pts) / (pts.len() - 1).max(1) as f32 };

        let s4 = sample_centered_arc_slots(&front, &arc_sectors, 4, base_spacing);
        let s8 = sample_centered_arc_slots(&front, &arc_sectors, 8, base_spacing);
        let s25 = sample_centered_arc_slots(&front, &arc_sectors, 25, base_spacing);

        // Arc span grows strictly outward as units are added
        assert!(arc_span(&s2) < arc_span(&s3));
        assert!(arc_span(&s3) < arc_span(&s4));
        assert!(arc_span(&s4) < arc_span(&s8));
        assert!(arc_span(&s8) < arc_span(&s25));

        // Lower unit counts are more spaced out; higher unit counts pack denser
        let gap3 = avg_gap(&s3);
        let gap8 = avg_gap(&s8);
        let gap25 = avg_gap(&s25);
        assert!(
            gap3 > gap8 && gap8 > gap25,
            "Arc spacing should tighten as unit count grows: gap3={:.1}, gap8={:.1}, gap25={:.1}",
            gap3,
            gap8,
            gap25
        );
    }

    #[test]
    fn formations_only_adjust_when_new_units_reach_frontline() {
        let cfg = GameConfig::load_from_disk();

        for formation in [
            PerimeterFormation::Arc,
            PerimeterFormation::Line,
            PerimeterFormation::Circle,
        ] {
            let mut app = make_territory_test_app();
            let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
            let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);
            spawn_deployed_hub(&mut app, Faction::Blue, blue_hub, &cfg);
            spawn_deployed_hub(&mut app, Faction::Red, red_hub, &cfg);
            app.update();

            // Expand frontline to R = 900 so Hub spawn is far behind the frontline (> FRONTLINE_JOIN_DIST)
            {
                let mut ts = app.world_mut().resource_mut::<TerritoryState>();
                for s in &mut ts.blue_front.sectors {
                    s.radius = 900.0_f32.min(s.max_map_radius);
                }
                ts.blue_front.set_formation(formation, &cfg);
                ts.blue_front.line_depth = 900.0;
                ts.blue_front.line_initialized = true;
                ts.blue_front.stance = MovementStance::Hold;
            }

            // Spawn 3 Light Combat drones directly at the frontline center and 2 Heavies behind them
            let mut fl_lights = Vec::new();
            for dy in [-60.0_f32, 0.0, 60.0] {
                fl_lights.push(spawn_ready_light_drone(
                    &mut app,
                    Faction::Blue,
                    Vec2::new(blue_hub.x + 900.0, dy),
                    &cfg,
                ));
            }
            let mut fl_heavies = Vec::new();
            for dy in [-40.0_f32, 40.0] {
                let mut c = CombatUnit::new(
                    DroneKind::HeavyCombat,
                    cfg.drones.heavy_combat.storage_capacity,
                );
                c.ammo = c.max_ammo;
                c.ready_to_deploy = true;
                let e = app
                    .world_mut()
                    .spawn((
                        Faction::Blue,
                        Drone {
                            kind: DroneKind::HeavyCombat,
                        },
                        Transform::from_translation(Vec3::new(
                            blue_hub.x + 900.0 - cfg.territory.heavy_offset_behind,
                            dy,
                            2.0,
                        )),
                        Health::new(cfg.drones.heavy_combat.max_health),
                        Fuel::new(cfg.drones.heavy_combat.max_power),
                        c,
                    ))
                    .id();
                fl_heavies.push(e);
            }

            // Establish initial frontline occupancy & move targets
            app.update();
            for &e in &fl_lights {
                assert!(
                    app.world().get::<CombatUnit>(e).unwrap().on_frontline,
                    "{:?}: initial frontline light should be marked on_frontline",
                    formation
                );
            }
            for &e in &fl_heavies {
                assert!(
                    app.world().get::<CombatUnit>(e).unwrap().on_frontline,
                    "{:?}: initial frontline heavy should be marked on_frontline",
                    formation
                );
            }
            let baseline_light_targets: Vec<Vec2> = fl_lights
                .iter()
                .map(|&e| {
                    app.world()
                        .get::<CombatUnit>(e)
                        .unwrap()
                        .move_target
                        .unwrap()
                })
                .collect();
            let baseline_heavy_targets: Vec<Vec2> = fl_heavies
                .iter()
                .map(|&e| {
                    app.world()
                        .get::<CombatUnit>(e)
                        .unwrap()
                        .move_target
                        .unwrap()
                })
                .collect();

            // Spawn 2 new armed Light drones and 1 new armed Heavy back near the Hub (en-route)
            let new_light_1 = spawn_ready_light_drone(
                &mut app,
                Faction::Blue,
                blue_hub + Vec2::new(85.0, -25.0),
                &cfg,
            );
            let new_light_2 = spawn_ready_light_drone(
                &mut app,
                Faction::Blue,
                blue_hub + Vec2::new(85.0, 25.0),
                &cfg,
            );
            let mut hc = CombatUnit::new(
                DroneKind::HeavyCombat,
                cfg.drones.heavy_combat.storage_capacity,
            );
            hc.ammo = hc.max_ammo;
            hc.ready_to_deploy = true;
            let new_heavy = app
                .world_mut()
                .spawn((
                    Faction::Blue,
                    Drone {
                        kind: DroneKind::HeavyCombat,
                    },
                    Transform::from_translation((blue_hub + Vec2::new(85.0, 0.0)).extend(2.0)),
                    Health::new(cfg.drones.heavy_combat.max_health),
                    Fuel::new(cfg.drones.heavy_combat.max_power),
                    hc,
                ))
                .id();

            for _ in 0..4 {
                app.update();
            }

            // New units far behind the front must remain en-route (`!on_frontline`) with targets toward the front
            for &ne in &[new_light_1, new_light_2, new_heavy] {
                let c = app.world().get::<CombatUnit>(ne).unwrap();
                assert!(
                    !c.on_frontline,
                    "{:?}: newly created unit near Hub must NOT be on_frontline yet",
                    formation
                );
                assert!(
                    c.move_target.is_some(),
                    "{:?}: en-route unit should receive a march target toward the frontline",
                    formation
                );
            }

            // Existing frontline units MUST NOT shift while newcomers are still en-route
            for (i, &e) in fl_lights.iter().enumerate() {
                let cur = app
                    .world()
                    .get::<CombatUnit>(e)
                    .unwrap()
                    .move_target
                    .unwrap();
                assert!(
                    cur.distance(baseline_light_targets[i]) < 0.01,
                    "{:?}: frontline light {} shifted prematurely from {:?} to {:?} while reinforcements were still en-route",
                    formation,
                    i,
                    baseline_light_targets[i],
                    cur
                );
            }
            for (i, &e) in fl_heavies.iter().enumerate() {
                let cur = app
                    .world()
                    .get::<CombatUnit>(e)
                    .unwrap()
                    .move_target
                    .unwrap();
                assert!(
                    cur.distance(baseline_heavy_targets[i]) < 0.01,
                    "{:?}: frontline heavy {} shifted prematurely from {:?} to {:?} while reinforcement was still en-route",
                    formation,
                    i,
                    baseline_heavy_targets[i],
                    cur
                );
            }

            // Once a newcomer physically reaches the frontline (within FRONTLINE_JOIN_DIST),
            // it joins and the formation adjusts to accommodate it!
            app.world_mut()
                .get_mut::<Transform>(new_light_1)
                .unwrap()
                .translation = Vec3::new(blue_hub.x + 900.0 - 40.0, 0.0, 2.0);
            app.world_mut()
                .get_mut::<Transform>(new_heavy)
                .unwrap()
                .translation = Vec3::new(
                blue_hub.x + 900.0 - cfg.territory.heavy_offset_behind - 30.0,
                0.0,
                2.0,
            );
            app.update();

            assert!(
                app.world()
                    .get::<CombatUnit>(new_light_1)
                    .unwrap()
                    .on_frontline,
                "{:?}: arrived light drone should flip on_frontline=true",
                formation
            );
            assert!(
                !app.world()
                    .get::<CombatUnit>(new_light_2)
                    .unwrap()
                    .on_frontline,
                "{:?}: still-distant light drone should remain on_frontline=false",
                formation
            );
            assert!(
                app.world()
                    .get::<CombatUnit>(new_heavy)
                    .unwrap()
                    .on_frontline,
                "{:?}: arrived heavy drone should flip on_frontline=true",
                formation
            );

            let adjusted_light_shift = fl_lights
                .iter()
                .enumerate()
                .map(|(i, &e)| {
                    app.world()
                        .get::<CombatUnit>(e)
                        .unwrap()
                        .move_target
                        .unwrap()
                        .distance(baseline_light_targets[i])
                })
                .fold(0.0_f32, f32::max);
            assert!(
                adjusted_light_shift > 5.0,
                "{:?}: existing frontline lights should adjust once the newcomer arrives (max shift={:.2})",
                formation,
                adjusted_light_shift
            );
        }
    }

    #[test]
    fn drawn_hold_and_retreat_sector_lines_enforce_contiguity_no_diagonals_and_govern_movement() {
        let cfg = GameConfig::load_from_disk();
        let blue_hub = Vec2::new(-4000.0, 0.0);
        let (hub_col, hub_row) = sector_cell_for_pos(blue_hub, &cfg);
        let hold_col = hub_col + 5;
        let retreat_col = hub_col + 2;

        // 1. Contiguity & no-diagonal checks
        let valid_hold = vec![
            (hold_col, hub_row.saturating_sub(1)),
            (hold_col, hub_row),
            (hold_col + 1, hub_row),
            (hold_col + 1, hub_row + 1),
        ];
        assert!(is_contiguous_sector_line(&valid_hold, &cfg));
        assert!(
            !is_contiguous_sector_line(&[(hold_col, hub_row), (hold_col + 1, hub_row + 1)], &cfg),
            "Diagonal sector jump must be rejected"
        );
        assert!(
            !is_contiguous_sector_line(&[(hold_col, hub_row), (hold_col + 2, hub_row)], &cfg),
            "Gapped sector line must be rejected"
        );
        assert!(
            !is_contiguous_sector_line(
                &[
                    (hold_col, hub_row),
                    (hold_col + 1, hub_row),
                    (hold_col, hub_row)
                ],
                &cfg
            ),
            "Duplicate sectors must be rejected"
        );

        // Orthogonal draft extension bridges diagonal jumps with strictly 4-connected steps and supports backtracking
        let mut draft = vec![(hold_col, hub_row)];
        extend_sector_draft_orthogonally(&mut draft, (hold_col + 2, hub_row + 2), &cfg, |_| true);
        assert!(
            is_contiguous_sector_line(&draft, &cfg),
            "Extended draft must be strictly 4-connected with no diagonals: {draft:?}"
        );
        assert_eq!(*draft.last().unwrap(), (hold_col + 2, hub_row + 2));
        extend_sector_draft_orthogonally(&mut draft, (hold_col, hub_row), &cfg, |_| true);
        assert_eq!(
            draft,
            vec![(hold_col, hub_row)],
            "Dragging back onto earlier sector must backtrack draft"
        );

        // 2. Validation rules for Retreat line relative to Hub and Hold
        let valid_retreat = vec![
            (retreat_col, hub_row.saturating_sub(1)),
            (retreat_col, hub_row),
            (retreat_col, hub_row + 1),
        ];
        let mut front = FactionFrontline::new();
        front.init(blue_hub, Faction::Blue, &cfg);
        assert!(
            !front.set_retreat_sector_line(valid_retreat.clone(), None, &cfg),
            "Retreat line cannot be set before Hold line is set"
        );
        assert!(front.set_hold_sector_line(valid_hold.clone(), None, &cfg));
        assert!(
            !front.set_retreat_sector_line(vec![(hold_col, hub_row)], None, &cfg),
            "Retreat line cannot overlap Hold line"
        );
        assert!(
            !front.set_retreat_sector_line(vec![(hold_col + 2, hub_row)], None, &cfg),
            "Retreat line cannot be ahead of Hold line"
        );
        assert!(
            !front.set_retreat_sector_line(vec![(0, hub_row)], None, &cfg),
            "Retreat line cannot be behind the Hub"
        );
        assert!(
            !front.set_retreat_sector_line(
                vec![(retreat_col, hub_row), (retreat_col + 1, hub_row + 1)],
                None,
                &cfg
            ),
            "Diagonal Retreat line must be rejected"
        );
        assert!(
            front.set_retreat_sector_line(valid_retreat.clone(), None, &cfg),
            "Contiguous Retreat line strictly between Hub and Hold must be accepted"
        );

        // Moving Hold onto existing Retreat line invalidates Retreat
        assert!(front.set_hold_sector_line(valid_retreat.clone(), None, &cfg));
        assert!(
            !front.has_retreat_sector_line(),
            "Moving Hold onto existing Retreat line must clear Retreat"
        );

        // 3. End-to-end frontline evolution & unit slot placement along drawn lines
        for formation in [PerimeterFormation::Line, PerimeterFormation::Arc] {
            let mut app = App::new();
            app.add_plugins(MinimalPlugins);
            app.insert_resource(cfg.clone());
            app.insert_resource(NavGrid::new(&cfg));
            let mut terr = TerritoryState::new(&cfg);
            terr.blue_front.init(blue_hub, Faction::Blue, &cfg);
            terr.blue_front.set_formation(formation, &cfg);
            terr.blue_front.stance = MovementStance::Hold;
            app.insert_resource(terr);
            app.add_systems(
                Update,
                (update_territory_and_frontline, assign_combat_positions).chain(),
            );
            app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_millis(250),
            ));

            // Spawn a ready frontline LightCombat drone to verify it deploys onto the drawn line
            let mut cu = CombatUnit::new(
                DroneKind::LightCombat,
                cfg.drones.light_combat.storage_capacity,
            );
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            cu.on_frontline = true;
            let light_e = app
                .world_mut()
                .spawn((
                    Faction::Blue,
                    Drone {
                        kind: DroneKind::LightCombat,
                    },
                    Transform::from_translation(blue_hub.extend(1.0)),
                    Health::new(cfg.drones.light_combat.max_health),
                    Power::new(cfg.drones.light_combat.max_power),
                    cu,
                ))
                .id();

            // Default Hold (unset) keeps frontline fixed at initial depth
            let init_depth = app
                .world()
                .resource::<TerritoryState>()
                .blue_front
                .current_forward_depth(&cfg);
            for _ in 0..20 {
                app.update();
            }
            let after_default_hold = app
                .world()
                .resource::<TerritoryState>()
                .blue_front
                .current_forward_depth(&cfg);
            assert!(
                (after_default_hold - init_depth).abs() < 1.0,
                "{formation:?}: unset Hold must keep frontline fixed in place"
            );

            // Set Hold line ahead of current depth -> Hold stance moves forward and assigns unit onto Hold polyline
            let target_hold_depth = app
                .world()
                .resource::<TerritoryState>()
                .blue_front
                .target_depth_for_sector_line(&valid_hold, &cfg);
            assert!(
                app.world_mut()
                    .resource_mut::<TerritoryState>()
                    .blue_front
                    .set_hold_sector_line(valid_hold.clone(), None, &cfg)
            );
            for _ in 0..400 {
                app.update();
            }
            let reached_hold = app
                .world()
                .resource::<TerritoryState>()
                .blue_front
                .current_forward_depth(&cfg);
            assert!(
                (reached_hold - target_hold_depth).abs() < 25.0,
                "{formation:?}: Hold stance should advance forward to Hold line depth ({target_hold_depth:.1}, got {reached_hold:.1})"
            );
            let hold_poly = sector_line_polyline(&valid_hold, Vec2::X, &cfg);
            let light_target = app
                .world()
                .entity(light_e)
                .get::<CombatUnit>()
                .unwrap()
                .move_target
                .expect("Light unit should have a move target on drawn Hold line");
            assert!(
                dist_to_polyline(light_target, &hold_poly, false) < 30.0,
                "{formation:?}: combat unit target ({light_target:?}) must lie on drawn Hold line"
            );

            // Move Hold line backward -> Hold stance moves backward to new Hold line
            let nearer_hold = vec![(hub_col + 3, hub_row), (hub_col + 3, hub_row + 1)];
            let nearer_depth = app
                .world()
                .resource::<TerritoryState>()
                .blue_front
                .target_depth_for_sector_line(&nearer_hold, &cfg);
            assert!(
                app.world_mut()
                    .resource_mut::<TerritoryState>()
                    .blue_front
                    .set_hold_sector_line(nearer_hold, None, &cfg)
            );
            for _ in 0..400 {
                app.update();
            }
            let pulled_hold = app
                .world()
                .resource::<TerritoryState>()
                .blue_front
                .current_forward_depth(&cfg);
            assert!(
                (pulled_hold - nearer_depth).abs() < 25.0,
                "{formation:?}: Hold stance should move backward when Hold line is behind frontline ({nearer_depth:.1}, got {pulled_hold:.1})"
            );

            // Set Retreat line between Hub and Hold -> Retreat stance pulls back and stops at Retreat line
            let target_retreat_depth = app
                .world()
                .resource::<TerritoryState>()
                .blue_front
                .target_depth_for_sector_line(&valid_retreat, &cfg);
            {
                let mut terr = app.world_mut().resource_mut::<TerritoryState>();
                assert!(
                    terr.blue_front
                        .set_retreat_sector_line(valid_retreat.clone(), None, &cfg)
                );
                terr.blue_front.stance = MovementStance::Retreat;
            }
            for _ in 0..400 {
                app.update();
            }
            let stopped_retreat = app
                .world()
                .resource::<TerritoryState>()
                .blue_front
                .current_forward_depth(&cfg);
            assert!(
                (stopped_retreat - target_retreat_depth).abs() < 25.0,
                "{formation:?}: Retreat stance should stop at Retreat line depth ({target_retreat_depth:.1}, got {stopped_retreat:.1})"
            );
            let retreat_poly = sector_line_polyline(&valid_retreat, Vec2::X, &cfg);
            let retreat_target = app
                .world()
                .entity(light_e)
                .get::<CombatUnit>()
                .unwrap()
                .move_target
                .expect("Light unit should have a move target on drawn Retreat line");
            assert!(
                dist_to_polyline(retreat_target, &retreat_poly, false) < 30.0,
                "{formation:?}: combat unit target ({retreat_target:?}) must lie on drawn Retreat line"
            );

            // Clear Retreat line -> default Retreat pulls all the way back toward Hub
            app.world_mut()
                .resource_mut::<TerritoryState>()
                .blue_front
                .set_retreat_sector_line(Vec::new(), None, &cfg);
            for _ in 0..400 {
                app.update();
            }
            let default_retreat = app
                .world()
                .resource::<TerritoryState>()
                .blue_front
                .current_forward_depth(&cfg);
            let hub_min = cfg.territory.hub_initial_radius * 0.65;
            assert!(
                (default_retreat - hub_min).abs() < 25.0,
                "{formation:?}: unset Retreat must default to retreating back to Hub ({hub_min:.1}, got {default_retreat:.1})"
            );
        }
    }
}
