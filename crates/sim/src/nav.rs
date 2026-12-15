use bevy::prelude::*;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, VecDeque};
use std::sync::Mutex;

use crate::battle_groups::FactionHoldFront;
use crate::config::GameConfig;
use crate::core::{MatchResetWorld, SimSet};
use crate::map::clamp_to_map;
use crate::types::*;

#[derive(Copy, Clone, Eq, PartialEq)]
struct AStarNode {
    f_cost: u32,
    g_cost: u32,
    idx: usize,
}

impl Ord for AStarNode {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .f_cost
            .cmp(&self.f_cost)
            .then_with(|| other.g_cost.cmp(&self.g_cost))
    }
}

impl PartialOrd for AStarNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Reusable generation-stamped A* buffers so `find_path` does zero large heap allocations per query.
struct AStarScratch {
    g_scores: Vec<u32>,
    came_from: Vec<usize>,
    visited_gen: Vec<u32>,
    current_gen: u32,
    open: BinaryHeap<AStarNode>,
}

impl AStarScratch {
    fn new(cell_count: usize) -> Self {
        Self {
            g_scores: vec![u32::MAX; cell_count],
            came_from: vec![usize::MAX; cell_count],
            visited_gen: vec![0; cell_count],
            current_gen: 0,
            open: BinaryHeap::with_capacity(512),
        }
    }

    fn begin_search(&mut self, cell_count: usize) -> u32 {
        if self.visited_gen.len() != cell_count {
            self.g_scores.resize(cell_count, u32::MAX);
            self.came_from.resize(cell_count, usize::MAX);
            self.visited_gen.resize(cell_count, 0);
            self.current_gen = 0;
        }
        self.open.clear();
        self.current_gen = self.current_gen.wrapping_add(1);
        if self.current_gen == 0 {
            self.visited_gen.fill(0);
            self.current_gen = 1;
        }
        self.current_gen
    }
}

/// Per-drone cached A* waypoint path with stuck detection & local sidestep.
#[derive(Component, Clone, Debug)]
pub struct NavPath {
    pub goal: Option<Vec2>,
    pub waypoints: VecDeque<Vec2>,
    pub nav_version: u64,
    /// Hash of active movement constraints (e.g. battle group hold-line boundary) to force repath on change.
    pub constraint_hash: u64,
    pub repath_timer: f32,
    pub last_check_pos: Vec2,
    pub stuck_timer: f32,
    pub sidestep_timer: f32,
    pub sidestep_sign: f32,
    /// Consecutive stuck-triggered repaths; drives exponential repath backoff (`0.5s -> 2.5s`)
    /// so a blocked drone doesn't hammer A* every 0.3s.
    pub stuck_repath_streak: u8,
}

impl Default for NavPath {
    fn default() -> Self {
        Self {
            goal: None,
            waypoints: VecDeque::new(),
            nav_version: 0,
            constraint_hash: 0,
            repath_timer: 0.0,
            last_check_pos: Vec2::ZERO,
            stuck_timer: 0.0,
            sidestep_timer: 0.0,
            sidestep_sign: 1.0,
            stuck_repath_streak: 0,
        }
    }
}

/// Pre-rasterized O(1) cell mask of a faction's `FactionHoldFront` (`0 = open`, `1 = transit_band`,
/// `2 = forbidden`), rebuilt only when `constraint_hash` or grid dimensions change.
#[derive(Clone, Debug, Default)]
pub struct HoldFrontMask {
    hash: u64,
    rear_clearance_q: i32,
    cols: usize,
    rows: usize,
    cell_size: f32,
    hw: f32,
    hh: f32,
    cells: Vec<u8>,
}

impl HoldFrontMask {
    pub fn clear(&mut self) {
        self.hash = 0;
        self.cells.clear();
    }

    pub fn sync(
        &mut self,
        nav: &NavGrid,
        hold_front: &FactionHoldFront,
        hash: u64,
        rear_clearance: f32,
    ) {
        // Coarse 32px mask (4x fewer cells than 16px NavGrid) + local AABB transit-band stamping
        // keeps HoldFrontMask rebuilds < 0.5ms even on wide multi-BG staggered fronts.
        let mask_cell = (nav.cell_size * 2.0).max(32.0);
        let cols = (nav.map_width / mask_cell).ceil() as usize;
        let rows = (nav.map_height / mask_cell).ceil() as usize;
        let rc_q = (rear_clearance * 2.0).round() as i32;
        if self.hash == hash
            && self.rear_clearance_q == rc_q
            && self.cols == cols
            && self.rows == rows
            && !self.cells.is_empty()
        {
            return;
        }
        self.hash = hash;
        self.rear_clearance_q = rc_q;
        self.cols = cols;
        self.rows = rows;
        self.cell_size = mask_cell;
        self.hw = nav.map_width * 0.5;
        self.hh = nav.map_height * 0.5;
        self.cells.resize(cols * rows, 0);
        self.cells.fill(0);

        let east_front = hold_front.default_front_dir.x >= 0.0;
        let has_reverse_vert = hold_front
            .segments
            .iter()
            .any(|&(_, _, n)| if east_front { n.x < -0.5 } else { n.x > 0.5 });

        // Pass 1: Stamp frontline transit band (`1u8`) strictly inside each segment's local AABB
        // instead of evaluating segment distances across the entire map.
        let pad = rear_clearance + 16.0 + mask_cell;
        for &(a, b, _) in &hold_front.segments {
            let min_x = a.x.min(b.x) - pad;
            let max_x = a.x.max(b.x) + pad;
            let min_y = a.y.min(b.y) - pad;
            let max_y = a.y.max(b.y) + pad;
            let cx0 = (((min_x + self.hw) / mask_cell).floor() as isize).clamp(0, cols as isize - 1)
                as usize;
            let cx1 = (((max_x + self.hw) / mask_cell).ceil() as isize).clamp(0, cols as isize - 1)
                as usize;
            let cy0 = (((min_y + self.hh) / mask_cell).floor() as isize).clamp(0, rows as isize - 1)
                as usize;
            let cy1 = (((max_y + self.hh) / mask_cell).ceil() as isize).clamp(0, rows as isize - 1)
                as usize;
            for cy in cy0..=cy1 {
                let wy = (cy as f32 + 0.5) * mask_cell - self.hh;
                let row_off = cy * cols;
                for cx in cx0..=cx1 {
                    let idx = row_off + cx;
                    if self.cells[idx] != 0 {
                        continue;
                    }
                    let wx = (cx as f32 + 0.5) * mask_cell - self.hw;
                    if hold_front.is_in_frontline_transit_band(Vec2::new(wx, wy), rear_clearance) {
                        self.cells[idx] = 1;
                    }
                }
            }
        }

        // Pass 2: Mark hostile cells (`2u8`) with fast column-band slicing when no reverse-facing
        // encirclement line exists.
        let far_forbid_x = if east_front {
            hold_front.max_x + 36.0
        } else {
            hold_front.min_x - 36.0
        };
        let safe_open_x = if east_front {
            hold_front.min_x - 36.0
        } else {
            hold_front.max_x + 36.0
        };

        let (eval_cx0, eval_cx1, fill_cx0, fill_cx1) = if has_reverse_vert {
            (0usize, cols, 0usize, 0usize)
        } else if east_front {
            let open_end = (((safe_open_x + self.hw) / mask_cell).floor() as isize)
                .clamp(0, cols as isize) as usize;
            let forbid_start = (((far_forbid_x + self.hw) / mask_cell).ceil() as isize)
                .clamp(0, cols as isize) as usize;
            (
                open_end,
                forbid_start.min(cols),
                forbid_start.min(cols),
                cols,
            )
        } else {
            let forbid_end = (((far_forbid_x + self.hw) / mask_cell).floor() as isize)
                .clamp(0, cols as isize) as usize;
            let open_start = (((safe_open_x + self.hw) / mask_cell).ceil() as isize)
                .clamp(0, cols as isize) as usize;
            (
                forbid_end.min(cols),
                open_start.min(cols),
                0usize,
                forbid_end.min(cols),
            )
        };

        for cy in 0..rows {
            let wy = (cy as f32 + 0.5) * mask_cell - self.hh;
            let row_off = cy * cols;
            if fill_cx0 < fill_cx1 {
                self.cells[row_off + fill_cx0..row_off + fill_cx1].fill(2);
            }
            for cx in eval_cx0..eval_cx1 {
                let wx = (cx as f32 + 0.5) * mask_cell - self.hw;
                if hold_front.is_beyond(Vec2::new(wx, wy)) {
                    self.cells[row_off + cx] = 2;
                }
            }
        }
    }

    #[inline]
    pub fn cell_center_for(&self, pos: Vec2) -> Vec2 {
        if self.cols == 0 || self.rows == 0 || self.cell_size <= 0.0 {
            return pos;
        }
        let cx = (((pos.x + self.hw) / self.cell_size).floor() as isize)
            .clamp(0, self.cols as isize - 1) as usize;
        let cy = (((pos.y + self.hh) / self.cell_size).floor() as isize)
            .clamp(0, self.rows as isize - 1) as usize;
        Vec2::new(
            (cx as f32 + 0.5) * self.cell_size - self.hw,
            (cy as f32 + 0.5) * self.cell_size - self.hh,
        )
    }

    #[inline]
    fn state_at(&self, pos: Vec2) -> u8 {
        if self.cells.is_empty() || self.cols == 0 || self.rows == 0 {
            return 0;
        }
        let cx = (((pos.x + self.hw) / self.cell_size).floor() as isize)
            .clamp(0, self.cols as isize - 1) as usize;
        let cy = (((pos.y + self.hh) / self.cell_size).floor() as isize)
            .clamp(0, self.rows as isize - 1) as usize;
        self.cells[cy * self.cols + cx]
    }

    #[inline]
    pub fn is_forbidden(&self, pos: Vec2) -> bool {
        self.state_at(pos) == 2
    }

    #[inline]
    pub fn is_transit_band(&self, pos: Vec2) -> bool {
        self.state_at(pos) == 1
    }
}

/// Per-faction cached `HoldFrontMask` resource so A* avoids recomputing segment distances per node.
#[derive(Resource, Default)]
pub struct HoldFrontMaskCache {
    pub blue: HoldFrontMask,
    pub red: HoldFrontMask,
}

impl HoldFrontMaskCache {
    pub fn clear(&mut self) {
        self.blue.clear();
        self.red.clear();
    }
}

/// 2D signed-clearance navigation grid used for radius-aware A* pathfinding
/// around solid buildings, deployed Hubs, active water bodies, and immobile drones.
#[derive(Resource)]
pub struct NavGrid {
    pub cols: usize,
    pub rows: usize,
    pub cell_size: f32,
    pub map_width: f32,
    pub map_height: f32,
    /// Distance from each cell center to the nearest solid obstacle surface (negative inside).
    pub clearance: Vec<f32>,
    /// Exact solid obstacle circles `(center, radius)` for continuous line-of-sight & clearance checks.
    pub obstacles: Vec<(Vec2, f32)>,
    /// Exact solid axis-aligned box obstacles `(center, half_extents)` for rectangular buildings.
    pub box_obstacles: Vec<(Vec2, Vec2)>,
    /// Fast flat build-grid occupancy map of active water tiles (`O(1)` lookup).
    pub build_grid_size: f32,
    pub water_half_cols: i32,
    pub water_half_rows: i32,
    pub water_cols: usize,
    pub water_rows: usize,
    pub water_cells: Vec<bool>,
    pub water_tile_count: usize,
    water_base_clearance: Vec<f32>,
    scratch_clearance: Vec<f32>,
    water_hash: u64,
    obstacles_hash: u64,
    pub(crate) has_built: bool,
    pub version: u64,
    pub refresh_timer: f32,
    scratch: Mutex<AStarScratch>,
}

#[inline]
fn mix_u64(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn hash_obstacles(circles: &[(Vec2, f32)], boxes: &[(Vec2, Vec2)]) -> u64 {
    let mut xor_acc = 0u64;
    let mut sum_acc = 0u64;
    for &(c, r) in circles {
        let qx = (c.x * 2.0).round() as i64 as u64;
        let qy = (c.y * 2.0).round() as i64 as u64;
        let qr = (r * 2.0).round() as i64 as u64;
        let h = mix_u64(
            qx.wrapping_mul(0x9e37_79b9_7f4a_7c15)
                ^ qy.rotate_left(21)
                ^ qr.rotate_left(43)
                ^ 0x1111_2222_3333_4444,
        );
        xor_acc ^= h;
        sum_acc = sum_acc.wrapping_add(h);
    }
    for &(c, half) in boxes {
        let qx = (c.x * 2.0).round() as i64 as u64;
        let qy = (c.y * 2.0).round() as i64 as u64;
        let hx = (half.x * 2.0).round() as i64 as u64;
        let hy = (half.y * 2.0).round() as i64 as u64;
        let h = mix_u64(
            qx.wrapping_mul(0x517c_c1b7_2722_0a95)
                ^ qy.rotate_left(17)
                ^ hx.rotate_left(33)
                ^ hy.rotate_left(49)
                ^ 0xaaaa_bbbb_cccc_dddd,
        );
        xor_acc ^= h;
        sum_acc = sum_acc.wrapping_add(h);
    }
    mix_u64(
        xor_acc ^ sum_acc.rotate_left(19) ^ ((circles.len() as u64) << 32) ^ (boxes.len() as u64),
    )
}

fn hash_water_cells(cells: &[(i32, i32)]) -> u64 {
    let mut xor_acc = 0u64;
    let mut sum_acc = 0u64;
    for &(gx, gy) in cells {
        let h = mix_u64(((gx as u32 as u64) << 32) | (gy as u32 as u64));
        xor_acc ^= h;
        sum_acc = sum_acc.wrapping_add(h);
    }
    mix_u64(xor_acc ^ sum_acc.rotate_left(23) ^ (cells.len() as u64))
}

impl NavGrid {
    pub fn new(cfg: &GameConfig) -> Self {
        let cell_size = 16.0;
        let cols = (cfg.map.width / cell_size).ceil() as usize;
        let rows = (cfg.map.height / cell_size).ceil() as usize;
        let total = cols * rows;
        let g = cfg.map.build_grid_size.max(8.0);
        let water_half_cols = ((cfg.map.width * 0.5) / g).ceil() as i32 + 1;
        let water_half_rows = ((cfg.map.height * 0.5) / g).ceil() as i32 + 1;
        let water_cols = (water_half_cols * 2) as usize;
        let water_rows = (water_half_rows * 2) as usize;
        Self {
            cols,
            rows,
            cell_size,
            map_width: cfg.map.width,
            map_height: cfg.map.height,
            clearance: vec![999.0; total],
            obstacles: Vec::new(),
            box_obstacles: Vec::new(),
            build_grid_size: g,
            water_half_cols,
            water_half_rows,
            water_cols,
            water_rows,
            water_cells: vec![false; water_cols * water_rows],
            water_tile_count: 0,
            water_base_clearance: vec![999.0; total],
            scratch_clearance: vec![999.0; total],
            water_hash: 0,
            obstacles_hash: 0,
            has_built: false,
            version: 1,
            refresh_timer: 999.0,
            scratch: Mutex::new(AStarScratch::new(total)),
        }
    }

    /// True if build-grid cell `(gx, gy)` is currently submerged under active water.
    #[inline]
    pub fn is_water_cell(&self, gx: i32, gy: i32) -> bool {
        if self.water_tile_count == 0 {
            return false;
        }
        let ux = gx + self.water_half_cols;
        let uy = gy + self.water_half_rows;
        if ux < 0 || uy < 0 || ux >= self.water_cols as i32 || uy >= self.water_rows as i32 {
            return false;
        }
        self.water_cells[uy as usize * self.water_cols + ux as usize]
    }

    /// True if world position `pos` lies inside an active water tile.
    #[inline]
    pub fn is_water_at(&self, pos: Vec2) -> bool {
        if self.water_tile_count == 0 {
            return false;
        }
        let gx = (pos.x / self.build_grid_size).floor() as i32;
        let gy = (pos.y / self.build_grid_size).floor() as i32;
        self.is_water_cell(gx, gy)
    }

    /// Exact signed distance from `pos` to the nearest active water tile within `search_cells`
    /// build-grid cells (negative inside water).
    #[inline]
    pub fn water_clearance(&self, pos: Vec2, search_cells: i32) -> f32 {
        if self.water_tile_count == 0 {
            return 999.0;
        }
        let g = self.build_grid_size;
        let half = Vec2::splat(g * 0.5);
        let gx = (pos.x / g).floor() as i32;
        let gy = (pos.y / g).floor() as i32;
        let mut min_c = 999.0_f32;
        for dy in -search_cells..=search_cells {
            for dx in -search_cells..=search_cells {
                let cx = gx + dx;
                let cy = gy + dy;
                if self.is_water_cell(cx, cy) {
                    let center = Vec2::new((cx as f32 + 0.5) * g, (cy as f32 + 0.5) * g);
                    let c = box_signed_distance(pos, center, half);
                    if c < min_c {
                        min_c = c;
                    }
                }
            }
        }
        min_c
    }

    pub fn world_to_cell(&self, pos: Vec2) -> (usize, usize) {
        let fx = ((pos.x + self.map_width * 0.5) / self.cell_size).floor() as isize;
        let fy = ((pos.y + self.map_height * 0.5) / self.cell_size).floor() as isize;
        let cx = fx.clamp(0, self.cols as isize - 1) as usize;
        let cy = fy.clamp(0, self.rows as isize - 1) as usize;
        (cx, cy)
    }

    pub fn cell_to_world(&self, cx: usize, cy: usize) -> Vec2 {
        Vec2::new(
            (cx as f32 + 0.5) * self.cell_size - self.map_width * 0.5,
            (cy as f32 + 0.5) * self.cell_size - self.map_height * 0.5,
        )
    }

    /// True if a drone with `body_radius` fits cleanly in cell `(cx, cy)`.
    pub fn is_passable(&self, cx: usize, cy: usize, body_radius: f32) -> bool {
        self.clearance[cy * self.cols + cx] >= body_radius + 1.5
    }

    /// Convenience check for tests/callers using a default small-unit clearance.
    #[allow(dead_code)]
    pub fn is_blocked(&self, cx: usize, cy: usize) -> bool {
        !self.is_passable(cx, cy, 10.0)
    }

    pub fn rebuild_from_obstacles(&mut self, obstacles: &[(Vec2, f32)]) {
        self.rebuild_from_shapes(obstacles, &[]);
    }

    pub fn rebuild_from_shapes(&mut self, circles: &[(Vec2, f32)], boxes: &[(Vec2, Vec2)]) {
        self.rebuild_from_shapes_and_water(circles, boxes, &[]);
    }

    pub fn rebuild_from_shapes_and_water(
        &mut self,
        circles: &[(Vec2, f32)],
        boxes: &[(Vec2, Vec2)],
        water_grid_cells: &[(i32, i32)],
    ) {
        self.rebuild_from_shapes_and_optional_water(circles, boxes, Some(water_grid_cells));
    }

    /// Rebuilds the navigation clearance field while caching the static water clearance layer and
    /// skipping redundant full-grid rasterizations when neither water nor solid obstacles changed.
    pub fn rebuild_from_shapes_and_optional_water(
        &mut self,
        circles: &[(Vec2, f32)],
        boxes: &[(Vec2, Vec2)],
        water_grid_cells_opt: Option<&[(i32, i32)]>,
    ) {
        let hw = self.map_width * 0.5;
        let hh = self.map_height * 0.5;
        // Max drone body radius (~40 for Hub) + margin
        let max_influence = 44.0;
        let cols = self.cols;
        let rows = self.rows;
        let cell_size = self.cell_size;

        let stamp_box = |center: Vec2, half: Vec2, grid: &mut [f32]| {
            let reach_x = half.x + max_influence;
            let reach_y = half.y + max_influence;
            let min_cx = (((center.x - reach_x + hw) / cell_size).floor() as isize)
                .clamp(0, cols as isize - 1) as usize;
            let max_cx = (((center.x + reach_x + hw) / cell_size).ceil() as isize)
                .clamp(0, cols as isize - 1) as usize;
            let min_cy = (((center.y - reach_y + hh) / cell_size).floor() as isize)
                .clamp(0, rows as isize - 1) as usize;
            let max_cy = (((center.y + reach_y + hh) / cell_size).ceil() as isize)
                .clamp(0, rows as isize - 1) as usize;

            for cy in min_cy..=max_cy {
                let wy = (cy as f32 + 0.5) * cell_size - hh;
                for cx in min_cx..=max_cx {
                    let wx = (cx as f32 + 0.5) * cell_size - hw;
                    let dist = box_signed_distance(Vec2::new(wx, wy), center, half);
                    let idx = cy * cols + cx;
                    if dist < grid[idx] {
                        grid[idx] = dist;
                    }
                }
            }
        };

        let mut water_rebuilt = false;
        if let Some(water_grid_cells) = water_grid_cells_opt {
            let w_hash = hash_water_cells(water_grid_cells);
            if !self.has_built
                || w_hash != self.water_hash
                || water_grid_cells.len() != self.water_tile_count
            {
                self.water_cells.fill(false);
                self.water_base_clearance.fill(999.0);
                let g = self.build_grid_size;
                let water_half = Vec2::splat(g * 0.5);
                for &(gx, gy) in water_grid_cells {
                    let ux = gx + self.water_half_cols;
                    let uy = gy + self.water_half_rows;
                    if ux >= 0
                        && uy >= 0
                        && ux < self.water_cols as i32
                        && uy < self.water_rows as i32
                    {
                        self.water_cells[uy as usize * self.water_cols + ux as usize] = true;
                    }
                    let center = Vec2::new((gx as f32 + 0.5) * g, (gy as f32 + 0.5) * g);
                    stamp_box(center, water_half, &mut self.water_base_clearance);
                }
                self.water_hash = w_hash;
                self.water_tile_count = water_grid_cells.len();
                water_rebuilt = true;
            }
        }

        let obs_hash = hash_obstacles(circles, boxes);
        if self.has_built
            && !water_rebuilt
            && obs_hash == self.obstacles_hash
            && self.obstacles.len() == circles.len()
            && self.box_obstacles.len() == boxes.len()
        {
            return;
        }

        // Start from cached static water clearance layer (single fast memcpy, zero heap alloc)
        self.scratch_clearance
            .copy_from_slice(&self.water_base_clearance);

        for &(center, radius) in circles {
            let reach = radius + max_influence;
            let min_cx = (((center.x - reach + hw) / cell_size).floor() as isize)
                .clamp(0, cols as isize - 1) as usize;
            let max_cx = (((center.x + reach + hw) / cell_size).ceil() as isize)
                .clamp(0, cols as isize - 1) as usize;
            let min_cy = (((center.y - reach + hh) / cell_size).floor() as isize)
                .clamp(0, rows as isize - 1) as usize;
            let max_cy = (((center.y + reach + hh) / cell_size).ceil() as isize)
                .clamp(0, rows as isize - 1) as usize;

            for cy in min_cy..=max_cy {
                let wy = (cy as f32 + 0.5) * cell_size - hh;
                let dy = wy - center.y;
                let dy2 = dy * dy;
                for cx in min_cx..=max_cx {
                    let wx = (cx as f32 + 0.5) * cell_size - hw;
                    let dx = wx - center.x;
                    let dist = (dx * dx + dy2).sqrt() - radius;
                    let idx = cy * cols + cx;
                    if dist < self.scratch_clearance[idx] {
                        self.scratch_clearance[idx] = dist;
                    }
                }
            }
        }

        for &(center, half) in boxes {
            stamp_box(center, half, &mut self.scratch_clearance);
        }

        let changed = !self.has_built
            || water_rebuilt
            || self.obstacles.len() != circles.len()
            || self.box_obstacles.len() != boxes.len()
            || self
                .scratch_clearance
                .iter()
                .zip(self.clearance.iter())
                .any(|(a, b)| (*a - *b).abs() > 3.0);
        self.obstacles.clear();
        self.obstacles.extend_from_slice(circles);
        self.box_obstacles.clear();
        self.box_obstacles.extend_from_slice(boxes);
        self.obstacles_hash = obs_hash;
        self.has_built = true;
        if changed {
            std::mem::swap(&mut self.clearance, &mut self.scratch_clearance);
            self.version = self.version.wrapping_add(1);
        }
    }

    /// Exact signed distance from `pos` to the nearest solid obstacle or water surface (negative inside).
    pub fn exact_clearance(&self, pos: Vec2) -> f32 {
        let mut min_c = 999.0_f32;
        for &(center, radius) in &self.obstacles {
            let c = pos.distance(center) - radius;
            if c < min_c {
                min_c = c;
            }
        }
        for &(center, half) in &self.box_obstacles {
            let c = box_signed_distance(pos, center, half);
            if c < min_c {
                min_c = c;
            }
        }
        if self.water_tile_count > 0 {
            let wc = self.water_clearance(pos, 2);
            if wc < min_c {
                min_c = wc;
            }
        }
        min_c
    }

    /// Exact continuous segment-vs-circle / segment-vs-box line-of-sight check along `from -> to`
    /// for `body_radius`. Matches `resolve_collisions` (`+ 1.5`) so drones never try to force
    /// their way through gaps that are too narrow to fit.
    pub fn line_of_sight_clear(&self, from: Vec2, to: Vec2, body_radius: f32) -> bool {
        self.line_of_sight_clear_filtered(from, to, body_radius, &|_| false)
    }

    /// Like `line_of_sight_clear`, additionally forbidding any intermediate/end sample where
    /// `is_forbidden(pos)` returns `true` (e.g. hostile territory beyond a battle group's Hold line).
    pub fn line_of_sight_clear_filtered(
        &self,
        from: Vec2,
        to: Vec2,
        body_radius: f32,
        is_forbidden: &impl Fn(Vec2) -> bool,
    ) -> bool {
        let ab = to - from;
        let ab_len_sq = ab.length_squared();
        if ab_len_sq < 1.0 {
            return !is_forbidden(to);
        }
        // Check forbidden-zone boundary along the segment when starting outside it
        if is_forbidden(from) {
            return false;
        }
        {
            let ab_len = ab_len_sq.sqrt();
            let steps = (ab_len / 16.0).ceil().clamp(2.0, 256.0) as usize;
            for i in 1..=steps {
                let t = i as f32 / steps as f32;
                if is_forbidden(from + ab * t) {
                    return false;
                }
            }
        }
        let pad = body_radius + 1.5;
        for &(center, radius) in &self.obstacles {
            let req = radius + pad;
            let t = ((center - from).dot(ab) / ab_len_sq).clamp(0.0, 1.0);
            let closest = from + ab * t;
            if closest.distance_squared(center) < req * req {
                // Allow pulling strictly away from an obstacle we start tangent to
                if t <= 0.0001 && (from - center).dot(ab) > 0.0 {
                    continue;
                }
                return false;
            }
        }
        if !self.box_obstacles.is_empty() {
            let ab_len = ab_len_sq.sqrt();
            let steps = (ab_len / 12.0).ceil().clamp(2.0, 48.0) as usize;
            for &(center, half) in &self.box_obstacles {
                // Quick AABB broadphase against segment bounding box expanded by pad
                let seg_min = from.min(to);
                let seg_max = from.max(to);
                if seg_max.x < center.x - half.x - pad
                    || seg_min.x > center.x + half.x + pad
                    || seg_max.y < center.y - half.y - pad
                    || seg_min.y > center.y + half.y + pad
                {
                    continue;
                }
                let start_d = box_signed_distance(from, center, half);
                for i in 1..=steps {
                    let t = i as f32 / steps as f32;
                    let p = from + ab * t;
                    let d = box_signed_distance(p, center, half);
                    if d < pad {
                        // Allow pulling strictly away when starting tangent to the wall
                        if i == 1 && d > start_d + 0.25 {
                            continue;
                        }
                        return false;
                    }
                }
            }
        }
        if self.water_tile_count > 0 {
            let ab_len = ab_len_sq.sqrt();
            let steps = (ab_len / 12.0).ceil().clamp(2.0, 256.0) as usize;
            let r_cells = ((pad / self.build_grid_size).ceil() as i32).clamp(1, 2);
            let start_d = self.water_clearance(from, r_cells);
            for i in 1..=steps {
                let t = i as f32 / steps as f32;
                let p = from + ab * t;
                let d = self.water_clearance(p, r_cells);
                if d < pad {
                    if i == 1 && d > start_d + 0.25 {
                        continue;
                    }
                    return false;
                }
            }
        }
        true
    }

    /// Returns true if moving straight from a pinched `from` point to `to` stays outside solid
    /// obstacles and never squeezes through an even narrower pinch than `from`.
    fn escape_segment_clear(&self, from: Vec2, to: Vec2, body_radius: f32) -> bool {
        let start_c = self.exact_clearance(from);
        let floor_c = start_c.min(body_radius + 1.5) - 0.5;
        let steps = 6usize;
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let p = from.lerp(to, t);
            let c = self.exact_clearance(p);
            if c < 0.0 || c < floor_c {
                return false;
            }
        }
        true
    }

    /// Finds the nearest passable grid cell reachable from `start_world` without tunneling
    /// across a solid obstacle or narrow impassable pinch (never biased across walls toward goal).
    fn nearest_reachable_start_cell(
        &self,
        start_world: Vec2,
        body_radius: f32,
    ) -> Option<(usize, usize)> {
        let (scx, scy) = self.world_to_cell(start_world);
        if self.is_passable(scx, scy, body_radius)
            && self.escape_segment_clear(start_world, self.cell_to_world(scx, scy), body_radius)
        {
            return Some((scx, scy));
        }

        let mut fallback: Option<((usize, usize), f32)> = None;
        for ring in 1..=14isize {
            let mut best_clear: Option<((usize, usize), f32)> = None;
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    if dx.abs() != ring && dy.abs() != ring {
                        continue;
                    }
                    let nx = scx as isize + dx;
                    let ny = scy as isize + dy;
                    if nx < 0 || ny < 0 || nx >= self.cols as isize || ny >= self.rows as isize {
                        continue;
                    }
                    let (ux, uy) = (nx as usize, ny as usize);
                    if !self.is_passable(ux, uy, body_radius) {
                        continue;
                    }
                    let wp = self.cell_to_world(ux, uy);
                    let cell_c = self.clearance[uy * self.cols + ux];
                    // Prefer closest open mouth with higher clearance
                    let score = wp.distance(start_world) - cell_c.min(40.0) * 0.25;
                    if self.escape_segment_clear(start_world, wp, body_radius) {
                        if best_clear.is_none_or(|b| score < b.1) {
                            best_clear = Some(((ux, uy), score));
                        }
                    } else if fallback.is_none_or(|b| score < b.1) {
                        fallback = Some(((ux, uy), score));
                    }
                }
            }
            if let Some((cell, _)) = best_clear {
                return Some(cell);
            }
        }
        fallback.map(|(c, _)| c)
    }

    /// Returns `target` if unobstructed for `body_radius`, otherwise finds the closest
    /// unobstructed world point (optionally biased toward `prefer_toward`).
    pub fn nearest_clear_point(
        &self,
        target: Vec2,
        body_radius: f32,
        prefer_toward: Option<Vec2>,
    ) -> Vec2 {
        self.nearest_clear_point_filtered(target, body_radius, prefer_toward, &|_| false)
    }

    /// Like `nearest_clear_point`, skipping any candidate cell where `is_forbidden(wp)` is true.
    pub fn nearest_clear_point_filtered(
        &self,
        target: Vec2,
        body_radius: f32,
        prefer_toward: Option<Vec2>,
        is_forbidden: &impl Fn(Vec2) -> bool,
    ) -> Vec2 {
        if self.exact_clearance(target) >= body_radius + 1.5 && !is_forbidden(target) {
            return target;
        }
        let (cx, cy) = self.world_to_cell(target);
        // Search outward rings for the nearest passable non-forbidden cell to `target`
        // (up to 64 cells = 1024u so even centers of large 520-tile lakes resolve to dry shore).
        for ring in 0..=64isize {
            let mut best: Option<(Vec2, f32)> = None;
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    if dx.abs() != ring && dy.abs() != ring {
                        continue;
                    }
                    let nx = cx as isize + dx;
                    let ny = cy as isize + dy;
                    if nx < 0 || ny < 0 || nx >= self.cols as isize || ny >= self.rows as isize {
                        continue;
                    }
                    let (ux, uy) = (nx as usize, ny as usize);
                    if self.is_passable(ux, uy, body_radius) {
                        let wp = self.cell_to_world(ux, uy);
                        if is_forbidden(wp) {
                            continue;
                        }
                        let mut score = wp.distance(target);
                        if let Some(bias) = prefer_toward {
                            score += wp.distance(bias) * 0.25;
                        }
                        if best.is_none_or(|b| score < b.1) {
                            best = Some((wp, score));
                        }
                    }
                }
            }
            if let Some((wp, _)) = best {
                return wp;
            }
        }
        target
    }

    fn nearest_free_cell_filtered(
        &self,
        cx: usize,
        cy: usize,
        body_radius: f32,
        prefer_toward: Option<Vec2>,
        is_forbidden: &impl Fn(Vec2) -> bool,
    ) -> Option<(usize, usize)> {
        if self.is_passable(cx, cy, body_radius) && !is_forbidden(self.cell_to_world(cx, cy)) {
            return Some((cx, cy));
        }
        for ring in 1..=64isize {
            let mut best: Option<((usize, usize), f32)> = None;
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    if dx.abs() != ring && dy.abs() != ring {
                        continue;
                    }
                    let nx = cx as isize + dx;
                    let ny = cy as isize + dy;
                    if nx < 0 || ny < 0 || nx >= self.cols as isize || ny >= self.rows as isize {
                        continue;
                    }
                    let (ux, uy) = (nx as usize, ny as usize);
                    if self.is_passable(ux, uy, body_radius) {
                        let wp = self.cell_to_world(ux, uy);
                        if is_forbidden(wp) {
                            continue;
                        }
                        let score = prefer_toward.map(|p| wp.distance(p)).unwrap_or(0.0);
                        if best.is_none_or(|b| score < b.1) {
                            best = Some(((ux, uy), score));
                        }
                    }
                }
            }
            if let Some((cell, _)) = best {
                return Some(cell);
            }
        }
        None
    }

    /// Computes a smoothed, radius-aware 8-directional A* path around buildings & immobile drones.
    pub fn find_path(
        &self,
        start_world: Vec2,
        goal_world: Vec2,
        body_radius: f32,
    ) -> VecDeque<Vec2> {
        self.find_path_filtered(start_world, goal_world, body_radius, &|_| false, &|_, _| {
            false
        })
    }

    /// Like `find_path`, additionally treating cells where `is_forbidden(wp)` is true as
    /// impassable hostile territory. When `start_world` itself lies inside forbidden territory,
    /// `allow_retreat_step(cur, next)` permits stepping back out toward friendly territory.
    pub fn find_path_filtered(
        &self,
        start_world: Vec2,
        goal_world: Vec2,
        body_radius: f32,
        is_forbidden: &impl Fn(Vec2) -> bool,
        allow_retreat_step: &impl Fn(Vec2, Vec2) -> bool,
    ) -> VecDeque<Vec2> {
        self.find_path_weighted(
            start_world,
            goal_world,
            body_radius,
            is_forbidden,
            allow_retreat_step,
            &|_| 0,
        )
    }

    /// Like `find_path_filtered`, additionally adding `extra_cell_cost(wp)` as a soft traversal
    /// penalty (e.g. routing transiting troops cleanly behind holding frontline units) and
    /// preserving the low-cost corridor during fast-path and string-pull smoothing.
    pub fn find_path_weighted(
        &self,
        start_world: Vec2,
        goal_world: Vec2,
        body_radius: f32,
        is_forbidden: &impl Fn(Vec2) -> bool,
        allow_retreat_step: &impl Fn(Vec2, Vec2) -> bool,
        extra_cell_cost: &impl Fn(Vec2) -> u32,
    ) -> VecDeque<Vec2> {
        self.find_path_weighted_budgeted(
            start_world,
            goal_world,
            body_radius,
            is_forbidden,
            allow_retreat_step,
            extra_cell_cost,
            5_000,
        )
        .0
    }

    #[allow(clippy::too_many_arguments)]
    pub fn find_path_weighted_budgeted(
        &self,
        start_world: Vec2,
        goal_world: Vec2,
        body_radius: f32,
        is_forbidden: &impl Fn(Vec2) -> bool,
        allow_retreat_step: &impl Fn(Vec2, Vec2) -> bool,
        extra_cell_cost: &impl Fn(Vec2) -> u32,
        max_expansions: usize,
    ) -> (VecDeque<Vec2>, usize) {
        let mut result = VecDeque::new();
        if self.line_of_sight_clear_filtered(start_world, goal_world, body_radius, &|p| {
            is_forbidden(p)
                || (p.distance_squared(start_world) > 28.0 * 28.0 && extra_cell_cost(p) > 0)
        }) {
            result.push_back(goal_world);
            return (result, 0);
        }

        let (scx, scy) = self.world_to_cell(start_world);
        let (gcx, gcy) = self.world_to_cell(goal_world);

        let Some(start) = self.nearest_reachable_start_cell(start_world, body_radius) else {
            result.push_back(goal_world);
            return (result, 0);
        };
        let Some(goal) =
            self.nearest_free_cell_filtered(gcx, gcy, body_radius, Some(start_world), is_forbidden)
        else {
            result.push_back(goal_world);
            return (result, 0);
        };

        if start == goal {
            result.push_back(self.cell_to_world(goal.0, goal.1));
            return (result, 0);
        }

        let cols = self.cols;
        let rows = self.rows;
        let start_idx = start.1 * cols + start.0;
        let goal_idx = goal.1 * cols + goal.0;

        let heuristic = |cx: usize, cy: usize| -> u32 {
            let dx = cx.abs_diff(goal.0) as u32;
            let dy = cy.abs_diff(goal.1) as u32;
            let diag = dx.min(dy);
            let straight = dx.max(dy) - diag;
            diag * 14 + straight * 10
        };

        let mut scratch = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
        let gen_id = scratch.begin_search(cols * rows);
        let AStarScratch {
            g_scores,
            came_from,
            visited_gen,
            open,
            ..
        } = &mut *scratch;

        visited_gen[start_idx] = gen_id;
        g_scores[start_idx] = 0;
        came_from[start_idx] = usize::MAX;
        open.push(AStarNode {
            f_cost: heuristic(start.0, start.1),
            g_cost: 0,
            idx: start_idx,
        });

        let dirs: [(isize, isize, u32); 8] = [
            (1, 0, 10),
            (-1, 0, 10),
            (0, 1, 10),
            (0, -1, 10),
            (1, 1, 14),
            (1, -1, 14),
            (-1, 1, 14),
            (-1, -1, 14),
        ];

        let mut expanded = 0usize;
        let max_expansions = max_expansions.max(1);
        let mut found = false;
        let mut best_idx = start_idx;
        let mut best_h = heuristic(start.0, start.1);
        let mut best_g = 0u32;

        while let Some(cur) = open.pop() {
            if cur.idx == goal_idx {
                found = true;
                break;
            }
            if visited_gen[cur.idx] == gen_id && cur.g_cost > g_scores[cur.idx] {
                continue;
            }
            let cx = cur.idx % cols;
            let cy = cur.idx / cols;
            let cur_w = self.cell_to_world(cx, cy);
            let cur_forbidden = is_forbidden(cur_w);
            let ch = heuristic(cx, cy);
            if !cur_forbidden && (ch < best_h || (ch == best_h && cur.g_cost < best_g)) {
                best_h = ch;
                best_g = cur.g_cost;
                best_idx = cur.idx;
            }
            expanded += 1;
            if expanded >= max_expansions {
                break;
            }

            for &(dx, dy, step_cost) in &dirs {
                let nx = cx as isize + dx;
                let ny = cy as isize + dy;
                if nx < 0 || ny < 0 || nx >= cols as isize || ny >= rows as isize {
                    continue;
                }
                let (ux, uy) = (nx as usize, ny as usize);
                if !self.is_passable(ux, uy, body_radius) {
                    continue;
                }
                let next_w = self.cell_to_world(ux, uy);
                let next_forbidden = is_forbidden(next_w);
                if next_forbidden && !(cur_forbidden && allow_retreat_step(cur_w, next_w)) {
                    continue;
                }
                // Prevent cutting corners diagonally across tight gaps or forbidden boundaries
                if dx != 0 && dy != 0 {
                    let s1_ok = self.is_passable(ux, cy, body_radius)
                        && (cur_forbidden || !is_forbidden(self.cell_to_world(ux, cy)));
                    let s2_ok = self.is_passable(cx, uy, body_radius)
                        && (cur_forbidden || !is_forbidden(self.cell_to_world(cx, uy)));
                    if !s1_ok || !s2_ok {
                        continue;
                    }
                }
                let n_idx = uy * cols + ux;
                // Gentle preference for wider corridors over hugging obstacle walls;
                // strongly prefer exiting forbidden territory immediately when starting inside it.
                let wall_penalty = if self.clearance[n_idx] < body_radius + 10.0 {
                    4
                } else {
                    0
                };
                let hostile_penalty = if next_forbidden { 25 } else { 0 };
                let transit_penalty = if next_forbidden {
                    0
                } else {
                    extra_cell_cost(next_w)
                };
                let ng = cur.g_cost + step_cost + wall_penalty + hostile_penalty + transit_penalty;
                let prev_g = if visited_gen[n_idx] == gen_id {
                    g_scores[n_idx]
                } else {
                    u32::MAX
                };
                if ng < prev_g {
                    visited_gen[n_idx] = gen_id;
                    g_scores[n_idx] = ng;
                    came_from[n_idx] = cur.idx;
                    // Mild 1.25x weighted A* heuristic focuses search around lakes/obstacles with
                    // far fewer expanded nodes while string-pulling keeps final paths smooth.
                    let h = heuristic(ux, uy);
                    open.push(AStarNode {
                        f_cost: ng + h + (h >> 2),
                        g_cost: ng,
                        idx: n_idx,
                    });
                }
            }
        }

        let target_idx = if found {
            goal_idx
        } else if best_idx != start_idx {
            // Reconstruct the best obstacle-avoiding partial path instead of diving straight into walls
            best_idx
        } else {
            result.push_back(self.cell_to_world(goal.0, goal.1));
            return (result, expanded);
        };

        // Reconstruct raw cell path (include escaped `start` cell when starting in a pinch)
        let mut raw: Vec<Vec2> = Vec::new();
        let mut cur = target_idx;
        while cur != start_idx && cur != usize::MAX && visited_gen[cur] == gen_id {
            raw.push(self.cell_to_world(cur % cols, cur / cols));
            cur = came_from[cur];
        }
        drop(scratch);
        let escaped_start = start != (scx, scy);
        if escaped_start {
            raw.push(self.cell_to_world(start.0, start.1));
        }
        raw.reverse();

        // String-pull smoothing while preserving body_radius clearance and forbidden-zone boundary
        if raw.len() <= 2 {
            for p in raw {
                result.push_back(p);
            }
            return (result, expanded);
        }

        let mut anchor = start_world;
        let mut i = 0;
        if escaped_start {
            // Preserve the initial escape waypoint so string-pulling never shortcuts back into the pinch
            result.push_back(raw[0]);
            anchor = raw[0];
            i = 1;
        }
        while i < raw.len() {
            let mut farthest = i;
            let anchor_penalized = extra_cell_cost(anchor) > 0;
            for (j, &cand) in raw.iter().enumerate().skip(i + 1) {
                let avoid_transit = !anchor_penalized && extra_cell_cost(cand) == 0;
                if self.line_of_sight_clear_filtered(anchor, cand, body_radius, &|p| {
                    is_forbidden(p) || (avoid_transit && extra_cell_cost(p) > 0)
                }) {
                    farthest = j;
                } else {
                    break;
                }
            }
            let wp = raw[farthest];
            result.push_back(wp);
            anchor = wp;
            i = farthest + 1;
        }

        (result, expanded)
    }
}

/// Moves a drone along a radius-aware A* path toward `goal`, with stuck detection
/// and local tangential sidestepping to avoid wedging on other drones or corners.
#[allow(clippy::too_many_arguments)]
pub fn steer_with_nav(
    nav: &NavGrid,
    path: &mut NavPath,
    pos: Vec2,
    goal: Vec2,
    speed: f32,
    dt: f32,
    cfg: &GameConfig,
    body_radius: f32,
) -> (Vec2, Vec2) {
    steer_with_nav_filtered(
        nav,
        path,
        pos,
        goal,
        speed,
        dt,
        cfg,
        body_radius,
        0,
        &|_| false,
        &|_, _| false,
    )
}

/// Like `steer_with_nav`, enforcing a hostile-territory predicate (`is_forbidden`) so combat
/// units never cross past their battle group's Hold line to reach another part of the line.
#[allow(clippy::too_many_arguments)]
pub fn steer_with_nav_filtered(
    nav: &NavGrid,
    path: &mut NavPath,
    pos: Vec2,
    goal: Vec2,
    speed: f32,
    dt: f32,
    cfg: &GameConfig,
    body_radius: f32,
    constraint_hash: u64,
    is_forbidden: &impl Fn(Vec2) -> bool,
    allow_retreat_step: &impl Fn(Vec2, Vec2) -> bool,
) -> (Vec2, Vec2) {
    steer_with_nav_weighted(
        nav,
        path,
        pos,
        goal,
        speed,
        dt,
        cfg,
        body_radius,
        constraint_hash,
        is_forbidden,
        allow_retreat_step,
        &|_| 0,
    )
}

/// Like `steer_with_nav`, with an optional deterministic per-tick A* search budget.
#[allow(clippy::too_many_arguments)]
pub fn steer_with_nav_budget(
    nav: &NavGrid,
    path: &mut NavPath,
    pos: Vec2,
    goal: Vec2,
    speed: f32,
    dt: f32,
    cfg: &GameConfig,
    body_radius: f32,
    astar_budget: Option<&mut usize>,
) -> (Vec2, Vec2) {
    steer_with_nav_budgeted(
        nav,
        path,
        pos,
        goal,
        speed,
        dt,
        cfg,
        body_radius,
        0,
        &|_| false,
        &|_, _| true,
        &|_| 0,
        astar_budget,
    )
}

/// Like `steer_with_nav_filtered`, additionally respecting a soft cell-cost avoidance function
/// (`extra_cell_cost`) so transiting troops stay cleanly behind holding frontline units.
#[allow(clippy::too_many_arguments)]
pub fn steer_with_nav_weighted(
    nav: &NavGrid,
    path: &mut NavPath,
    pos: Vec2,
    goal: Vec2,
    speed: f32,
    dt: f32,
    cfg: &GameConfig,
    body_radius: f32,
    constraint_hash: u64,
    is_forbidden: &impl Fn(Vec2) -> bool,
    allow_retreat_step: &impl Fn(Vec2, Vec2) -> bool,
    extra_cell_cost: &impl Fn(Vec2) -> u32,
) -> (Vec2, Vec2) {
    steer_with_nav_budgeted(
        nav,
        path,
        pos,
        goal,
        speed,
        dt,
        cfg,
        body_radius,
        constraint_hash,
        is_forbidden,
        allow_retreat_step,
        extra_cell_cost,
        None,
    )
}

/// Like `steer_with_nav_weighted`, enforcing a deterministic per-tick A* budget (`astar_budget`)
/// so herd repaths stagger smoothly across ticks and using exponential backoff on repeated stuck
/// repaths (`0.5s -> 1.0s -> 2.0s -> 2.5s`).
#[allow(clippy::too_many_arguments)]
pub fn steer_with_nav_budgeted(
    nav: &NavGrid,
    path: &mut NavPath,
    pos: Vec2,
    goal: Vec2,
    speed: f32,
    dt: f32,
    cfg: &GameConfig,
    body_radius: f32,
    constraint_hash: u64,
    is_forbidden: &impl Fn(Vec2) -> bool,
    allow_retreat_step: &impl Fn(Vec2, Vec2) -> bool,
    extra_cell_cost: &impl Fn(Vec2) -> u32,
    astar_budget: Option<&mut usize>,
) -> (Vec2, Vec2) {
    if pos.distance(goal) <= 0.5 {
        path.waypoints.clear();
        path.goal = None;
        path.stuck_timer = 0.0;
        path.sidestep_timer = 0.0;
        path.stuck_repath_streak = 0;
        return (pos, Vec2::ZERO);
    }

    path.repath_timer = (path.repath_timer - dt).max(0.0);
    path.sidestep_timer = (path.sidestep_timer - dt).max(0.0);

    let goal_changed = path.goal.is_none_or(|g| g.distance(goal) > 26.0);
    let constraint_changed = path.constraint_hash != constraint_hash;
    if goal_changed || constraint_changed {
        path.stuck_timer = 0.0;
        path.last_check_pos = pos;
        path.stuck_repath_streak = 0;
        path.sidestep_timer = 0.0;
    }

    // Stuck detection: if drone made almost no progress over 0.30s, flag stuck; only trigger
    // an A* repath once `repath_timer` expires (exponential backoff prevents thrashing).
    path.stuck_timer += dt;
    let mut stuck_detected = false;
    if path.stuck_timer >= 0.30 {
        let moved_dist = pos.distance(path.last_check_pos);
        if moved_dist < (speed * 0.14).max(4.0) {
            stuck_detected = true;
        } else {
            path.stuck_repath_streak = 0;
        }
        path.last_check_pos = pos;
        path.stuck_timer = 0.0;
    }
    let force_repath = stuck_detected && path.repath_timer <= 0.0;

    // Fast path: straight line is clear of buildings, immobile drones, forbidden territory,
    // and penalized frontline transit zones (never consumes A* budget).
    // If `stuck_detected` or an active sidestep is running (blocked by live traffic), skip the
    // early return so sidestep selection/blending still fires without wasting A* budget.
    let direct_los_clear = nav.line_of_sight_clear_filtered(pos, goal, body_radius, &|p| {
        is_forbidden(p) || (p.distance_squared(pos) > 28.0 * 28.0 && extra_cell_cost(p) > 0)
    });
    if direct_los_clear && !stuck_detected && path.sidestep_timer <= 0.0 {
        path.waypoints.clear();
        path.goal = Some(goal);
        path.constraint_hash = constraint_hash;
        path.stuck_repath_streak = 0;
        let delta = goal - pos;
        let dist = delta.length();
        let dir = delta / dist;
        let step = (speed * dt).min(dist);
        return (clamp_to_map(pos + dir * step, cfg, body_radius + 4.0), dir);
    }

    let target = if direct_los_clear {
        path.waypoints.clear();
        path.goal = Some(goal);
        path.constraint_hash = constraint_hash;
        goal
    } else {
        // Recompute A* path if goal shifted, map changed, hold-line constraint changed, stuck, or empty
        let needs_repath = force_repath
            || goal_changed
            || constraint_changed
            || path.nav_version != nav.version
            || (path.waypoints.is_empty() && path.repath_timer <= 0.0);
        if needs_repath {
            let search_limit = match astar_budget.as_deref() {
                Some(&0) => 0,
                Some(&rem) => rem.min(4_500),
                None => 5_000,
            };
            if search_limit > 0 {
                let (waypoints, expanded) = nav.find_path_weighted_budgeted(
                    pos,
                    goal,
                    body_radius,
                    is_forbidden,
                    allow_retreat_step,
                    extra_cell_cost,
                    search_limit,
                );
                if let Some(rem) = astar_budget {
                    *rem = rem.saturating_sub(expanded.max(1));
                }
                path.waypoints = waypoints;
                path.goal = Some(goal);
                path.nav_version = nav.version;
                path.constraint_hash = constraint_hash;
                if force_repath && !goal_changed && !constraint_changed {
                    path.stuck_repath_streak = (path.stuck_repath_streak + 1).min(4);
                    let backoff = 0.50 * (1u32 << (path.stuck_repath_streak - 1)) as f32;
                    path.repath_timer = backoff.min(2.5);
                } else {
                    path.repath_timer = 0.50;
                }
            }
        }

        // Pop reached waypoints without cutting corners back into narrow gaps, hostile territory,
        // or penalized frontline troop bands.
        while let Some(&wp) = path.waypoints.front() {
            let d_wp = pos.distance(wp);
            if path.waypoints.len() == 1 {
                let reach_r = (body_radius * 0.65).max(8.0);
                if d_wp <= reach_r {
                    path.waypoints.pop_front();
                } else {
                    break;
                }
            } else {
                let next_wp = path.waypoints[1];
                let reach_r = (body_radius * 0.9).max(14.0);
                let avoid_transit = extra_cell_cost(pos) == 0 && extra_cell_cost(next_wp) == 0;
                let can_pop = d_wp <= 6.0
                    || (d_wp <= reach_r
                        && nav.line_of_sight_clear_filtered(pos, next_wp, body_radius, &|p| {
                            is_forbidden(p) || (avoid_transit && extra_cell_cost(p) > 0)
                        }));
                if can_pop {
                    path.waypoints.pop_front();
                } else {
                    break;
                }
            }
        }

        path.waypoints.front().copied().unwrap_or(goal)
    };
    let delta = target - pos;
    let dist = delta.length();
    if dist <= 0.5 {
        return (pos, Vec2::ZERO);
    }
    let mut dir = delta / dist;

    // When stuck against live traffic (including along a lake shoreline or building wall in transit
    // where one side is blocked and the other side is open), pick a clearance-verified perpendicular
    // sidestep. Skip when docking right against a solid destination building so drones never bounce
    // sideways off their delivery face.
    if stuck_detected {
        let here_clear = nav.exact_clearance(pos);
        let near_solid_goal =
            pos.distance(goal) <= body_radius + 110.0 && nav.exact_clearance(goal) < body_radius;
        if here_clear >= body_radius + 3.0 || !near_solid_goal {
            let right = Vec2::new(dir.y, -dir.x);
            let probe = body_radius + 14.0;
            let mid_probe = probe * 0.5;
            let side_clearance = |side_dir: Vec2| -> f32 {
                let mid = pos + side_dir * mid_probe;
                let far = pos + side_dir * probe;
                if is_forbidden(mid) || is_forbidden(far) {
                    return -999.0;
                }
                nav.exact_clearance(mid).min(nav.exact_clearance(far))
            };
            let right_clear = side_clearance(right);
            let left_clear = side_clearance(-right);
            let min_side = body_radius + 3.0;
            if right_clear >= min_side || left_clear >= min_side {
                path.sidestep_timer = 0.65;
                if right_clear >= min_side && left_clear < min_side {
                    path.sidestep_sign = 1.0;
                } else if left_clear >= min_side && right_clear < min_side {
                    path.sidestep_sign = -1.0;
                } else if (right_clear - left_clear).abs() > 6.0 {
                    path.sidestep_sign = if right_clear > left_clear { 1.0 } else { -1.0 };
                } else {
                    path.sidestep_sign = -path.sidestep_sign;
                }
            } else {
                path.sidestep_timer = 0.0;
            }
        } else {
            path.sidestep_timer = 0.0;
        }
    }

    // Blend tangential sidestep only while the sidestep side remains clear of buildings & hostile zone
    if path.sidestep_timer > 0.0 {
        let right = Vec2::new(dir.y, -dir.x) * path.sidestep_sign;
        let probe = pos + right * (body_radius + 10.0);
        if !is_forbidden(probe) && nav.exact_clearance(probe) >= body_radius + 1.5 {
            dir = (dir * 0.50 + right * 0.86).normalize_or_zero();
        } else {
            path.sidestep_timer = 0.0;
        }
    }

    let step = (speed * dt).min(dist.max(speed * dt * 0.5));
    let mut next_pos = clamp_to_map(pos + dir * step, cfg, body_radius + 4.0);
    if !is_forbidden(pos) && is_forbidden(next_pos) {
        // Hard guard: never cross from friendly side into hostile territory in a single step
        path.sidestep_timer = 0.0;
        path.waypoints.clear();
        next_pos = pos;
        dir = Vec2::ZERO;
    }
    (next_pos, dir)
}

use crate::perf::{PerfCollector, PerfScope};

/// SystemSet grouping `update_nav_grid` and its perf wrappers so `WaterPlugin` can order strictly
/// before navigation grid refresh without overlapping timers.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct NavGridSet;

pub struct NavPlugin;

impl Plugin for NavPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<HoldFrontMaskCache>()
            .add_systems(Startup, init_nav_grid)
            .add_observer(on_match_reset_nav)
            .add_systems(
                FixedUpdate,
                update_nav_grid.in_set(SimSet::Spatial).in_set(NavGridSet),
            )
            .add_systems(FixedUpdate, resolve_collisions.in_set(SimSet::Physics));
    }
}

fn init_nav_grid(mut commands: Commands, cfg: Res<GameConfig>) {
    commands.insert_resource(NavGrid::new(&cfg));
}

fn on_match_reset_nav(
    _trigger: On<MatchResetWorld>,
    cfg: Res<GameConfig>,
    mut nav: ResMut<NavGrid>,
    mut hold_masks: ResMut<HoldFrontMaskCache>,
) {
    *nav = NavGrid::new(&cfg);
    hold_masks.clear();
}

type NavGridDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Transform,
        &'static BodyRadius,
        &'static Health,
        Option<&'static Power>,
        Option<&'static Fuel>,
        Option<&'static HubState>,
        Option<&'static WorkerTask>,
        Option<&'static AerialFlight>,
        Option<&'static CarriedBy>,
        Has<RailSnapped>,
    ),
    With<Drone>,
>;

#[allow(clippy::too_many_arguments)]
pub(crate) fn update_nav_grid(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    mut nav: ResMut<NavGrid>,
    bldgs_q: Query<(&Building, &Transform, &BodyRadius, Option<&BodyHalfExtents>)>,
    drones_q: NavGridDroneQuery,
    waters_q: Query<&WaterTile>,
    changed_water: Query<(), Changed<WaterTile>>,
    mut removed_water: RemovedComponents<WaterTile>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimNavGrid));
    let water_changed = !changed_water.is_empty() || removed_water.read().next().is_some();
    nav.refresh_timer += time.delta_secs();
    if !water_changed && nav.has_built && nav.refresh_timer < 0.20 {
        return;
    }
    nav.refresh_timer = 0.0;

    let mut circle_obstacles: Vec<(Vec2, f32)> = Vec::new();
    let mut box_obstacles: Vec<(Vec2, Vec2)> = Vec::new();
    for (bldg, tf, br, half_opt) in bldgs_q.iter() {
        // Trenches, Transport Lines, and Pipes are passable ground structures, not solid walls.
        // RecyclingPlants and FuelingStations have a solid impassable 2x2 left structure
        // and 4 passable 1x1 bays on the right; LaunchStations have a solid impassable 1x2
        // leftmost structure and 6 passable 1x1 launch pads on the right.
        if bldg.kind == BuildingKind::RecyclingPlant {
            box_obstacles.push(BuildingKind::recycling_solid_box(
                tf.translation.truncate(),
                &cfg,
            ));
        } else if bldg.kind == BuildingKind::FuelingStation {
            box_obstacles.push(BuildingKind::fueling_solid_box(
                tf.translation.truncate(),
                &cfg,
            ));
        } else if bldg.kind == BuildingKind::LaunchStation {
            box_obstacles.push(BuildingKind::launch_station_solid_box(
                tf.translation.truncate(),
                &cfg,
            ));
        } else if !matches!(
            bldg.kind,
            BuildingKind::Trench | BuildingKind::TransportLine | BuildingKind::Pipe
        ) {
            if let Some(half) = half_opt {
                box_obstacles.push((tf.translation.truncate(), half.0));
            } else {
                circle_obstacles.push((tf.translation.truncate(), br.0));
            }
        }
    }
    for (tf, br, health, power, fuel, hub, worker, aerial, carried, is_rail_snapped) in
        drones_q.iter()
    {
        if carried.is_some()
            || health.is_destroyed()
            || aerial.is_some_and(|af| af.is_airborne() || af.parked_on_pad)
        {
            continue;
        }
        let is_building_hub = hub.is_some_and(|h| h.mode == HubMode::Building);
        let is_immobile_drone = drone_is_offline(power, fuel)
            || health.is_disabled(&cfg.health)
            || worker.is_some_and(|w| matches!(w.state, WorkerBehavior::Parked(_)));

        // Rail-snapped Transport Drones are unpushable (`inv_mass = 0`) and move strictly via
        // `move_along_line` (never `NavGrid`), so register them as solid obstacles so other
        // drones route smoothly around them instead of colliding and oscillating.
        if is_building_hub {
            box_obstacles.push((tf.translation.truncate(), hub_half_extents(&cfg)));
        } else if is_immobile_drone || is_rail_snapped {
            circle_obstacles.push((tf.translation.truncate(), br.0));
        }
    }
    if water_changed || !nav.has_built {
        let water_cells: Vec<(i32, i32)> = waters_q
            .iter()
            .filter(|w| w.remaining > WATER_DRY_EPS)
            .map(|w| w.cell)
            .collect();
        nav.rebuild_from_shapes_and_optional_water(
            &circle_obstacles,
            &box_obstacles,
            Some(&water_cells),
        );
    } else {
        nav.rebuild_from_shapes_and_optional_water(&circle_obstacles, &box_obstacles, None);
    }
}

fn size_weight(size: SizeClass) -> f32 {
    match size {
        SizeClass::Small => 1.0,
        SizeClass::Medium => 2.5,
        SizeClass::Large => 4.0,
        SizeClass::VeryLarge => 10.0,
    }
}

type CollisionBuildingQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Building,
        &'static Transform,
        &'static BodyRadius,
        Option<&'static BodyHalfExtents>,
    ),
    Without<Drone>,
>;

type CollisionDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Drone,
        &'static mut Transform,
        &'static BodyRadius,
        &'static Health,
        Option<&'static Power>,
        Option<&'static Fuel>,
        &'static MovementFlag,
        Option<&'static HubState>,
        Option<&'static WorkerTask>,
        Option<&'static AerialFlight>,
        Option<&'static CarriedBy>,
        Has<RailSnapped>,
    ),
    Without<Building>,
>;

/// Resolves unit-vs-unit, unit-vs-building, and ground-unit-vs-water collisions so units never
/// drive through buildings, other units, or impassable bodies of water.
fn resolve_collisions(
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    nav: Res<NavGrid>,
    mut buckets: Local<HashMap<(i32, i32), Vec<usize>>>,
    bldgs_q: CollisionBuildingQuery,
    mut drones_q: CollisionDroneQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimCollisions));
    // Collect solid buildings (axis-aligned boxes) + deployed Hubs (circles)
    let mut solid_circles: Vec<(Vec2, f32)> = Vec::new();
    let mut solid_boxes: Vec<(Vec2, Vec2)> = Vec::new();
    for (bldg, tf, br, half_opt) in bldgs_q.iter() {
        if bldg.kind == BuildingKind::RecyclingPlant {
            solid_boxes.push(BuildingKind::recycling_solid_box(
                tf.translation.truncate(),
                &cfg,
            ));
        } else if bldg.kind == BuildingKind::FuelingStation {
            solid_boxes.push(BuildingKind::fueling_solid_box(
                tf.translation.truncate(),
                &cfg,
            ));
        } else if bldg.kind == BuildingKind::LaunchStation {
            solid_boxes.push(BuildingKind::launch_station_solid_box(
                tf.translation.truncate(),
                &cfg,
            ));
        } else if !matches!(
            bldg.kind,
            BuildingKind::Trench | BuildingKind::TransportLine | BuildingKind::Pipe
        ) {
            if let Some(half) = half_opt {
                solid_boxes.push((tf.translation.truncate(), half.0));
            } else {
                solid_circles.push((tf.translation.truncate(), br.0));
            }
        }
    }

    struct MobileUnit {
        entity: Entity,
        pos: Vec2,
        heading: Vec2,
        radius: f32,
        inv_mass: f32,
        is_moving: bool,
        rail_locked: bool,
        is_ground: bool,
    }

    let mut mobiles: Vec<MobileUnit> = Vec::new();
    for (
        entity,
        drone,
        tf,
        br,
        health,
        power,
        fuel,
        mflag,
        hub,
        worker,
        aerial,
        carried,
        is_rail_snapped,
    ) in drones_q.iter()
    {
        if carried.is_some()
            || health.is_destroyed()
            || aerial.is_some_and(|af| af.is_airborne() || af.parked_on_pad)
        {
            continue;
        }
        let pos = tf.translation.truncate();
        if hub.is_some_and(|h| h.mode == HubMode::Building) {
            solid_boxes.push((pos, hub_half_extents(&cfg)));
            continue;
        }
        let offline = drone_is_offline(power, fuel);
        let rail_locked = is_rail_snapped && !health.is_disabled(&cfg.health) && !offline;
        // Rail-locked Transport Drones cannot be pushed off their Transport Line (`inv_mass = 0.0`).
        // Offline/disabled/parked units resist being shoved heavily, but yield a tiny bit
        // so live drones can never permanently wedge in a doorway.
        let is_stationed_sorter = worker
            .is_some_and(|w| matches!(w.state, WorkerBehavior::SortingScrap { .. }))
            && !(mflag.moved || mflag.last_moved);
        let inv_mass = if rail_locked {
            0.0
        } else if health.is_disabled(&cfg.health)
            || worker.is_some_and(|w| matches!(w.state, WorkerBehavior::Parked(_)))
            || is_stationed_sorter
        {
            0.03
        } else if offline {
            0.08
        } else {
            1.0 / size_weight(drone.kind.size_class())
        };
        let heading = (tf.rotation * Vec3::X).truncate().normalize_or_zero();
        mobiles.push(MobileUnit {
            entity,
            pos,
            heading,
            radius: br.0,
            inv_mass,
            is_moving: mflag.moved || mflag.last_moved,
            rail_locked,
            is_ground: drone.kind.is_ground_unit(),
        });
    }

    // 2 iterations of unit-vs-unit separation + unit-vs-building projection
    let cell_size = 56.0;
    for _iter in 0..2 {
        for list in buckets.values_mut() {
            list.clear();
        }
        for (i, u) in mobiles.iter().enumerate() {
            let cx = (u.pos.x / cell_size).floor() as i32;
            let cy = (u.pos.y / cell_size).floor() as i32;
            buckets.entry((cx, cy)).or_default().push(i);
        }

        let len = mobiles.len();
        for i in 0..len {
            let (pi, ri, imi) = (mobiles[i].pos, mobiles[i].radius, mobiles[i].inv_mass);
            let cx = (pi.x / cell_size).floor() as i32;
            let cy = (pi.y / cell_size).floor() as i32;

            for dy in -1..=1 {
                for dx in -1..=1 {
                    let Some(list) = buckets.get(&(cx + dx, cy + dy)) else {
                        continue;
                    };
                    for &j in list {
                        if j <= i {
                            continue;
                        }
                        let (pj, rj, imj) =
                            (mobiles[j].pos, mobiles[j].radius, mobiles[j].inv_mass);
                        let both_moving = mobiles[i].is_moving && mobiles[j].is_moving;
                        let min_dist = ri + rj + 1.0;
                        let delta = pj - pi;
                        let dist_sq = delta.length_squared();
                        if dist_sq < min_dist * min_dist {
                            let (dir, dist) = if dist_sq > 0.0001 {
                                let d = dist_sq.sqrt();
                                (delta / d, d)
                            } else {
                                let angle = ((i * 7 + j * 13) % 36) as f32 * 0.1745;
                                (Vec2::from_angle(angle), 0.0)
                            };
                            let overlap = min_dist - dist;
                            let total_im = imi + imj;
                            if total_im > 0.0 {
                                let ratio_i = imi / total_im;
                                let ratio_j = imj / total_im;
                                mobiles[i].pos -= dir * (overlap * ratio_i);
                                mobiles[j].pos += dir * (overlap * ratio_j);
                                // Apply clearance-aware passing slide ONLY when both units are actively
                                // moving head-on toward each other, so nearby drones converging on
                                // adjacent slots never spin around each other like a pinwheel.
                                let is_opposing = both_moving
                                    && mobiles[i].heading.dot(mobiles[j].heading) < -0.25
                                    && mobiles[i].heading.dot(dir) > 0.20
                                    && mobiles[j].heading.dot(-dir) > 0.20;
                                if is_opposing {
                                    let (slide_i, slide_j) = opposing_passing_slide(
                                        &nav,
                                        mobiles[i].pos,
                                        ri,
                                        ratio_i,
                                        mobiles[j].pos,
                                        rj,
                                        ratio_j,
                                        dir,
                                        overlap,
                                    );
                                    mobiles[i].pos += slide_i;
                                    mobiles[j].pos += slide_j;
                                }
                            } else if !mobiles[i].rail_locked && !mobiles[j].rail_locked {
                                mobiles[i].pos -= dir * (overlap * 0.5);
                                mobiles[j].pos += dir * (overlap * 0.5);
                            }
                        }
                    }
                }
            }
        }

        // Hard projection out of all solid buildings (boxes) & deployed Hubs (circles)
        for u in &mut mobiles {
            if u.rail_locked {
                continue;
            }
            for &(bpos, brad) in &solid_circles {
                let min_dist = u.radius + brad + 1.5;
                let delta = u.pos - bpos;
                let dist_sq = delta.length_squared();
                if dist_sq < min_dist * min_dist {
                    let dir = if dist_sq > 0.0001 {
                        delta / dist_sq.sqrt()
                    } else {
                        Vec2::X
                    };
                    u.pos = bpos + dir * min_dist;
                }
            }
            for &(bpos, bhalf) in &solid_boxes {
                let clamped = (u.pos - bpos).clamp(-bhalf, bhalf);
                let closest = bpos + clamped;
                let delta = u.pos - closest;
                let dist_sq = delta.length_squared();
                let min_dist = u.radius + 1.5;
                if dist_sq <= 0.0001 {
                    let rel = u.pos - bpos;
                    let dx = bhalf.x - rel.x.abs();
                    let dy = bhalf.y - rel.y.abs();
                    if dx <= dy {
                        let sign = if rel.x >= 0.0 { 1.0 } else { -1.0 };
                        u.pos.x = bpos.x + sign * (bhalf.x + min_dist);
                    } else {
                        let sign = if rel.y >= 0.0 { 1.0 } else { -1.0 };
                        u.pos.y = bpos.y + sign * (bhalf.y + min_dist);
                    }
                } else if dist_sq < min_dist * min_dist {
                    u.pos = closest + (delta / dist_sq.sqrt()) * min_dist;
                }
            }
            if u.is_ground && nav.water_tile_count > 0 {
                let g = nav.build_grid_size;
                let whalf = Vec2::splat(g * 0.5);
                let r_cells = (((u.radius + 2.0) / g).ceil() as i32).clamp(1, 2);
                let gx = (u.pos.x / g).floor() as i32;
                let gy = (u.pos.y / g).floor() as i32;
                let min_dist = u.radius + 1.5;
                let mut deeply_submerged = false;
                for dy in -r_cells..=r_cells {
                    for dx in -r_cells..=r_cells {
                        let cx = gx + dx;
                        let cy = gy + dy;
                        if !nav.is_water_cell(cx, cy) {
                            continue;
                        }
                        let wpos = Vec2::new((cx as f32 + 0.5) * g, (cy as f32 + 0.5) * g);
                        let clamped = (u.pos - wpos).clamp(-whalf, whalf);
                        let closest = wpos + clamped;
                        let delta = u.pos - closest;
                        let dist_sq = delta.length_squared();
                        if dist_sq <= 0.0001 {
                            deeply_submerged = true;
                        } else if dist_sq < min_dist * min_dist {
                            u.pos = closest + (delta / dist_sq.sqrt()) * min_dist;
                        }
                    }
                }
                if deeply_submerged {
                    u.pos = nav.nearest_clear_point(u.pos, u.radius, None);
                }
            }
            u.pos = clamp_to_map(u.pos, &cfg, u.radius + 4.0);
        }
    }

    for u in mobiles {
        if let Ok((_, _, mut tf, _, _, _, _, _, _, _, _, _, _)) = drones_q.get_mut(u.entity) {
            tf.translation.x = u.pos.x;
            tf.translation.y = u.pos.y;
        }
    }
}

/// Computes lateral passing offsets `(delta_i, delta_j)` for two actively opposing colliding units.
/// Uses the standard right-hand rule in open space, and shifts the passing slide onto the open-side
/// unit along shorelines/walls so neither unit gets shoved into water or solid geometry only to
/// bounce straight back into a head-on deadlock.
#[allow(clippy::too_many_arguments)]
fn opposing_passing_slide(
    nav: &NavGrid,
    pi: Vec2,
    ri: f32,
    ratio_i: f32,
    pj: Vec2,
    rj: f32,
    ratio_j: f32,
    dir: Vec2,
    overlap: f32,
) -> (Vec2, Vec2) {
    let right_slide = Vec2::new(dir.y, -dir.x);
    let slide_mag = (overlap * 0.85).max(1.5);
    let probe = ri.max(rj) + 10.0;
    let need_i = ri + 3.0;
    let need_j = rj + 3.0;

    let ci_pos = nav.exact_clearance(pi + right_slide * probe);
    let cj_neg = nav.exact_clearance(pj - right_slide * probe);
    let i_right_ok = ci_pos >= need_i && ratio_i > 0.0;
    let j_right_ok = cj_neg >= need_j && ratio_j > 0.0;

    let asym_i = (ratio_i * 2.0).min(1.0) * 1.45;
    let asym_j = (ratio_j * 2.0).min(1.0) * 1.45;

    if i_right_ok && j_right_ok {
        (
            right_slide * (slide_mag * ratio_i),
            -right_slide * (slide_mag * ratio_j),
        )
    } else if !i_right_ok && j_right_ok {
        (Vec2::ZERO, -right_slide * (slide_mag * asym_j))
    } else if i_right_ok && !j_right_ok {
        (right_slide * (slide_mag * asym_i), Vec2::ZERO)
    } else {
        let ci_neg = nav.exact_clearance(pi - right_slide * probe);
        let cj_pos = nav.exact_clearance(pj + right_slide * probe);
        let i_left_ok = ci_neg >= need_i && ratio_i > 0.0;
        let j_left_ok = cj_pos >= need_j && ratio_j > 0.0;
        if i_left_ok && j_left_ok {
            (
                -right_slide * (slide_mag * ratio_i),
                right_slide * (slide_mag * ratio_j),
            )
        } else if i_left_ok {
            (-right_slide * (slide_mag * asym_i), Vec2::ZERO)
        } else if j_left_ok {
            (Vec2::ZERO, right_slide * (slide_mag * asym_j))
        } else {
            (
                right_slide * (slide_mag * 0.5 * ratio_i),
                -right_slide * (slide_mag * 0.5 * ratio_j),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project_out_of_buildings(pos: Vec2, body_radius: f32, buildings: &[(Vec2, f32)]) -> Vec2 {
        let mut p = pos;
        for _ in 0..2 {
            for &(bpos, brad) in buildings {
                let min_dist = body_radius + brad + 1.5;
                let delta = p - bpos;
                let dist_sq = delta.length_squared();
                if dist_sq < min_dist * min_dist {
                    let dir = if dist_sq > 0.0001 {
                        delta / dist_sq.sqrt()
                    } else {
                        Vec2::X
                    };
                    p = bpos + dir * min_dist;
                }
            }
        }
        p
    }

    #[test]
    fn transport_escapes_pinch_between_hub_and_power_plant_without_oscillating() {
        let cfg = GameConfig::load_from_disk();
        let hub_r = cfg.drones.hub.body_radius; // 36
        let pp_r = cfg.buildings.power_plant.radius; // 28
        let tr_r = cfg.drones.transport.body_radius; // 11
        let tr_speed = cfg.drones.transport.speed; // 112

        // Narrow unpassable pinch (~20 units gap) between Hub above and Power Plant below-left,
        // plus a second Power Plant to the left (matching user's base layout).
        let buildings = vec![
            (Vec2::new(0.0, 42.0), hub_r),
            (Vec2::new(-6.0, -42.0), pp_r),
            (Vec2::new(-82.0, -48.0), pp_r),
        ];

        let mut nav = NavGrid::new(&cfg);
        nav.rebuild_from_obstacles(&buildings);

        let mut pos = project_out_of_buildings(Vec2::new(22.0, -4.0), tr_r, &buildings);
        let goal = Vec2::new(-200.0, 0.0);
        let mut path = NavPath::default();

        let dt = 1.0 / 60.0;
        for _ in 0..(60 * 12) {
            if pos.distance(goal) <= 18.0 {
                break;
            }
            let (next, _) = steer_with_nav(&nav, &mut path, pos, goal, tr_speed, dt, &cfg, tr_r);
            pos = project_out_of_buildings(next, tr_r, &buildings);
        }

        assert!(
            pos.distance(goal) <= 18.0,
            "Transport wedged/oscillated between Hub and Power Plant! Final pos={:?}, goal={:?}",
            pos,
            goal
        );
    }

    #[test]
    fn transport_reaches_building_center_across_tight_hub_power_plant_gap() {
        let cfg = GameConfig::load_from_disk();
        let hub_r = cfg.drones.hub.body_radius;
        let pp_r = cfg.buildings.power_plant.radius;
        let wh_r = cfg.buildings.warehouse.radius;
        let tr_r = cfg.drones.transport.body_radius;
        let tr_speed = cfg.drones.transport.speed;

        let warehouse_pos = Vec2::new(-180.0, -10.0);
        let buildings = vec![
            (Vec2::new(0.0, 42.0), hub_r),
            (Vec2::new(-6.0, -42.0), pp_r),
            (Vec2::new(-82.0, -48.0), pp_r),
            (warehouse_pos, wh_r),
        ];

        let mut nav = NavGrid::new(&cfg);
        nav.rebuild_from_obstacles(&buildings);

        let mut pos = project_out_of_buildings(Vec2::new(22.0, -4.0), tr_r, &buildings);
        let interact_dist = wh_r + tr_r + 16.0;
        let mut path = NavPath::default();

        let dt = 1.0 / 60.0;
        for _ in 0..(60 * 12) {
            if pos.distance(warehouse_pos) <= interact_dist {
                break;
            }
            let (next, _) = steer_with_nav(
                &nav,
                &mut path,
                pos,
                warehouse_pos,
                tr_speed,
                dt,
                &cfg,
                tr_r,
            );
            pos = project_out_of_buildings(next, tr_r, &buildings);
        }

        assert!(
            pos.distance(warehouse_pos) <= interact_dist,
            "Transport failed to reach warehouse across Hub/PP pinch! Final pos={:?}, dist={:.1}",
            pos,
            pos.distance(warehouse_pos)
        );
    }

    #[test]
    fn recharge_drone_escapes_narrow_smelter_pocket_for_near_and_far_targets() {
        let cfg = GameConfig::load_from_disk();
        let sm_r = cfg.buildings.smelter.radius;
        let rc_r = cfg.drones.tanker.body_radius;
        let rc_speed = cfg.drones.tanker.speed;

        // Two Smelters placed 80u apart on the 40u grid (gap = 24u, too narrow for body_radius 18u)
        let buildings = vec![(Vec2::new(-40.0, 0.0), sm_r), (Vec2::new(40.0, 0.0), sm_r)];
        let mut nav = NavGrid::new(&cfg);
        nav.rebuild_from_obstacles(&buildings);

        // Case 1: nearby unit directly on the opposite side of the Smelter pair
        let near_goal = Vec2::new(0.0, 160.0);
        let mut pos = project_out_of_buildings(Vec2::new(0.0, -28.0), rc_r, &buildings);
        let mut path = NavPath::default();
        let dt = 1.0 / 60.0;
        for _ in 0..(60 * 10) {
            if pos.distance(near_goal) <= 45.0 {
                break;
            }
            let (next, _) =
                steer_with_nav(&nav, &mut path, pos, near_goal, rc_speed, dt, &cfg, rc_r);
            pos = project_out_of_buildings(next, rc_r, &buildings);
        }
        assert!(
            pos.distance(near_goal) <= 45.0,
            "Recharge drone got stuck between Smelters for near goal! Final pos={:?}",
            pos
        );

        // Case 2: very distant cross-map unit (would exceed A* expansion cap and previously fell back to straight line!)
        let far_goal = Vec2::new(0.0, 2200.0);
        let mut pos_far = project_out_of_buildings(Vec2::new(0.0, -28.0), rc_r, &buildings);
        let mut path_far = NavPath::default();
        for _ in 0..(60 * 8) {
            if pos_far.y > 120.0 {
                break;
            }
            let (next, _) = steer_with_nav(
                &nav,
                &mut path_far,
                pos_far,
                far_goal,
                rc_speed,
                dt,
                &cfg,
                rc_r,
            );
            pos_far = project_out_of_buildings(next, rc_r, &buildings);
        }
        assert!(
            pos_far.y > 120.0,
            "Recharge drone got stuck between Smelters for far goal! Final pos={:?}",
            pos_far
        );
    }

    #[test]
    fn constructor_routes_around_rail_snapped_transporter_above_warehouses_without_oscillating() {
        let cfg = GameConfig::load_from_disk();
        let g = cfg.map.build_grid_size; // 40.0
        let c_r = cfg.drones.constructor.body_radius;
        let c_speed = cfg.drones.constructor.speed;
        let t_r = cfg.drones.transport.body_radius;

        // Reproduces two flush 2x2 Warehouses with a RailSnapped Transporter sitting directly
        // above the left Warehouse and a Constructor pinched to its left trying to reach the Hub.
        let boxes = vec![
            (Vec2::new(-3.0 * g, 0.0), Vec2::splat(g)),
            (Vec2::new(-g, 0.0), Vec2::splat(g)),
        ];
        let rail_transporter = Vec2::new(-2.5 * g, 1.5 * g);
        let circles = vec![(rail_transporter, t_r)];

        let mut nav = NavGrid::new(&cfg);
        nav.rebuild_from_shapes(&circles, &boxes);

        let hub_goal = Vec2::new(3.5 * g, -4.0 * g);
        let mut pos = Vec2::new(-3.15 * g, 1.35 * g);
        let mut path = NavPath::default();
        let dt = 1.0 / 20.0;

        for _ in 0..(20 * 10) {
            if pos.distance(hub_goal) <= cfg.power.hub_service_radius * 0.72 {
                break;
            }
            let (next, _) = steer_with_nav(&nav, &mut path, pos, hub_goal, c_speed, dt, &cfg, c_r);
            // Simulate immovable rail-snapped transporter + solid warehouses
            let mut p = next;
            let delta = p - rail_transporter;
            let min_d = c_r + t_r + 1.0;
            if delta.length() < min_d {
                p = rail_transporter + delta.normalize_or_zero() * min_d;
            }
            for &(bpos, bhalf) in &boxes {
                let clamped = (p - bpos).clamp(-bhalf, bhalf);
                let closest = bpos + clamped;
                let d = p - closest;
                if d.length() < c_r + 1.5 {
                    p = closest + d.normalize_or_zero() * (c_r + 1.5);
                }
            }
            pos = p;
        }

        assert!(
            pos.distance(hub_goal) <= cfg.power.hub_service_radius * 0.72,
            "Constructor oscillated instead of routing around rail-snapped transporter to Hub! Final pos={pos:?}"
        );
    }

    #[test]
    fn hold_front_mask_matches_exact_predicates_and_budget_staggers_astar_with_backoff() {
        use crate::battle_groups::{BattleGroup, BattleGroupsState, sector_cell_center};

        let cfg = GameConfig::load_from_disk();
        let mut nav = NavGrid::new(&cfg);
        let wall = vec![(Vec2::new(0.0, 0.0), Vec2::new(30.0, 180.0))];
        nav.rebuild_from_shapes(&[], &wall);

        // 1. HoldFrontMask matches exact FactionHoldFront predicates at cell centers
        let blue_hub = Vec2::new(-cfg.map.width * 0.4, 0.0);
        let red_hub = Vec2::new(cfg.map.width * 0.4, 0.0);
        let mut bgs = BattleGroupsState::new();
        bgs.blue_groups.push(BattleGroup::new(1, Faction::Blue));
        assert!(bgs.set_group_hold_line(
            Faction::Blue,
            1,
            vec![(10, 4), (10, 5)],
            Some(blue_hub),
            &cfg
        ));
        let hold_front = bgs
            .build_faction_hold_front(Faction::Blue, Some(red_hub), Vec2::X, &cfg)
            .unwrap();
        let hash = bgs.faction_hold_constraint_hash(Faction::Blue);
        let rear_clear = cfg.territory.heavy_offset_behind + 38.0;

        let mut mask = HoldFrontMask::default();
        mask.sync(&nav, &hold_front, hash, rear_clear);

        let anchor = sector_cell_center((10, 4), &cfg);
        for dx in [-400.0_f32, -120.0, -40.0, 0.0, 40.0, 200.0] {
            for dy in [-300.0_f32, 0.0, 300.0] {
                let p = mask.cell_center_for(anchor + Vec2::new(dx, dy));
                assert_eq!(
                    mask.is_forbidden(p),
                    hold_front.is_beyond(p),
                    "HoldFrontMask::is_forbidden mismatch at {p:?}"
                );
                if !hold_front.is_beyond(p) {
                    assert_eq!(
                        mask.is_transit_band(p),
                        hold_front.is_in_frontline_transit_band(p, rear_clear),
                        "HoldFrontMask::is_transit_band mismatch at {p:?}"
                    );
                }
            }
        }

        // 2. Deterministic A* expansion budget defers search when budget == 0 and deducts actual
        //    expanded nodes when budget > 0
        let start = Vec2::new(-160.0, 0.0);
        let goal = Vec2::new(160.0, 0.0);
        let mut path = NavPath::default();
        let mut zero_budget = 0usize;
        let _ = steer_with_nav_budget(
            &nav,
            &mut path,
            start,
            goal,
            100.0,
            0.05,
            &cfg,
            10.0,
            Some(&mut zero_budget),
        );
        assert!(
            path.waypoints.is_empty(),
            "A* search must be deferred when per-tick expansion budget is 0"
        );
        let mut exp_budget = 6_000usize;
        let _ = steer_with_nav_budget(
            &nav,
            &mut path,
            start,
            goal,
            100.0,
            0.05,
            &cfg,
            10.0,
            Some(&mut exp_budget),
        );
        assert!(
            exp_budget < 6_000,
            "A* search must deduct expanded nodes from the tick budget"
        );
        assert!(
            !path.waypoints.is_empty(),
            "Deferred path must compute waypoints once budget is available"
        );

        // 3. Repeated stuck repaths apply exponential backoff on repath_timer (0.5s -> 1.0s -> 2.0s)
        path.last_check_pos = start;
        path.repath_timer = 0.0;
        path.stuck_timer = 0.30;
        let _ = steer_with_nav_budget(&nav, &mut path, start, goal, 100.0, 0.05, &cfg, 10.0, None);
        assert_eq!(path.stuck_repath_streak, 1);
        assert!((path.repath_timer - 0.50).abs() < 0.01);

        path.repath_timer = 0.0;
        path.stuck_timer = 0.30;
        let _ = steer_with_nav_budget(&nav, &mut path, start, goal, 100.0, 0.05, &cfg, 10.0, None);
        assert_eq!(path.stuck_repath_streak, 2);
        assert!((path.repath_timer - 1.00).abs() < 0.01);

        path.repath_timer = 0.0;
        path.stuck_timer = 0.30;
        let _ = steer_with_nav_budget(&nav, &mut path, start, goal, 100.0, 0.05, &cfg, 10.0, None);
        assert_eq!(path.stuck_repath_streak, 3);
        assert!((path.repath_timer - 2.00).abs() < 0.01);
    }

    #[test]
    fn opposing_drones_pass_cleanly_along_lake_shoreline_and_promontory() {
        let cfg = GameConfig::load_from_disk();
        let g = cfg.map.build_grid_size;
        let r = cfg.drones.light_combat.body_radius;
        let speed = cfg.drones.light_combat.speed;

        // Build a lake with an irregular NE promontory (matching the shoreline pinch where two
        // opposing Red Light Combat drones previously locked nose-to-nose).
        let mut water_cells = Vec::new();
        for gy in -5..=0 {
            for gx in -5..=0 {
                water_cells.push((gx, gy));
            }
        }
        // NE promontory jutting north at gx=0, gy=1 and east at gx=1, gy=-1..=0
        water_cells.push((0, 1));
        water_cells.push((1, 0));
        water_cells.push((1, -1));

        let mut nav = NavGrid::new(&cfg);
        nav.rebuild_from_shapes_and_water(&[], &[], &water_cells);

        let project_water = |mut p: Vec2| -> Vec2 {
            let whalf = Vec2::splat(g * 0.5);
            let gx = (p.x / g).floor() as i32;
            let gy = (p.y / g).floor() as i32;
            let min_dist = r + 1.5;
            for dy in -2..=2 {
                for dx in -2..=2 {
                    let cx = gx + dx;
                    let cy = gy + dy;
                    if !nav.is_water_cell(cx, cy) {
                        continue;
                    }
                    let wpos = Vec2::new((cx as f32 + 0.5) * g, (cy as f32 + 0.5) * g);
                    let clamped = (p - wpos).clamp(-whalf, whalf);
                    let closest = wpos + clamped;
                    let delta = p - closest;
                    let dist_sq = delta.length_squared();
                    if dist_sq > 0.0001 && dist_sq < min_dist * min_dist {
                        p = closest + (delta / dist_sq.sqrt()) * min_dist;
                    }
                }
            }
            p
        };

        let run_pair = |mut pa: Vec2, ga: Vec2, mut pb: Vec2, gb: Vec2| -> (Vec2, Vec2) {
            let mut path_a = NavPath::default();
            let mut path_b = NavPath::default();
            let mut ha = (ga - pa).normalize_or_zero();
            let mut hb = (gb - pb).normalize_or_zero();
            let dt = 1.0 / 30.0;
            let min_dist = r * 2.0 + 1.0;

            for _ in 0..(30 * 14) {
                if pa.distance(ga) <= 14.0 && pb.distance(gb) <= 14.0 {
                    break;
                }
                let moving_a = pa.distance(ga) > 14.0;
                let moving_b = pb.distance(gb) > 14.0;
                if moving_a {
                    let (next, dir) = steer_with_nav(&nav, &mut path_a, pa, ga, speed, dt, &cfg, r);
                    pa = next;
                    if dir.length_squared() > 0.01 {
                        ha = dir;
                    }
                }
                if moving_b {
                    let (next, dir) = steer_with_nav(&nav, &mut path_b, pb, gb, speed, dt, &cfg, r);
                    pb = next;
                    if dir.length_squared() > 0.01 {
                        hb = dir;
                    }
                }

                // Run the exact 2-iteration collision + shoreline-aware passing slide + water projection
                for _ in 0..2 {
                    let delta = pb - pa;
                    let dist_sq = delta.length_squared();
                    if dist_sq < min_dist * min_dist {
                        let (dir, dist) = if dist_sq > 0.0001 {
                            let d = dist_sq.sqrt();
                            (delta / d, d)
                        } else {
                            (Vec2::X, 0.0)
                        };
                        let overlap = min_dist - dist;
                        pa -= dir * (overlap * 0.5);
                        pb += dir * (overlap * 0.5);
                        let is_opposing = moving_a
                            && moving_b
                            && ha.dot(hb) < -0.25
                            && ha.dot(dir) > 0.20
                            && hb.dot(-dir) > 0.20;
                        if is_opposing {
                            let (si, sj) =
                                opposing_passing_slide(&nav, pa, r, 0.5, pb, r, 0.5, dir, overlap);
                            pa += si;
                            pb += sj;
                        }
                    }
                    pa = project_water(pa);
                    pb = project_water(pb);
                }
            }
            (pa, pb)
        };

        // Case 1: Opposing drones rounding the NE lake promontory (blocked LOS -> A* corner)
        let a_start = Vec2::new(-1.5 * g, 2.6 * g);
        let a_goal = Vec2::new(2.8 * g, -2.5 * g);
        let b_start = Vec2::new(2.8 * g, -2.5 * g);
        let b_goal = Vec2::new(-1.5 * g, 2.6 * g);
        let (pa1, pb1) = run_pair(a_start, a_goal, b_start, b_goal);
        assert!(
            pa1.distance(a_goal) <= 18.0 && pb1.distance(b_goal) <= 18.0,
            "Opposing drones deadlocked on lake promontory: pa={pa1:?} (goal {a_goal:?}), pb={pb1:?} (goal {b_goal:?})"
        );

        // Case 2: Opposing drones hugging the straight northern shoreline (clear LOS fast-path)
        let shore_y = 1.0 * g + r + 1.5;
        let c_start = Vec2::new(-4.5 * g, shore_y);
        let c_goal = Vec2::new(-0.5 * g, shore_y);
        let d_start = Vec2::new(-0.5 * g, shore_y);
        let d_goal = Vec2::new(-4.5 * g, shore_y);
        let (pc, pd) = run_pair(c_start, c_goal, d_start, d_goal);
        assert!(
            pc.distance(c_goal) <= 18.0 && pd.distance(d_goal) <= 18.0,
            "Opposing drones deadlocked on straight shoreline: pc={pc:?} (goal {c_goal:?}), pd={pd:?} (goal {d_goal:?})"
        );
    }
}
