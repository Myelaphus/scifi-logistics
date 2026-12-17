use bevy::prelude::*;
use std::sync::Mutex;

use crate::config::GameConfig;
use crate::nav::astar::{CorridorCache, WindowedAStarScratch};
use crate::nav::hpa::{CHUNK_CELLS, HpaGraph};

/// Half-build-tile cell size (`20px` on a `40px` build grid). With origin-aligned centers
/// `wx = cx * 20 - hw`, odd cells sit on the exact centerline of every `40px` 1-tile corridor
/// (yielding full `20.0` clearance instead of `16.0`) while cutting cell count by 1.56x vs `16px`.
pub const NAV_CELL_SIZE: f32 = 20.0;
const OBSTACLE_CHUNK_PAD: f32 = 72.0;

#[inline]
pub(crate) fn box_signed_distance(p: Vec2, center: Vec2, half: Vec2) -> f32 {
    let q = (p - center).abs() - half;
    q.max(Vec2::ZERO).length() + q.x.max(q.y).min(0.0)
}

#[inline]
fn mix_u64(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

#[inline]
fn hash_circle(c: Vec2, r: f32) -> u64 {
    let qx = (c.x * 2.0).round() as i64 as u64;
    let qy = (c.y * 2.0).round() as i64 as u64;
    let qr = (r * 2.0).round() as i64 as u64;
    mix_u64(
        qx.wrapping_mul(0x9e37_79b9_7f4a_7c15)
            ^ qy.rotate_left(21)
            ^ qr.rotate_left(43)
            ^ 0x1111_2222_3333_4444,
    )
}

#[inline]
fn hash_box(c: Vec2, half: Vec2) -> u64 {
    let qx = (c.x * 2.0).round() as i64 as u64;
    let qy = (c.y * 2.0).round() as i64 as u64;
    let hx = (half.x * 2.0).round() as i64 as u64;
    let hy = (half.y * 2.0).round() as i64 as u64;
    mix_u64(
        qx.wrapping_mul(0x517c_c1b7_2722_0a95)
            ^ qy.rotate_left(17)
            ^ hx.rotate_left(33)
            ^ hy.rotate_left(49)
            ^ 0xaaaa_bbbb_cccc_dddd,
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

/// Chunked clearance-field navigation grid with incremental dirty-chunk rebuilds,
/// embedded HPA* portal graph, shared macro corridor cache, and windowed fine-grid A*.
#[derive(Resource)]
pub struct NavGrid {
    pub cols: usize,
    pub rows: usize,
    pub cell_size: f32,
    pub map_width: f32,
    pub map_height: f32,
    /// Per-cell signed distance to the nearest solid obstacle or water surface.
    pub clearance: Vec<f32>,
    /// Exact solid obstacle circles `(center, radius)`.
    pub obstacles: Vec<(Vec2, f32)>,
    /// Exact solid axis-aligned box obstacles `(center, half_extents)`.
    pub box_obstacles: Vec<(Vec2, Vec2)>,
    /// Fast flat build-grid occupancy map of active water tiles (`O(1)` lookup).
    pub build_grid_size: f32,
    pub water_half_cols: i32,
    pub water_half_rows: i32,
    pub water_cols: usize,
    pub water_rows: usize,
    pub water_cells: Vec<bool>,
    pub water_tile_count: usize,
    pub cliff_cells: Vec<bool>,
    pub cliff_tile_count: usize,
    pub road_cells: Vec<bool>,
    pub road_tile_count: usize,
    pub ramp_cells: Vec<bool>,
    pub ramp_tile_count: usize,
    pub crossing_cells: Vec<bool>,
    pub crossing_tile_count: usize,
    water_base_clearance: Vec<f32>,
    water_hash: u64,
    cliff_hash: u64,
    road_hash: u64,
    ramp_hash: u64,
    crossing_hash: u64,
    /// Per-HPA*-chunk flag: `true` if any cell in that chunk lies on a known road.
    pub(crate) chunk_has_road: Vec<bool>,
    /// Per-nav-cell travel cost multiplier (`10` = road 1.0x, `15` = default open ground when roads
    /// exist, `20` = cliff ramp, `40` = river crossing).
    pub(crate) cell_cost_mul: Vec<u8>,
    pub(crate) default_cost_mul: u8,
    pub(crate) last_terrain_version: u64,
    obstacles_hash: u64,
    /// Per-chunk obstacle hashes & spatial obstacle buckets for O(1) dirty-chunk rebuilds & lookups.
    /// `chunk_obs_hashes` tracks ALL obstacles (static + small dynamic immobile drones) for local
    /// clearance stamping; `chunk_macro_hashes` tracks ONLY static macro geometry (buildings,
    /// deployed Hubs, rail-snapped transporters, water) so disabled drones never churn HPA* portals
    /// or wipe the global `CorridorCache`.
    chunk_obs_hashes: Vec<u64>,
    chunk_macro_hashes: Vec<u64>,
    pub(crate) chunk_circles: Vec<Vec<u32>>,
    pub(crate) chunk_boxes: Vec<Vec<u32>>,
    /// Embedded hierarchical portal graph over `32x32`-cell chunks.
    pub(crate) hpa: HpaGraph,
    /// Last dirty chunk count processed (useful for diagnostics & tests).
    pub last_dirty_chunks: usize,
    pub(crate) has_built: bool,
    pub version: u64,
    pub refresh_timer: f32,
    pub(crate) scratch: Mutex<WindowedAStarScratch>,
    pub(crate) corridor_cache: Mutex<CorridorCache>,
}

impl NavGrid {
    pub fn new(cfg: &GameConfig) -> Self {
        let cell_size = NAV_CELL_SIZE;
        let cols = (cfg.map.width / cell_size).ceil() as usize + 1;
        let rows = (cfg.map.height / cell_size).ceil() as usize + 1;
        let total = cols * rows;
        let g = cfg.map.build_grid_size.max(8.0);
        let water_half_cols = ((cfg.map.width * 0.5) / g).ceil() as i32 + 2;
        let water_half_rows = ((cfg.map.height * 0.5) / g).ceil() as i32 + 2;
        let water_cols = (water_half_cols * 2 + 1) as usize;
        let water_rows = (water_half_rows * 2 + 1) as usize;
        let hpa = HpaGraph::new(cols, rows);
        let num_chunks = hpa.chunk_cols * hpa.chunk_rows;
        let hw = cfg.map.width * 0.5;
        let hh = cfg.map.height * 0.5;
        let mut base_clear = vec![999.0; total];
        for cy in 0..rows {
            let wy = cy as f32 * cell_size - hh;
            let dy_edge = (hh - wy.abs()).max(0.0);
            let r_off = cy * cols;
            for cx in 0..cols {
                let wx = cx as f32 * cell_size - hw;
                let dx_edge = (hw - wx.abs()).max(0.0);
                base_clear[r_off + cx] = dx_edge.min(dy_edge).min(999.0);
            }
        }
        Self {
            cols,
            rows,
            cell_size,
            map_width: cfg.map.width,
            map_height: cfg.map.height,
            clearance: base_clear.clone(),
            obstacles: Vec::new(),
            box_obstacles: Vec::new(),
            build_grid_size: g,
            water_half_cols,
            water_half_rows,
            water_cols,
            water_rows,
            water_cells: vec![false; water_cols * water_rows],
            water_tile_count: 0,
            cliff_cells: vec![false; water_cols * water_rows],
            cliff_tile_count: 0,
            road_cells: vec![false; water_cols * water_rows],
            road_tile_count: 0,
            ramp_cells: vec![false; water_cols * water_rows],
            ramp_tile_count: 0,
            crossing_cells: vec![false; water_cols * water_rows],
            crossing_tile_count: 0,
            water_base_clearance: base_clear,
            water_hash: 0,
            cliff_hash: 0,
            road_hash: 0,
            ramp_hash: 0,
            crossing_hash: 0,
            chunk_has_road: vec![false; num_chunks],
            cell_cost_mul: vec![10u8; total],
            default_cost_mul: 10,
            last_terrain_version: 0,
            obstacles_hash: 0,
            chunk_obs_hashes: vec![u64::MAX; num_chunks],
            chunk_macro_hashes: vec![u64::MAX; num_chunks],
            chunk_circles: vec![Vec::new(); num_chunks],
            chunk_boxes: vec![Vec::new(); num_chunks],
            hpa,
            last_dirty_chunks: 0,
            has_built: false,
            version: 1,
            refresh_timer: 999.0,
            scratch: Mutex::new(WindowedAStarScratch::new()),
            corridor_cache: Mutex::new(CorridorCache::new()),
        }
    }

    #[inline]
    pub fn corridor_cache_stats(&self) -> (u64, u64) {
        let cc = self
            .corridor_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (cc.hits, cc.misses)
    }

    /// Clears the macro HPA* corridor cache without incrementing `nav.version` (used when
    /// dynamic soft-cost layers like known enemy territory change, so new path queries reflect
    /// updated danger zones without forcing mass repathing of already-en-route units).
    #[inline]
    pub fn clear_corridor_cache(&self) {
        let mut cc = self
            .corridor_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cc.clear();
    }

    #[inline]
    pub fn hpa_portal_count(&self) -> usize {
        self.hpa.live_portal_count()
    }

    /// Updates passable surface layers (roads, cliff ramps, shallow river crossings) for terrain
    /// speed lookup and road-preferring A*/HPA* routing. Incrementally dirties only affected chunks.
    pub fn set_surface_layers(
        &mut self,
        road_grid_cells: &[(i32, i32)],
        ramp_grid_cells: &[(i32, i32)],
        crossing_grid_cells: &[(i32, i32)],
    ) {
        let new_road_hash = hash_water_cells(road_grid_cells);
        let new_ramp_hash = hash_water_cells(ramp_grid_cells);
        let new_crossing_hash = hash_water_cells(crossing_grid_cells);
        if self.has_built
            && new_road_hash == self.road_hash
            && new_ramp_hash == self.ramp_hash
            && new_crossing_hash == self.crossing_hash
        {
            return;
        }

        let prev_has_roads = self.road_tile_count > 0;
        let hw = self.map_width * 0.5;
        let hh = self.map_height * 0.5;
        let g = self.build_grid_size;
        let cols = self.cols;
        let rows = self.rows;
        let cell_size = self.cell_size;
        let ccols = self.hpa.chunk_cols;
        let crows = self.hpa.chunk_rows;
        let num_chunks = ccols * crows;
        let chunk_world = CHUNK_CELLS as f32 * cell_size;
        let mut dirty_flags = vec![false; num_chunks];

        let stamp_layer = |cells_in: &[(i32, i32)],
                           old_bits: &mut Vec<bool>,
                           old_count: &mut usize,
                           dirty_flags: &mut [bool]| {
            let mut new_bits = vec![false; old_bits.len()];
            let mut new_count = 0usize;
            for &(gx, gy) in cells_in {
                let ux = gx + self.water_half_cols;
                let uy = gy + self.water_half_rows;
                if ux >= 0 && uy >= 0 && ux < self.water_cols as i32 && uy < self.water_rows as i32
                {
                    let idx = uy as usize * self.water_cols + ux as usize;
                    if !new_bits[idx] {
                        new_bits[idx] = true;
                        new_count += 1;
                    }
                }
            }
            for uy in 0..self.water_rows {
                let gy = uy as i32 - self.water_half_rows;
                let row_off = uy * self.water_cols;
                for ux in 0..self.water_cols {
                    if new_bits[row_off + ux] != old_bits[row_off + ux] {
                        let gx = ux as i32 - self.water_half_cols;
                        let center = Vec2::new((gx as f32 + 0.5) * g, (gy as f32 + 0.5) * g);
                        let pad = g * 0.6;
                        let qx0 = (((center.x - pad + hw) / chunk_world).floor() as isize)
                            .clamp(0, ccols as isize - 1)
                            as usize;
                        let qx1 = (((center.x + pad + hw) / chunk_world).floor() as isize)
                            .clamp(0, ccols as isize - 1)
                            as usize;
                        let qy0 = (((center.y - pad + hh) / chunk_world).floor() as isize)
                            .clamp(0, crows as isize - 1)
                            as usize;
                        let qy1 = (((center.y + pad + hh) / chunk_world).floor() as isize)
                            .clamp(0, crows as isize - 1)
                            as usize;
                        for qy in qy0..=qy1 {
                            for qx in qx0..=qx1 {
                                dirty_flags[qy * ccols + qx] = true;
                            }
                        }
                    }
                }
            }
            *old_bits = new_bits;
            *old_count = new_count;
        };

        if new_road_hash != self.road_hash {
            self.road_hash = new_road_hash;
            stamp_layer(
                road_grid_cells,
                &mut self.road_cells,
                &mut self.road_tile_count,
                &mut dirty_flags,
            );
        }
        if new_ramp_hash != self.ramp_hash {
            self.ramp_hash = new_ramp_hash;
            stamp_layer(
                ramp_grid_cells,
                &mut self.ramp_cells,
                &mut self.ramp_tile_count,
                &mut dirty_flags,
            );
        }
        if new_crossing_hash != self.crossing_hash {
            self.crossing_hash = new_crossing_hash;
            stamp_layer(
                crossing_grid_cells,
                &mut self.crossing_cells,
                &mut self.crossing_tile_count,
                &mut dirty_flags,
            );
        }

        let now_has_roads = self.road_tile_count > 0;
        let new_default_mul: u8 = if now_has_roads { 15 } else { 10 };
        let ramp_mul: u8 = if now_has_roads { 20 } else { 15 };
        let crossing_mul: u8 = if now_has_roads { 40 } else { 30 };

        if prev_has_roads != now_has_roads || new_default_mul != self.default_cost_mul {
            dirty_flags.fill(true);
        }
        self.default_cost_mul = new_default_mul;

        let mut dirty_chunks: Vec<(usize, usize)> = Vec::new();
        for qy in 0..crows {
            for qx in 0..ccols {
                let cidx = qy * ccols + qx;
                if !dirty_flags[cidx] {
                    continue;
                }
                dirty_chunks.push((qx, qy));
                let cx0 = qx * CHUNK_CELLS;
                let cy0 = qy * CHUNK_CELLS;
                let cx1 = (cx0 + CHUNK_CELLS).min(cols) - 1;
                let cy1 = (cy0 + CHUNK_CELLS).min(rows) - 1;
                let mut has_road = false;
                for cy in cy0..=cy1 {
                    let wy = cy as f32 * cell_size - hh;
                    let gy = (wy / g).floor() as i32;
                    let r_off = cy * cols;
                    for cx in cx0..=cx1 {
                        let wx = cx as f32 * cell_size - hw;
                        let gx = (wx / g).floor() as i32;
                        let mul = if self.is_road_cell(gx, gy) {
                            has_road = true;
                            10
                        } else if self.is_crossing_cell(gx, gy) {
                            crossing_mul
                        } else if self.is_ramp_cell(gx, gy) {
                            ramp_mul
                        } else {
                            new_default_mul
                        };
                        self.cell_cost_mul[r_off + cx] = mul;
                    }
                }
                self.chunk_has_road[cidx] = has_road;
            }
        }

        if self.has_built && !dirty_chunks.is_empty() {
            self.hpa.rebuild_dirty_chunks(
                &self.clearance,
                &self.cell_cost_mul,
                self.default_cost_mul,
                cols,
                cell_size,
                self.map_width,
                self.map_height,
                &dirty_chunks,
            );
            self.version = self.version.wrapping_add(1);
        }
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

    /// Incrementally updates only the chunks whose obstacles or water tiles actually changed,
    /// then updates the embedded HPA* portal graph strictly for those dirty chunks.
    pub fn rebuild_from_shapes_and_optional_water(
        &mut self,
        circles: &[(Vec2, f32)],
        boxes: &[(Vec2, Vec2)],
        water_grid_cells_opt: Option<&[(i32, i32)]>,
    ) {
        self.rebuild_from_shapes_with_dynamic_circles(circles, boxes, &[], water_grid_cells_opt);
    }

    /// Incrementally updates dirty chunks while separating static macro obstacles (`static_circles`,
    /// `boxes`, `water`) from small transient immobile drone obstacles (`dynamic_circles`).
    /// Both stamp into `clearance` and `chunk_circles` for local avoidance, while only static
    /// macro changes trigger HPA* portal/edge rebuilds and global `nav.version` / `CorridorCache`
    /// invalidation.
    pub fn rebuild_from_shapes_with_dynamic_circles(
        &mut self,
        static_circles: &[(Vec2, f32)],
        boxes: &[(Vec2, Vec2)],
        dynamic_circles: &[(Vec2, f32)],
        water_grid_cells_opt: Option<&[(i32, i32)]>,
    ) {
        self.rebuild_from_shapes_with_dynamic_and_terrain(
            static_circles,
            boxes,
            dynamic_circles,
            water_grid_cells_opt,
            None,
        );
    }

    /// Incrementally updates dirty chunks while separating static macro obstacles (`static_circles`,
    /// `boxes`, `water`, `cliffs`) from small transient immobile drone obstacles (`dynamic_circles`).
    /// Both stamp into `clearance` and `chunk_circles` for local avoidance, while only static
    /// macro changes trigger HPA* portal/edge rebuilds and global `nav.version` / `CorridorCache`
    /// invalidation.
    pub fn rebuild_from_shapes_with_dynamic_and_terrain(
        &mut self,
        static_circles: &[(Vec2, f32)],
        boxes: &[(Vec2, Vec2)],
        dynamic_circles: &[(Vec2, f32)],
        water_grid_cells_opt: Option<&[(i32, i32)]>,
        cliff_grid_cells_opt: Option<&[(i32, i32)]>,
    ) {
        let hw = self.map_width * 0.5;
        let hh = self.map_height * 0.5;
        let cols = self.cols;
        let rows = self.rows;
        let cell_size = self.cell_size;
        let ccols = self.hpa.chunk_cols;
        let crows = self.hpa.chunk_rows;
        let num_chunks = ccols * crows;
        let chunk_world = CHUNK_CELLS as f32 * cell_size;

        let mut total_obs_xor = 0u64;
        let mut total_obs_sum = 0u64;
        for &(c, r) in static_circles {
            let h = hash_circle(c, r);
            total_obs_xor ^= h;
            total_obs_sum = total_obs_sum.wrapping_add(h);
        }
        for &(c, r) in dynamic_circles {
            let h = hash_circle(c, r) ^ 0x55aa_55aa_55aa_55aa;
            total_obs_xor ^= h;
            total_obs_sum = total_obs_sum.wrapping_add(h);
        }
        for &(c, half) in boxes {
            let h = hash_box(c, half);
            total_obs_xor ^= h;
            total_obs_sum = total_obs_sum.wrapping_add(h);
        }
        let obs_hash = mix_u64(
            total_obs_xor
                ^ total_obs_sum.rotate_left(19)
                ^ (((static_circles.len() + dynamic_circles.len()) as u64) << 32)
                ^ (boxes.len() as u64),
        );

        let mut terrain_dirty_chunks = vec![false; num_chunks];
        let mut terrain_rebuilt = false;

        let water_needs_update = water_grid_cells_opt
            .is_some_and(|cells| !self.has_built || hash_water_cells(cells) != self.water_hash);
        let cliff_needs_update = cliff_grid_cells_opt
            .is_some_and(|cells| !self.has_built || hash_water_cells(cells) != self.cliff_hash);

        if water_needs_update || cliff_needs_update {
            terrain_rebuilt = true;
            let g = self.build_grid_size;
            let half_w = Vec2::splat(g * 0.5);

            if !self.has_built {
                // Initial build: seed map-border clearance, then stamp all water + cliff tiles into
                // `water_base_clearance` so terrain touching a map edge never leaves fake passable
                // perimeter corridors that `clamp_to_map` physically blocks.
                self.water_cells.fill(false);
                self.water_tile_count = 0;
                self.cliff_cells.fill(false);
                self.cliff_tile_count = 0;
                for cy in 0..rows {
                    let wy = cy as f32 * cell_size - hh;
                    let dy_edge = (hh - wy.abs()).max(0.0);
                    let r_off = cy * cols;
                    for cx in 0..cols {
                        let wx = cx as f32 * cell_size - hw;
                        let dx_edge = (hw - wx.abs()).max(0.0);
                        self.water_base_clearance[r_off + cx] = dx_edge.min(dy_edge).min(999.0);
                    }
                }
                terrain_dirty_chunks.fill(true);
                let pad = 64.0_f32;
                if let Some(water_grid_cells) = water_grid_cells_opt {
                    self.water_hash = hash_water_cells(water_grid_cells);
                    for &(gx, gy) in water_grid_cells {
                        let ux = gx + self.water_half_cols;
                        let uy = gy + self.water_half_rows;
                        if ux >= 0
                            && uy >= 0
                            && ux < self.water_cols as i32
                            && uy < self.water_rows as i32
                        {
                            let idx = uy as usize * self.water_cols + ux as usize;
                            if !self.water_cells[idx] {
                                self.water_cells[idx] = true;
                                self.water_tile_count += 1;
                            }
                        }
                        let center = Vec2::new((gx as f32 + 0.5) * g, (gy as f32 + 0.5) * g);
                        stamp_box_range(
                            center,
                            half_w,
                            pad,
                            cols,
                            rows,
                            cell_size,
                            hw,
                            hh,
                            0,
                            cols - 1,
                            0,
                            rows - 1,
                            &mut self.water_base_clearance,
                        );
                    }
                }
                if let Some(cliff_grid_cells) = cliff_grid_cells_opt {
                    self.cliff_hash = hash_water_cells(cliff_grid_cells);
                    for &(gx, gy) in cliff_grid_cells {
                        let ux = gx + self.water_half_cols;
                        let uy = gy + self.water_half_rows;
                        if ux >= 0
                            && uy >= 0
                            && ux < self.water_cols as i32
                            && uy < self.water_rows as i32
                        {
                            let idx = uy as usize * self.water_cols + ux as usize;
                            if !self.cliff_cells[idx] {
                                self.cliff_cells[idx] = true;
                                self.cliff_tile_count += 1;
                            }
                        }
                        let center = Vec2::new((gx as f32 + 0.5) * g, (gy as f32 + 0.5) * g);
                        stamp_box_range(
                            center,
                            half_w,
                            pad,
                            cols,
                            rows,
                            cell_size,
                            hw,
                            hh,
                            0,
                            cols - 1,
                            0,
                            rows - 1,
                            &mut self.water_base_clearance,
                        );
                    }
                }
            } else {
                // Incremental terrain update (e.g. receding lake or blasted cliff): diff old vs new
                // water/cliff bitmaps and recompute `water_base_clearance` ONLY for affected chunks!
                let pad = 64.0 + g * 0.5;
                if water_needs_update && let Some(water_grid_cells) = water_grid_cells_opt {
                    self.water_hash = hash_water_cells(water_grid_cells);
                    let mut new_bits = vec![false; self.water_cells.len()];
                    let mut new_count = 0usize;
                    for &(gx, gy) in water_grid_cells {
                        let ux = gx + self.water_half_cols;
                        let uy = gy + self.water_half_rows;
                        if ux >= 0
                            && uy >= 0
                            && ux < self.water_cols as i32
                            && uy < self.water_rows as i32
                        {
                            let idx = uy as usize * self.water_cols + ux as usize;
                            if !new_bits[idx] {
                                new_bits[idx] = true;
                                new_count += 1;
                            }
                        }
                    }
                    for uy in 0..self.water_rows {
                        let gy = uy as i32 - self.water_half_rows;
                        let row_off = uy * self.water_cols;
                        for ux in 0..self.water_cols {
                            if new_bits[row_off + ux] != self.water_cells[row_off + ux] {
                                let gx = ux as i32 - self.water_half_cols;
                                let center =
                                    Vec2::new((gx as f32 + 0.5) * g, (gy as f32 + 0.5) * g);
                                let qx0 = (((center.x - pad + hw) / chunk_world).floor() as isize)
                                    .clamp(0, ccols as isize - 1)
                                    as usize;
                                let qx1 = (((center.x + pad + hw) / chunk_world).floor() as isize)
                                    .clamp(0, ccols as isize - 1)
                                    as usize;
                                let qy0 = (((center.y - pad + hh) / chunk_world).floor() as isize)
                                    .clamp(0, crows as isize - 1)
                                    as usize;
                                let qy1 = (((center.y + pad + hh) / chunk_world).floor() as isize)
                                    .clamp(0, crows as isize - 1)
                                    as usize;
                                for qy in qy0..=qy1 {
                                    for qx in qx0..=qx1 {
                                        terrain_dirty_chunks[qy * ccols + qx] = true;
                                    }
                                }
                            }
                        }
                    }
                    self.water_cells = new_bits;
                    self.water_tile_count = new_count;
                }
                if cliff_needs_update && let Some(cliff_grid_cells) = cliff_grid_cells_opt {
                    self.cliff_hash = hash_water_cells(cliff_grid_cells);
                    let mut new_bits = vec![false; self.cliff_cells.len()];
                    let mut new_count = 0usize;
                    for &(gx, gy) in cliff_grid_cells {
                        let ux = gx + self.water_half_cols;
                        let uy = gy + self.water_half_rows;
                        if ux >= 0
                            && uy >= 0
                            && ux < self.water_cols as i32
                            && uy < self.water_rows as i32
                        {
                            let idx = uy as usize * self.water_cols + ux as usize;
                            if !new_bits[idx] {
                                new_bits[idx] = true;
                                new_count += 1;
                            }
                        }
                    }
                    for uy in 0..self.water_rows {
                        let gy = uy as i32 - self.water_half_rows;
                        let row_off = uy * self.water_cols;
                        for ux in 0..self.water_cols {
                            if new_bits[row_off + ux] != self.cliff_cells[row_off + ux] {
                                let gx = ux as i32 - self.water_half_cols;
                                let center =
                                    Vec2::new((gx as f32 + 0.5) * g, (gy as f32 + 0.5) * g);
                                let qx0 = (((center.x - pad + hw) / chunk_world).floor() as isize)
                                    .clamp(0, ccols as isize - 1)
                                    as usize;
                                let qx1 = (((center.x + pad + hw) / chunk_world).floor() as isize)
                                    .clamp(0, ccols as isize - 1)
                                    as usize;
                                let qy0 = (((center.y - pad + hh) / chunk_world).floor() as isize)
                                    .clamp(0, crows as isize - 1)
                                    as usize;
                                let qy1 = (((center.y + pad + hh) / chunk_world).floor() as isize)
                                    .clamp(0, crows as isize - 1)
                                    as usize;
                                for qy in qy0..=qy1 {
                                    for qx in qx0..=qx1 {
                                        terrain_dirty_chunks[qy * ccols + qx] = true;
                                    }
                                }
                            }
                        }
                    }
                    self.cliff_cells = new_bits;
                    self.cliff_tile_count = new_count;
                }

                for qy in 0..crows {
                    for qx in 0..ccols {
                        if !terrain_dirty_chunks[qy * ccols + qx] {
                            continue;
                        }
                        let cx0 = qx * CHUNK_CELLS;
                        let cy0 = qy * CHUNK_CELLS;
                        let cx1 = (cx0 + CHUNK_CELLS).min(cols) - 1;
                        let cy1 = (cy0 + CHUNK_CELLS).min(rows) - 1;
                        for cy in cy0..=cy1 {
                            let wy = cy as f32 * cell_size - hh;
                            let dy_edge = (hh - wy.abs()).max(0.0);
                            let r_off = cy * cols;
                            for cx in cx0..=cx1 {
                                let wx = cx as f32 * cell_size - hw;
                                let edge_c = (hw - wx.abs()).max(0.0).min(dy_edge);
                                self.water_base_clearance[r_off + cx] =
                                    self.terrain_clearance(Vec2::new(wx, wy), 2).min(edge_c);
                            }
                        }
                    }
                }
            }
        }

        if self.has_built && !terrain_rebuilt && obs_hash == self.obstacles_hash {
            self.last_dirty_chunks = 0;
            return;
        }

        // Bucket circles and boxes into chunks and compute per-chunk order-independent hashes
        // (both combined hashes for local clearance stamping and static-only hashes for HPA*).
        let mut next_hashes = vec![0u64; num_chunks];
        let mut next_sums = vec![0u64; num_chunks];
        let mut next_counts = vec![0u32; num_chunks];
        let mut macro_hashes = vec![0u64; num_chunks];
        let mut macro_sums = vec![0u64; num_chunks];
        let mut macro_counts = vec![0u32; num_chunks];
        for list in &mut self.chunk_circles {
            list.clear();
        }
        for list in &mut self.chunk_boxes {
            list.clear();
        }

        let static_circle_count = static_circles.len();
        for (idx, &(center, radius)) in static_circles.iter().enumerate() {
            let reach = radius + OBSTACLE_CHUNK_PAD;
            let qx0 = (((center.x - reach + hw) / chunk_world).floor() as isize)
                .clamp(0, ccols as isize - 1) as usize;
            let qx1 = (((center.x + reach + hw) / chunk_world).floor() as isize)
                .clamp(0, ccols as isize - 1) as usize;
            let qy0 = (((center.y - reach + hh) / chunk_world).floor() as isize)
                .clamp(0, crows as isize - 1) as usize;
            let qy1 = (((center.y + reach + hh) / chunk_world).floor() as isize)
                .clamp(0, crows as isize - 1) as usize;
            let h = hash_circle(center, radius);
            for qy in qy0..=qy1 {
                for qx in qx0..=qx1 {
                    let cidx = qy * ccols + qx;
                    self.chunk_circles[cidx].push(idx as u32);
                    next_hashes[cidx] ^= h;
                    next_sums[cidx] = next_sums[cidx].wrapping_add(h);
                    next_counts[cidx] += 1;
                    macro_hashes[cidx] ^= h;
                    macro_sums[cidx] = macro_sums[cidx].wrapping_add(h);
                    macro_counts[cidx] += 1;
                }
            }
        }
        for (dyn_idx, &(center, radius)) in dynamic_circles.iter().enumerate() {
            let idx = static_circle_count + dyn_idx;
            let reach = radius + OBSTACLE_CHUNK_PAD;
            let qx0 = (((center.x - reach + hw) / chunk_world).floor() as isize)
                .clamp(0, ccols as isize - 1) as usize;
            let qx1 = (((center.x + reach + hw) / chunk_world).floor() as isize)
                .clamp(0, ccols as isize - 1) as usize;
            let qy0 = (((center.y - reach + hh) / chunk_world).floor() as isize)
                .clamp(0, crows as isize - 1) as usize;
            let qy1 = (((center.y + reach + hh) / chunk_world).floor() as isize)
                .clamp(0, crows as isize - 1) as usize;
            let h = hash_circle(center, radius) ^ 0x55aa_55aa_55aa_55aa;
            for qy in qy0..=qy1 {
                for qx in qx0..=qx1 {
                    let cidx = qy * ccols + qx;
                    self.chunk_circles[cidx].push(idx as u32);
                    next_hashes[cidx] ^= h;
                    next_sums[cidx] = next_sums[cidx].wrapping_add(h);
                    next_counts[cidx] += 1;
                }
            }
        }
        for (idx, &(center, half)) in boxes.iter().enumerate() {
            let rx = half.x + OBSTACLE_CHUNK_PAD;
            let ry = half.y + OBSTACLE_CHUNK_PAD;
            let qx0 = (((center.x - rx + hw) / chunk_world).floor() as isize)
                .clamp(0, ccols as isize - 1) as usize;
            let qx1 = (((center.x + rx + hw) / chunk_world).floor() as isize)
                .clamp(0, ccols as isize - 1) as usize;
            let qy0 = (((center.y - ry + hh) / chunk_world).floor() as isize)
                .clamp(0, crows as isize - 1) as usize;
            let qy1 = (((center.y + ry + hh) / chunk_world).floor() as isize)
                .clamp(0, crows as isize - 1) as usize;
            let h = hash_box(center, half);
            for qy in qy0..=qy1 {
                for qx in qx0..=qx1 {
                    let cidx = qy * ccols + qx;
                    self.chunk_boxes[cidx].push(idx as u32);
                    next_hashes[cidx] ^= h;
                    next_sums[cidx] = next_sums[cidx].wrapping_add(h);
                    next_counts[cidx] += 1;
                    macro_hashes[cidx] ^= h;
                    macro_sums[cidx] = macro_sums[cidx].wrapping_add(h);
                    macro_counts[cidx] += 1;
                }
            }
        }

        self.obstacles.clear();
        self.obstacles.extend_from_slice(static_circles);
        self.obstacles.extend_from_slice(dynamic_circles);

        let mut dirty_chunks: Vec<(usize, usize)> = Vec::new();
        let mut macro_dirty_chunks: Vec<(usize, usize)> = Vec::new();
        for qy in 0..crows {
            for qx in 0..ccols {
                let cidx = qy * ccols + qx;
                let final_h = mix_u64(
                    next_hashes[cidx] ^ next_sums[cidx].rotate_left(19) ^ next_counts[cidx] as u64,
                );
                let final_macro_h = mix_u64(
                    macro_hashes[cidx]
                        ^ macro_sums[cidx].rotate_left(19)
                        ^ macro_counts[cidx] as u64,
                );
                if !self.has_built
                    || terrain_dirty_chunks[cidx]
                    || final_macro_h != self.chunk_macro_hashes[cidx]
                {
                    self.chunk_macro_hashes[cidx] = final_macro_h;
                    macro_dirty_chunks.push((qx, qy));
                }
                if !self.has_built
                    || terrain_dirty_chunks[cidx]
                    || final_h != self.chunk_obs_hashes[cidx]
                {
                    self.chunk_obs_hashes[cidx] = final_h;
                    dirty_chunks.push((qx, qy));

                    let cx0 = qx * CHUNK_CELLS;
                    let cy0 = qy * CHUNK_CELLS;
                    let cx1 = (cx0 + CHUNK_CELLS).min(cols) - 1;
                    let cy1 = (cy0 + CHUNK_CELLS).min(rows) - 1;

                    // Copy water base clearance into this chunk only
                    for cy in cy0..=cy1 {
                        let r0 = cy * cols + cx0;
                        let r1 = cy * cols + cx1 + 1;
                        self.clearance[r0..r1].copy_from_slice(&self.water_base_clearance[r0..r1]);
                    }
                    // Stamp ONLY circles overlapping this chunk
                    for &oi in &self.chunk_circles[cidx] {
                        let (center, radius) = self.obstacles[oi as usize];
                        let reach = radius + 64.0;
                        let min_cx = (((center.x - reach + hw) / cell_size).floor() as isize)
                            .clamp(cx0 as isize, cx1 as isize)
                            as usize;
                        let max_cx = (((center.x + reach + hw) / cell_size).ceil() as isize)
                            .clamp(cx0 as isize, cx1 as isize)
                            as usize;
                        let min_cy = (((center.y - reach + hh) / cell_size).floor() as isize)
                            .clamp(cy0 as isize, cy1 as isize)
                            as usize;
                        let max_cy = (((center.y + reach + hh) / cell_size).ceil() as isize)
                            .clamp(cy0 as isize, cy1 as isize)
                            as usize;
                        for cy in min_cy..=max_cy {
                            let wy = cy as f32 * cell_size - hh;
                            let dy = wy - center.y;
                            let dy2 = dy * dy;
                            let r_off = cy * cols;
                            for cx in min_cx..=max_cx {
                                let wx = cx as f32 * cell_size - hw;
                                let dx = wx - center.x;
                                let dist = (dx * dx + dy2).sqrt() - radius;
                                if dist < self.clearance[r_off + cx] {
                                    self.clearance[r_off + cx] = dist;
                                }
                            }
                        }
                    }
                    // Stamp ONLY boxes overlapping this chunk
                    for &bi in &self.chunk_boxes[cidx] {
                        let (center, half) = boxes[bi as usize];
                        stamp_box_range(
                            center,
                            half,
                            64.0,
                            cols,
                            rows,
                            cell_size,
                            hw,
                            hh,
                            cx0,
                            cx1,
                            cy0,
                            cy1,
                            &mut self.clearance,
                        );
                    }
                }
            }
        }

        self.box_obstacles.clear();
        self.box_obstacles.extend_from_slice(boxes);
        self.obstacles_hash = obs_hash;
        self.has_built = true;
        self.last_dirty_chunks = dirty_chunks.len();

        if !macro_dirty_chunks.is_empty() {
            self.hpa.rebuild_dirty_chunks(
                &self.clearance,
                &self.cell_cost_mul,
                self.default_cost_mul,
                cols,
                cell_size,
                self.map_width,
                self.map_height,
                &macro_dirty_chunks,
            );
            self.version = self.version.wrapping_add(1);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stamp_box_range(
    center: Vec2,
    half: Vec2,
    pad: f32,
    cols: usize,
    _rows: usize,
    cell_size: f32,
    hw: f32,
    hh: f32,
    clamp_x0: usize,
    clamp_x1: usize,
    clamp_y0: usize,
    clamp_y1: usize,
    out: &mut [f32],
) {
    let min_cx = (((center.x - half.x - pad + hw) / cell_size).floor() as isize)
        .clamp(clamp_x0 as isize, clamp_x1 as isize) as usize;
    let max_cx = (((center.x + half.x + pad + hw) / cell_size).ceil() as isize)
        .clamp(clamp_x0 as isize, clamp_x1 as isize) as usize;
    let min_cy = (((center.y - half.y - pad + hh) / cell_size).floor() as isize)
        .clamp(clamp_y0 as isize, clamp_y1 as isize) as usize;
    let max_cy = (((center.y + half.y + pad + hh) / cell_size).ceil() as isize)
        .clamp(clamp_y0 as isize, clamp_y1 as isize) as usize;

    for cy in min_cy..=max_cy {
        let wy = cy as f32 * cell_size - hh;
        let r_off = cy * cols;
        for cx in min_cx..=max_cx {
            let wx = cx as f32 * cell_size - hw;
            let dist = box_signed_distance(Vec2::new(wx, wy), center, half);
            if dist < out[r_off + cx] {
                out[r_off + cx] = dist;
            }
        }
    }
}
