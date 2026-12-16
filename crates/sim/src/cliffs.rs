use bevy::prelude::*;
use rand::RngExt;
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::config::GameConfig;
use crate::map::world_to_build_grid;

static NEXT_TERRAIN_VERSION: AtomicU64 = AtomicU64::new(1);

#[inline]
fn next_terrain_version() -> u64 {
    NEXT_TERRAIN_VERSION.fetch_add(1, Ordering::Relaxed)
}

/// Cardinal bitflags for neighbors at a strictly lower elevation (`downhill_mask`).
pub const DIR_N: u8 = 1 << 0; // (0, +1)
pub const DIR_E: u8 = 1 << 1; // (+1, 0)
pub const DIR_S: u8 = 1 << 2; // (0, -1)
pub const DIR_W: u8 = 1 << 3; // (-1, 0)

const CARDINAL_BITS: [(i32, i32, u8); 4] =
    [(0, 1, DIR_N), (1, 0, DIR_E), (0, -1, DIR_S), (-1, 0, DIR_W)];

/// Terrain classification for each build-grid cell.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum CliffTileKind {
    /// Normal flat walkable & buildable terrain at `elevation`.
    #[default]
    Flat,
    /// Impassable 1-tile rock escarpment bordering a lower elevation tier.
    CliffFace,
    /// Carved passable ramp connecting two adjacent elevation tiers.
    Ramp,
}

/// Headless per-build-tile elevation, cliff rim, and passable ramp field.
///
/// Coordinates align strictly with `world_to_build_grid` / `build_grid_to_world`:
/// cell `(gx, gy)` occupies `[gx * cell_size, (gx + 1) * cell_size] x [gy * cell_size, (gy + 1) * cell_size]`.
#[derive(Resource, Clone, Debug)]
pub struct TerrainElevation {
    pub min_gx: i32,
    pub min_gy: i32,
    pub cols: usize,
    pub rows: usize,
    pub cell_size: f32,
    /// Discrete elevation tier per build cell (`0` = lowland, `1` = plateau, `2` = high plateau).
    pub elevation: Vec<u8>,
    /// Per-cell terrain kind (`Flat`, impassable `CliffFace`, or passable `Ramp`).
    pub kind: Vec<CliffTileKind>,
    /// Cardinal bitmask (`DIR_N | DIR_E | DIR_S | DIR_W`) of neighbors at strictly lower elevation.
    pub downhill_mask: Vec<u8>,
    /// Cached list of all impassable `CliffFace` grid cells for fast `NavGrid` stamping.
    pub cliff_cells: Vec<(i32, i32)>,
    /// Cached list of all `Ramp` grid cells.
    pub ramp_cells: Vec<(i32, i32)>,
    /// Monotonically incremented whenever elevation/cliffs change (map gen, reset, or blasting).
    pub version: u64,
}

impl Default for TerrainElevation {
    fn default() -> Self {
        Self {
            min_gx: 0,
            min_gy: 0,
            cols: 0,
            rows: 0,
            cell_size: 40.0,
            elevation: Vec::new(),
            kind: Vec::new(),
            downhill_mask: Vec::new(),
            cliff_cells: Vec::new(),
            ramp_cells: Vec::new(),
            version: next_terrain_version(),
        }
    }
}

impl TerrainElevation {
    /// Creates an empty all-lowland (`elevation = 0`) grid matching `cfg.map`.
    pub fn empty_for_config(cfg: &GameConfig) -> Self {
        let g = cfg.map.build_grid_size.max(8.0);
        let hw = cfg.map.width * 0.5;
        let hh = cfg.map.height * 0.5;
        let min_gx = (-hw / g).floor() as i32;
        let max_gx = (hw / g).ceil() as i32 - 1;
        let min_gy = (-hh / g).floor() as i32;
        let max_gy = (hh / g).ceil() as i32 - 1;
        let cols = (max_gx - min_gx + 1).max(1) as usize;
        let rows = (max_gy - min_gy + 1).max(1) as usize;
        let total = cols * rows;
        Self {
            min_gx,
            min_gy,
            cols,
            rows,
            cell_size: g,
            elevation: vec![0; total],
            kind: vec![CliffTileKind::Flat; total],
            downhill_mask: vec![0; total],
            cliff_cells: Vec::new(),
            ramp_cells: Vec::new(),
            version: next_terrain_version(),
        }
    }

    #[inline]
    pub fn cell_index(&self, gx: i32, gy: i32) -> Option<usize> {
        let ix = gx - self.min_gx;
        let iy = gy - self.min_gy;
        if ix < 0 || iy < 0 || ix >= self.cols as i32 || iy >= self.rows as i32 {
            return None;
        }
        Some(iy as usize * self.cols + ix as usize)
    }

    #[inline]
    pub fn index_to_cell(&self, idx: usize) -> (i32, i32) {
        let ix = (idx % self.cols) as i32;
        let iy = (idx / self.cols) as i32;
        (self.min_gx + ix, self.min_gy + iy)
    }

    #[inline]
    pub fn elevation_at_cell(&self, gx: i32, gy: i32) -> u8 {
        self.cell_index(gx, gy).map_or(0, |idx| self.elevation[idx])
    }

    /// Like `elevation_at_cell`, but clamps out-of-bounds coordinates to the map edge so plateaus
    /// touching the map boundary continue cleanly off-map instead of spawning artificial border walls.
    #[inline]
    pub fn elevation_at_cell_clamped(&self, gx: i32, gy: i32) -> u8 {
        if self.cols == 0 || self.rows == 0 {
            return 0;
        }
        let ix = (gx - self.min_gx).clamp(0, self.cols as i32 - 1) as usize;
        let iy = (gy - self.min_gy).clamp(0, self.rows as i32 - 1) as usize;
        self.elevation[iy * self.cols + ix]
    }

    #[inline]
    pub fn kind_at_cell(&self, gx: i32, gy: i32) -> CliffTileKind {
        self.cell_index(gx, gy)
            .map_or(CliffTileKind::Flat, |idx| self.kind[idx])
    }

    #[inline]
    pub fn downhill_mask_at_cell(&self, gx: i32, gy: i32) -> u8 {
        self.cell_index(gx, gy)
            .map_or(0, |idx| self.downhill_mask[idx])
    }

    #[inline]
    pub fn is_cliff_cell(&self, gx: i32, gy: i32) -> bool {
        self.kind_at_cell(gx, gy) == CliffTileKind::CliffFace
    }

    #[inline]
    pub fn is_ramp_cell(&self, gx: i32, gy: i32) -> bool {
        self.kind_at_cell(gx, gy) == CliffTileKind::Ramp
    }

    #[inline]
    pub fn is_cliff_at(&self, pos: Vec2) -> bool {
        if self.cliff_cells.is_empty() {
            return false;
        }
        let gx = (pos.x / self.cell_size).floor() as i32;
        let gy = (pos.y / self.cell_size).floor() as i32;
        self.is_cliff_cell(gx, gy)
    }

    #[inline]
    pub fn elevation_at_pos(&self, pos: Vec2) -> u8 {
        if self.cols == 0 || self.rows == 0 {
            return 0;
        }
        let gx = (pos.x / self.cell_size).floor() as i32;
        let gy = (pos.y / self.cell_size).floor() as i32;
        self.elevation_at_cell(gx, gy)
    }

    /// Returns `true` if the axis-aligned footprint `(pos, half)` overlaps any `CliffFace` tile.
    pub fn overlaps_cliff_footprint(&self, pos: Vec2, half: Vec2) -> bool {
        if self.cliff_cells.is_empty() {
            return false;
        }
        let g = self.cell_size;
        let eps = 0.5;
        let min_gx = ((pos.x - half.x + eps) / g).floor() as i32;
        let max_gx = ((pos.x + half.x - eps) / g).floor() as i32;
        let min_gy = ((pos.y - half.y + eps) / g).floor() as i32;
        let max_gy = ((pos.y + half.y - eps) / g).floor() as i32;
        for gy in min_gy..=max_gy {
            for gx in min_gx..=max_gx {
                if self.is_cliff_cell(gx, gy) {
                    return true;
                }
            }
        }
        false
    }

    /// Returns `true` if the axis-aligned footprint `(pos, half)` overlaps any `CliffFace` or `Ramp`
    /// tile. Bulky solid buildings and Hub deployment cannot sit on ramps, keeping chokepoints open.
    pub fn overlaps_cliff_or_ramp_footprint(&self, pos: Vec2, half: Vec2) -> bool {
        if self.cliff_cells.is_empty() && self.ramp_cells.is_empty() {
            return false;
        }
        let g = self.cell_size;
        let eps = 0.5;
        let min_gx = ((pos.x - half.x + eps) / g).floor() as i32;
        let max_gx = ((pos.x + half.x - eps) / g).floor() as i32;
        let min_gy = ((pos.y - half.y + eps) / g).floor() as i32;
        let max_gy = ((pos.y + half.y - eps) / g).floor() as i32;
        for gy in min_gy..=max_gy {
            for gx in min_gx..=max_gx {
                if self.kind_at_cell(gx, gy) != CliffTileKind::Flat {
                    return true;
                }
            }
        }
        false
    }

    /// Returns the world-space `(center, size)` rectangle exactly covered by this grid's cells.
    pub fn world_bounds_rect(&self) -> (Vec2, Vec2) {
        let g = self.cell_size;
        let min_x = self.min_gx as f32 * g;
        let min_y = self.min_gy as f32 * g;
        let w = self.cols as f32 * g;
        let h = self.rows as f32 * g;
        (Vec2::new(min_x + w * 0.5, min_y + h * 0.5), Vec2::new(w, h))
    }

    /// Recomputes `downhill_mask`, `cliff_cells`, and `ramp_cells` from `elevation` and `kind`,
    /// and bumps `version`.
    pub fn rebuild_caches(&mut self) {
        self.downhill_mask.fill(0);
        self.cliff_cells.clear();
        self.ramp_cells.clear();
        for iy in 0..self.rows {
            let gy = self.min_gy + iy as i32;
            let row_off = iy * self.cols;
            for ix in 0..self.cols {
                let gx = self.min_gx + ix as i32;
                let idx = row_off + ix;
                let e = self.elevation[idx];
                let mut mask = 0u8;
                if e > 0 {
                    for &(dx, dy, bit) in &CARDINAL_BITS {
                        if self.elevation_at_cell_clamped(gx + dx, gy + dy) < e {
                            mask |= bit;
                        }
                    }
                }
                self.downhill_mask[idx] = mask;
                match self.kind[idx] {
                    CliffTileKind::CliffFace => self.cliff_cells.push((gx, gy)),
                    CliffTileKind::Ramp => self.ramp_cells.push((gx, gy)),
                    CliffTileKind::Flat => {}
                }
            }
        }
        self.version = next_terrain_version();
    }

    /// Flattens all elevated/cliff cells within `radius` of `center` (useful in deterministic tests
    /// that clear procedural terrain around hardcoded coordinates).
    pub fn clear_near(&mut self, center: Vec2, radius: f32) {
        if self.cols == 0 || self.rows == 0 {
            return;
        }
        let r_sq = radius * radius;
        let mut touched = false;
        for iy in 0..self.rows {
            let gy = self.min_gy + iy as i32;
            let wy = (gy as f32 + 0.5) * self.cell_size;
            for ix in 0..self.cols {
                let gx = self.min_gx + ix as i32;
                let wx = (gx as f32 + 0.5) * self.cell_size;
                if Vec2::new(wx, wy).distance_squared(center) < r_sq {
                    let idx = iy * self.cols + ix;
                    if self.elevation[idx] != 0 || self.kind[idx] != CliffTileKind::Flat {
                        self.elevation[idx] = 0;
                        self.kind[idx] = CliffTileKind::Flat;
                        touched = true;
                    }
                }
            }
        }
        if touched {
            // Re-classify any perimeter cells that now border flattened lowland as Ramp so
            // clearing a test arena doesn't leave stray un-rimmed elevation steps.
            let mut to_ramp = Vec::new();
            for iy in 0..self.rows {
                let gy = self.min_gy + iy as i32;
                for ix in 0..self.cols {
                    let gx = self.min_gx + ix as i32;
                    let idx = iy * self.cols + ix;
                    let e = self.elevation[idx];
                    if e > 0 && self.kind[idx] == CliffTileKind::Flat {
                        let borders_lower = CARDINAL_BITS
                            .iter()
                            .any(|&(dx, dy, _)| self.elevation_at_cell(gx + dx, gy + dy) < e);
                        if borders_lower {
                            to_ramp.push(idx);
                        }
                    }
                }
            }
            for idx in to_ramp {
                self.kind[idx] = CliffTileKind::Ramp;
            }
            self.rebuild_caches();
        }
    }

    /// Converts a single `CliffFace` cell into a passable `Ramp` (foundation for future
    /// cliff-blasting / terraforming; immediately bumps `version` for incremental `NavGrid` sync).
    pub fn open_cliff_cell(&mut self, gx: i32, gy: i32) -> bool {
        let Some(idx) = self.cell_index(gx, gy) else {
            return false;
        };
        if self.kind[idx] != CliffTileKind::CliffFace {
            return false;
        }
        self.kind[idx] = CliffTileKind::Ramp;
        self.rebuild_caches();
        true
    }
}

// ============================================================================
// Deterministic 2D Smooth Value Noise (zero external crate dependency)
// ============================================================================

#[inline]
fn hash_grid(x: i32, y: i32, seed: u64) -> f32 {
    let mut h = (x as i64 as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ (y as i64 as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9)
        ^ seed;
    h ^= h >> 30;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^= h >> 27;
    ((h >> 40) as f32) / ((1u32 << 24) as f32)
}

#[inline]
fn fade(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn value_noise_2d(x: f32, y: f32, seed: u64) -> f32 {
    let xi = x.floor() as i32;
    let yi = y.floor() as i32;
    let xf = x - xi as f32;
    let yf = y - yi as f32;
    let u = fade(xf);
    let v = fade(yf);
    let n00 = hash_grid(xi, yi, seed);
    let n10 = hash_grid(xi + 1, yi, seed);
    let n01 = hash_grid(xi, yi + 1, seed);
    let n11 = hash_grid(xi + 1, yi + 1, seed);
    let nx0 = n00 + (n10 - n00) * u;
    let nx1 = n01 + (n11 - n01) * u;
    nx0 + (nx1 - nx0) * v
}

fn fbm_2d(x: f32, y: f32, seed: u64, octaves: u32) -> f32 {
    let mut sum = 0.0_f32;
    let mut amp = 1.0_f32;
    let mut freq = 1.0_f32;
    let mut norm = 0.0_f32;
    for o in 0..octaves {
        sum += value_noise_2d(
            x * freq,
            y * freq,
            seed.wrapping_add(o as u64 * 0x517c_c1b7),
        ) * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.02;
    }
    if norm > 0.0 { sum / norm } else { 0.0 }
}

// ============================================================================
// Procedural Factorio-Style Cliffs & Plateaus Generator
// ============================================================================

/// Deterministically generates asymmetric Factorio-style plateaus, impassable 1-tile cliff rims,
/// carved passable ramps, and canyon rivers where rivers cut through plateaus.
#[allow(clippy::too_many_arguments)]
pub fn generate_procedural_cliffs(
    blue_start: Vec2,
    red_start: Vec2,
    protected_starting_cells: &HashSet<(i32, i32)>,
    water_cells: &HashSet<(i32, i32)>,
    shallow_crossings: &HashSet<(i32, i32)>,
    cfg: &GameConfig,
    rng: &mut impl RngExt,
) -> TerrainElevation {
    let mut terrain = TerrainElevation::empty_for_config(cfg);
    if !cfg.map.cliffs_enabled || cfg.map.cliff_max_tiers == 0 {
        return terrain;
    }
    let chance = cfg.map.cliff_spawn_chance.clamp(0.0, 1.0);
    if chance <= 0.0 || rng.random_range(0.0_f32..1.0_f32) > chance {
        return terrain;
    }

    let cols = terrain.cols;
    let rows = terrain.rows;
    let total = cols * rows;
    let g = terrain.cell_size;
    let coverage = cfg.map.cliff_coverage.clamp(0.02, 0.50);
    let max_tiers = cfg.map.cliff_max_tiers.clamp(1, 2);
    let min_hub_dist = cfg.map.cliff_min_hub_dist.max(400.0);
    let hub_taper = 700.0_f32;

    // Protected lowland cells: starting base resources/lake/forest (with 3-tile margin) & Hubs.
    let mut keep_lowland = vec![false; total];
    for &(sx, sy) in protected_starting_cells {
        for dy in -3..=3 {
            for dx in -3..=3 {
                if let Some(idx) = terrain.cell_index(sx + dx, sy + dy) {
                    keep_lowland[idx] = true;
                }
            }
        }
    }

    // Step 1: Sample domain-warped multi-octave noise on build-grid coordinates.
    let seed_h: u64 = rng.random();
    let seed_wx: u64 = rng.random();
    let seed_wy: u64 = rng.random();
    let seed_mask: u64 = rng.random();
    let ox = rng.random_range(-500.0_f32..500.0_f32);
    let oy = rng.random_range(-500.0_f32..500.0_f32);
    let wavelength = rng.random_range(24.0_f32..34.0_f32); // ~960..1360px sweeping mesas
    let inv_wave = 1.0 / wavelength;

    let mut heights = vec![0.0_f32; total];
    let mut eligible_vals: Vec<f32> = Vec::with_capacity(total);

    for iy in 0..rows {
        let gy = terrain.min_gy + iy as i32;
        let wy = (gy as f32 + 0.5) * g;
        for ix in 0..cols {
            let gx = terrain.min_gx + ix as i32;
            let wx = (gx as f32 + 0.5) * g;
            let idx = iy * cols + ix;
            let pos = Vec2::new(wx, wy);
            let d_hub = pos.distance(blue_start).min(pos.distance(red_start));
            // Keep both home bases and the strip directly behind each Hub open lowland.
            let behind_blue = wx < blue_start.x + 240.0 && (wy - blue_start.y).abs() < 1150.0;
            let behind_red = wx > red_start.x - 240.0 && (wy - red_start.y).abs() < 1150.0;
            if d_hub < min_hub_dist || keep_lowland[idx] {
                keep_lowland[idx] = true;
                heights[idx] = 0.0;
                continue;
            }
            let nx = gx as f32 * inv_wave + ox;
            let ny = gy as f32 * inv_wave + oy;
            // Perturb the hub falloff boundary with low-frequency noise so cliffs fade organically
            // well away from the Hubs instead of forming a circular ring/crater around base.
            let mask_jitter =
                (fbm_2d(nx * 0.75 + 5.2, ny * 0.75 + 1.9, seed_mask, 2) - 0.5) * 480.0;
            let eff_d = d_hub + mask_jitter;
            let t = ((eff_d - min_hub_dist) / hub_taper).clamp(0.0, 1.0);
            let mut hub_factor = fade(t);
            if behind_blue || behind_red {
                let d_back = if behind_blue {
                    (wy - blue_start.y).abs()
                } else {
                    (wy - red_start.y).abs()
                };
                let back_t = ((d_back - 720.0) / 430.0).clamp(0.0, 1.0);
                hub_factor = hub_factor.min(fade(back_t));
            }
            let warp_x = (fbm_2d(nx + 3.1, ny + 7.4, seed_wx, 2) - 0.5) * 1.15;
            let warp_y = (fbm_2d(nx + 11.7, ny + 2.3, seed_wy, 2) - 0.5) * 1.15;
            let raw = fbm_2d(nx + warp_x, ny + warp_y, seed_h, 3);
            // Subtract a smooth bias rather than multiplying to 0 at a sharp radius so noise hills
            // naturally recede before reaching the Hub keep-clear zone.
            let val = (raw - (1.0 - hub_factor) * 0.65).max(0.0);
            heights[idx] = val;
            if !water_cells.contains(&(gx, gy)) && hub_factor > 0.35 {
                eligible_vals.push(val);
            }
        }
    }

    if eligible_vals.is_empty() {
        return terrain;
    }

    // Quantile thresholds guarantee consistent coverage regardless of seed noise distribution.
    eligible_vals.sort_by(|a, b| a.total_cmp(b));
    let t1_idx = ((1.0 - coverage) * (eligible_vals.len() - 1) as f32).round() as usize;
    let tier1_thresh = eligible_vals[t1_idx.min(eligible_vals.len() - 1)].max(0.35);
    let tier2_thresh = if max_tiers >= 2 {
        let t2_cov = (coverage * 0.28).clamp(0.02, 0.14);
        let t2_idx = ((1.0 - t2_cov) * (eligible_vals.len() - 1) as f32).round() as usize;
        eligible_vals[t2_idx.min(eligible_vals.len() - 1)].max(tier1_thresh + 0.06)
    } else {
        2.0
    };

    for idx in 0..total {
        if heights[idx] >= tier2_thresh {
            terrain.elevation[idx] = 2;
        } else if heights[idx] >= tier1_thresh {
            terrain.elevation[idx] = 1;
        }
    }

    // Step 2: Morphological smoothing + component cleanup (organic curving contours, no noisy teeth).
    for tier in 1..=max_tiers {
        smooth_tier_binary(&mut terrain, tier, 2);
        prune_small_tier_islands(&mut terrain, tier, if tier == 1 { 28 } else { 18 });
        fill_small_tier_holes(&mut terrain, tier, 18);
    }

    // Step 3: Carve water bodies & rivers down to canyon floor (`elevation = 0`) so rivers form canyons!
    for &(wx, wy) in water_cells {
        if let Some(idx) = terrain.cell_index(wx, wy) {
            terrain.elevation[idx] = 0;
        }
    }

    // Step 4: Enforce 1-tier step invariant: tier 2 cells must stay at least 2 tiles inside tier 1
    // (never sheer 2->0 double drops or directly overhanging water without a tier-1 shelf).
    if max_tiers >= 2 {
        let mut demote = Vec::new();
        for iy in 0..rows {
            let gy = terrain.min_gy + iy as i32;
            for ix in 0..cols {
                let gx = terrain.min_gx + ix as i32;
                let idx = iy * cols + ix;
                if terrain.elevation[idx] >= 2 {
                    let mut near_lowland = false;
                    'outer: for dy in -2..=2 {
                        for dx in -2..=2 {
                            if terrain.elevation_at_cell(gx + dx, gy + dy) == 0 {
                                near_lowland = true;
                                break 'outer;
                            }
                        }
                    }
                    if near_lowland {
                        demote.push(idx);
                    }
                }
            }
        }
        for idx in demote {
            terrain.elevation[idx] = 1;
        }
        prune_small_tier_islands(&mut terrain, 2, 16);
    }

    // Prune tiny orphaned plateau slivers sheared off by a river canyon.
    prune_small_tier_islands(&mut terrain, 1, 20);
    // Keep starting zones strictly flat lowland after smoothing.
    for (idx, &kl) in keep_lowland.iter().enumerate() {
        if kl {
            terrain.elevation[idx] = 0;
        }
    }

    // Step 5: Classify perimeter cells bordering strictly lower elevation as impassable `CliffFace`.
    classify_cliff_faces(&mut terrain);

    // Step 6: Carve passable ramps:
    // 6a. Canyon ford ramps: ensure any shallow river crossing bordering a cliff opens onto the plateau.
    let ramp_width = cfg.map.cliff_ramp_width_tiles.clamp(2, 6);
    carve_canyon_ford_ramps(&mut terrain, water_cells, shallow_crossings, ramp_width);

    // 6b. Per-plateau distributed ramps around every plateau perimeter (for each tier).
    let ramps_min = cfg.map.cliff_ramps_per_plateau_min.max(1);
    let ramps_max = cfg.map.cliff_ramps_per_plateau_max.max(ramps_min);
    for tier in 1..=max_tiers {
        carve_plateau_ramps(
            &mut terrain,
            tier,
            water_cells,
            ramp_width,
            ramps_min,
            ramps_max,
            rng,
        );
    }

    // Step 7: Global Blue Hub <-> Red Hub navigability guarantee via 0-1 BFS cliff pass carving.
    let blue_cell = world_to_build_grid(blue_start, cfg);
    let red_cell = world_to_build_grid(red_start, cfg);
    ensure_hub_connectivity(
        &mut terrain,
        blue_cell,
        red_cell,
        water_cells,
        shallow_crossings,
        ramp_width,
    );

    // Step 8: Build cached downhill bitmasks, cliff_cells, and ramp_cells.
    terrain.rebuild_caches();
    terrain
}

fn smooth_tier_binary(terrain: &mut TerrainElevation, tier: u8, passes: usize) {
    let cols = terrain.cols;
    let rows = terrain.rows;
    let mut next = terrain.elevation.clone();
    for _ in 0..passes {
        for iy in 1..rows.saturating_sub(1) {
            for ix in 1..cols.saturating_sub(1) {
                let idx = iy * cols + ix;
                let mut count = 0u32;
                for dy in -1_isize..=1 {
                    for dx in -1_isize..=1 {
                        let nidx =
                            ((iy as isize + dy) as usize) * cols + (ix as isize + dx) as usize;
                        if terrain.elevation[nidx] >= tier {
                            count += 1;
                        }
                    }
                }
                if count >= 5 {
                    next[idx] = next[idx].max(tier);
                } else if count <= 3 && next[idx] == tier {
                    next[idx] = tier - 1;
                }
            }
        }
        terrain.elevation.copy_from_slice(&next);
    }
}

fn prune_small_tier_islands(terrain: &mut TerrainElevation, tier: u8, min_size: usize) {
    let cols = terrain.cols;
    let rows = terrain.rows;
    let total = cols * rows;
    let mut visited = vec![false; total];
    let mut q = VecDeque::new();
    let mut comp = Vec::new();

    for start in 0..total {
        if visited[start] || terrain.elevation[start] < tier {
            continue;
        }
        visited[start] = true;
        q.push_back(start);
        comp.clear();
        while let Some(u) = q.pop_front() {
            comp.push(u);
            let ux = (u % cols) as i32;
            let uy = (u / cols) as i32;
            for &(dx, dy, _) in &CARDINAL_BITS {
                let nx = ux + dx;
                let ny = uy + dy;
                if nx >= 0 && ny >= 0 && nx < cols as i32 && ny < rows as i32 {
                    let nidx = ny as usize * cols + nx as usize;
                    if !visited[nidx] && terrain.elevation[nidx] >= tier {
                        visited[nidx] = true;
                        q.push_back(nidx);
                    }
                }
            }
        }
        if comp.len() < min_size {
            for &u in &comp {
                if terrain.elevation[u] >= tier {
                    terrain.elevation[u] = tier - 1;
                }
            }
        }
    }
}

fn fill_small_tier_holes(terrain: &mut TerrainElevation, tier: u8, max_hole: usize) {
    let cols = terrain.cols;
    let rows = terrain.rows;
    let total = cols * rows;
    let mut visited = vec![false; total];
    let mut q = VecDeque::new();
    let mut comp = Vec::new();

    for start in 0..total {
        if visited[start] || terrain.elevation[start] >= tier {
            continue;
        }
        visited[start] = true;
        q.push_back(start);
        comp.clear();
        let mut touches_edge = false;
        while let Some(u) = q.pop_front() {
            comp.push(u);
            let ux = u % cols;
            let uy = u / cols;
            if ux == 0 || uy == 0 || ux + 1 == cols || uy + 1 == rows {
                touches_edge = true;
            }
            for &(dx, dy, _) in &CARDINAL_BITS {
                let nx = ux as i32 + dx;
                let ny = uy as i32 + dy;
                if nx >= 0 && ny >= 0 && nx < cols as i32 && ny < rows as i32 {
                    let nidx = ny as usize * cols + nx as usize;
                    if !visited[nidx] && terrain.elevation[nidx] < tier {
                        visited[nidx] = true;
                        q.push_back(nidx);
                    }
                }
            }
        }
        if !touches_edge && comp.len() <= max_hole {
            for &u in &comp {
                terrain.elevation[u] = tier;
            }
        }
    }
}

fn classify_cliff_faces(terrain: &mut TerrainElevation) {
    let cols = terrain.cols;
    let rows = terrain.rows;
    terrain.kind.fill(CliffTileKind::Flat);
    for iy in 0..rows {
        let gy = terrain.min_gy + iy as i32;
        for ix in 0..cols {
            let gx = terrain.min_gx + ix as i32;
            let idx = iy * cols + ix;
            let e = terrain.elevation[idx];
            if e == 0 {
                continue;
            }
            let borders_lower = CARDINAL_BITS
                .iter()
                .any(|&(dx, dy, _)| terrain.elevation_at_cell_clamped(gx + dx, gy + dy) < e);
            if borders_lower {
                terrain.kind[idx] = CliffTileKind::CliffFace;
            }
        }
    }
}

/// Checks if a cliff cell `(gx, gy)` at `tier` can cleanly become a ramp: it must border at least
/// one dry (non-water, non-cliff) cell at `tier - 1` on one side and a `Flat` cell at `tier` on
/// the opposite side (or adjacent side).
fn ramp_downhill_dir(
    terrain: &TerrainElevation,
    gx: i32,
    gy: i32,
    tier: u8,
    water_cells: &HashSet<(i32, i32)>,
) -> Option<(i32, i32)> {
    for &(dx, dy, _) in &CARDINAL_BITS {
        let low = (gx + dx, gy + dy);
        let high = (gx - dx, gy - dy);
        if terrain.cell_index(low.0, low.1).is_none()
            || terrain.cell_index(high.0, high.1).is_none()
        {
            continue;
        }
        let low_ok = !water_cells.contains(&low)
            && terrain.elevation_at_cell(low.0, low.1) == tier - 1
            && terrain.kind_at_cell(low.0, low.1) != CliffTileKind::CliffFace;
        let high_ok = terrain.elevation_at_cell(high.0, high.1) == tier
            && terrain.kind_at_cell(high.0, high.1) == CliffTileKind::Flat;
        if low_ok && high_ok {
            return Some((dx, dy));
        }
    }
    None
}

fn count_widenable_ramp_cells(
    terrain: &TerrainElevation,
    anchor: (i32, i32),
    downhill_dir: (i32, i32),
    tier: u8,
    width: usize,
    water_cells: &HashSet<(i32, i32)>,
) -> usize {
    let perp = (-downhill_dir.1, downhill_dir.0);
    let mut count = 0usize;
    let max_step = width as i32;
    let mut offsets: Vec<i32> = vec![0];
    for d in 1..=max_step {
        offsets.push(d);
        offsets.push(-d);
    }
    for step in offsets {
        if count >= width {
            break;
        }
        let cx = anchor.0 + perp.0 * step;
        let cy = anchor.1 + perp.1 * step;
        let Some(idx) = terrain.cell_index(cx, cy) else {
            continue;
        };
        if terrain.elevation[idx] != tier || terrain.kind[idx] != CliffTileKind::CliffFace {
            continue;
        }
        let low = (cx + downhill_dir.0, cy + downhill_dir.1);
        let high = (cx - downhill_dir.0, cy - downhill_dir.1);
        let low_ok = !water_cells.contains(&low)
            && terrain.elevation_at_cell(low.0, low.1) == tier - 1
            && terrain.kind_at_cell(low.0, low.1) != CliffTileKind::CliffFace;
        let high_ok = terrain.elevation_at_cell(high.0, high.1) == tier
            && terrain.kind_at_cell(high.0, high.1) != CliffTileKind::CliffFace;
        if low_ok && high_ok {
            count += 1;
        }
    }
    count
}

fn widen_ramp_along_contour(
    terrain: &mut TerrainElevation,
    anchor: (i32, i32),
    downhill_dir: (i32, i32),
    tier: u8,
    width: usize,
    water_cells: &HashSet<(i32, i32)>,
) -> usize {
    let perp = (-downhill_dir.1, downhill_dir.0);
    let mut carved = 0usize;
    let max_step = width as i32;
    let mut offsets: Vec<i32> = vec![0];
    for d in 1..=max_step {
        offsets.push(d);
        offsets.push(-d);
    }
    for step in offsets {
        if carved >= width {
            break;
        }
        let cx = anchor.0 + perp.0 * step;
        let cy = anchor.1 + perp.1 * step;
        let Some(idx) = terrain.cell_index(cx, cy) else {
            continue;
        };
        if terrain.elevation[idx] != tier || terrain.kind[idx] != CliffTileKind::CliffFace {
            continue;
        }
        let low = (cx + downhill_dir.0, cy + downhill_dir.1);
        let high = (cx - downhill_dir.0, cy - downhill_dir.1);
        let low_ok = !water_cells.contains(&low)
            && terrain.elevation_at_cell(low.0, low.1) == tier - 1
            && terrain.kind_at_cell(low.0, low.1) != CliffTileKind::CliffFace;
        let high_ok = terrain.elevation_at_cell(high.0, high.1) == tier
            && terrain.kind_at_cell(high.0, high.1) != CliffTileKind::CliffFace;
        if low_ok && high_ok {
            terrain.kind[idx] = CliffTileKind::Ramp;
            carved += 1;
        }
    }
    carved
}

fn carve_canyon_ford_ramps(
    terrain: &mut TerrainElevation,
    water_cells: &HashSet<(i32, i32)>,
    shallow_crossings: &HashSet<(i32, i32)>,
    ramp_width: usize,
) {
    if shallow_crossings.is_empty() {
        return;
    }
    // Deep water (non-crossing) blocks ramps; shallow crossings are passable ford entry points.
    let deep_water: HashSet<(i32, i32)> = water_cells
        .iter()
        .copied()
        .filter(|c| !shallow_crossings.contains(c))
        .collect();

    let mut ford_list: Vec<(i32, i32)> = shallow_crossings.iter().copied().collect();
    ford_list.sort_unstable();

    // Clear any CliffFace within 2 tiles of a shallow crossing so canyon walls never pinch
    // ford approaches for wide HeavyCombat / Artillery units.
    for (fx, fy) in ford_list {
        for dy in -2_i32..=2 {
            for dx in -2_i32..=2 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let cx = fx + dx;
                let cy = fy + dy;
                let Some(idx) = terrain.cell_index(cx, cy) else {
                    continue;
                };
                if terrain.elevation[idx] == 1 && terrain.kind[idx] == CliffTileKind::CliffFace {
                    let downhill = if dx.abs() >= dy.abs() {
                        (-dx.signum(), 0)
                    } else {
                        (0, -dy.signum())
                    };
                    widen_ramp_along_contour(
                        terrain,
                        (cx, cy),
                        downhill,
                        1,
                        ramp_width,
                        &deep_water,
                    );
                    if terrain.kind[idx] == CliffTileKind::CliffFace {
                        terrain.kind[idx] = CliffTileKind::Ramp;
                    }
                }
            }
        }
    }
}

fn carve_plateau_ramps(
    terrain: &mut TerrainElevation,
    tier: u8,
    water_cells: &HashSet<(i32, i32)>,
    ramp_width: usize,
    ramps_min: usize,
    ramps_max: usize,
    rng: &mut impl RngExt,
) {
    let cols = terrain.cols;
    let rows = terrain.rows;
    let total = cols * rows;
    let mut visited = vec![false; total];
    let mut q = VecDeque::new();

    for start in 0..total {
        if visited[start] || terrain.elevation[start] < tier {
            continue;
        }
        visited[start] = true;
        q.push_back(start);
        let mut comp_cells: Vec<(i32, i32)> = Vec::new();
        while let Some(u) = q.pop_front() {
            comp_cells.push(terrain.index_to_cell(u));
            let ux = (u % cols) as i32;
            let uy = (u / cols) as i32;
            for &(dx, dy, _) in &CARDINAL_BITS {
                let nx = ux + dx;
                let ny = uy + dy;
                if nx >= 0 && ny >= 0 && nx < cols as i32 && ny < rows as i32 {
                    let nidx = ny as usize * cols + nx as usize;
                    if !visited[nidx] && terrain.elevation[nidx] >= tier {
                        visited[nidx] = true;
                        q.push_back(nidx);
                    }
                }
            }
        }

        // Gather clean ramp anchor candidates along this plateau's rim, preferring straight
        // segments wide enough for full-width ramps (avoiding 1-tile corner pinholes).
        let mut wide_candidates: Vec<((i32, i32), (i32, i32))> = Vec::new();
        let mut fallback_candidates: Vec<((i32, i32), (i32, i32))> = Vec::new();
        let mut existing_ramps: Vec<(i32, i32)> = Vec::new();
        let min_preferred_width = ramp_width.clamp(2, 3);
        for &(gx, gy) in &comp_cells {
            if terrain.elevation_at_cell(gx, gy) != tier {
                continue;
            }
            match terrain.kind_at_cell(gx, gy) {
                CliffTileKind::Ramp => existing_ramps.push((gx, gy)),
                CliffTileKind::CliffFace => {
                    if let Some(dir) = ramp_downhill_dir(terrain, gx, gy, tier, water_cells) {
                        let w = count_widenable_ramp_cells(
                            terrain,
                            (gx, gy),
                            dir,
                            tier,
                            ramp_width,
                            water_cells,
                        );
                        if w >= min_preferred_width {
                            wide_candidates.push(((gx, gy), dir));
                        } else if w >= 2 {
                            fallback_candidates.push(((gx, gy), dir));
                        }
                    }
                }
                CliffTileKind::Flat => {}
            }
        }
        let candidates = if !wide_candidates.is_empty() {
            wide_candidates
        } else {
            fallback_candidates
        };
        if candidates.is_empty() {
            continue;
        }

        // Scale desired ramps by both plateau footprint and perimeter length so large mesas never
        // have 1,500px+ uninterrupted cliff walls without access ramps.
        let rim_count = comp_cells
            .iter()
            .filter(|&&(gx, gy)| {
                terrain.elevation_at_cell(gx, gy) == tier
                    && terrain.kind_at_cell(gx, gy) == CliffTileKind::CliffFace
            })
            .count();
        let area_cap = if comp_cells.len() < 75 {
            1
        } else if comp_cells.len() < 160 {
            2
        } else {
            ramps_max
        };
        let perim_min = (rim_count / 28).clamp(ramps_min.min(area_cap), area_cap);
        let target_ramps = rng
            .random_range(perim_min..=ramps_max.min(area_cap).max(perim_min))
            .max(1);

        let min_spacing_sq = (12.0_f32).powi(2);
        let mut chosen: Vec<(i32, i32)> = existing_ramps;

        // On medium/large plateaus, seed opposite East and West ramps when both faces have clean
        // ramp candidates so neither Blue nor Red is locked out of climbing a midfield plateau.
        if rim_count >= 45 && target_ramps >= 2 {
            for want_dx in [1_i32, -1_i32] {
                if chosen.len() >= target_ramps {
                    break;
                }
                let facing: Vec<((i32, i32), (i32, i32))> = candidates
                    .iter()
                    .copied()
                    .filter(|&((gx, gy), (dx, _))| {
                        dx == want_dx
                            && terrain.kind_at_cell(gx, gy) == CliffTileKind::CliffFace
                            && chosen.iter().all(|&(rx, ry)| {
                                let ddx = (gx - rx) as f32;
                                let ddy = (gy - ry) as f32;
                                ddx * ddx + ddy * ddy >= min_spacing_sq
                            })
                    })
                    .collect();
                if !facing.is_empty() {
                    let pick = rng.random_range(0..facing.len());
                    let (anchor, dir) = facing[pick];
                    if widen_ramp_along_contour(terrain, anchor, dir, tier, ramp_width, water_cells)
                        > 0
                    {
                        chosen.push(anchor);
                    }
                }
            }
        }

        // First pick a random seed anchor if none already carved.
        if chosen.is_empty() {
            let pick = rng.random_range(0..candidates.len());
            let (anchor, dir) = candidates[pick];
            if widen_ramp_along_contour(terrain, anchor, dir, tier, ramp_width, water_cells) > 0 {
                chosen.push(anchor);
            }
        }

        // Greedily pick remaining anchors maximizing minimum distance to existing ramps.
        while chosen.len() < target_ramps {
            let best = candidates
                .iter()
                .filter(|&&((gx, gy), _)| {
                    terrain.kind_at_cell(gx, gy) == CliffTileKind::CliffFace
                        && chosen.iter().all(|&(rx, ry)| {
                            let dx = (gx - rx) as f32;
                            let dy = (gy - ry) as f32;
                            dx * dx + dy * dy >= min_spacing_sq
                        })
                })
                .max_by(|&&((ax, ay), _), &&((bx, by), _)| {
                    let da = chosen
                        .iter()
                        .map(|&(rx, ry)| (ax - rx).pow(2) + (ay - ry).pow(2))
                        .min()
                        .unwrap_or(0);
                    let db = chosen
                        .iter()
                        .map(|&(rx, ry)| (bx - rx).pow(2) + (by - ry).pow(2))
                        .min()
                        .unwrap_or(0);
                    da.cmp(&db)
                })
                .copied();
            let Some((anchor, dir)) = best else {
                break;
            };
            if widen_ramp_along_contour(terrain, anchor, dir, tier, ramp_width, water_cells) > 0 {
                chosen.push(anchor);
            } else {
                break;
            }
        }
    }
}

/// Guarantees that if Red Hub was ground-reachable from Blue Hub for wide Heavy Combat units
/// (`2x2` build-grid clearance = `80px`) without cliffs, it remains ground-reachable WITH cliffs
/// by carving minimal wide ramp openings via 0-1 BFS over `2x2` passable blocks.
fn ensure_hub_connectivity(
    terrain: &mut TerrainElevation,
    blue_cell: (i32, i32),
    red_cell: (i32, i32),
    water_cells: &HashSet<(i32, i32)>,
    shallow_crossings: &HashSet<(i32, i32)>,
    ramp_width: usize,
) {
    let cols = terrain.cols;
    let rows = terrain.rows;
    if cols < 2 || rows < 2 {
        return;
    }
    let total = cols * rows;

    let mut deep_water = vec![false; total];
    for &(wx, wy) in water_cells {
        if !shallow_crossings.contains(&(wx, wy))
            && let Some(idx) = terrain.cell_index(wx, wy)
        {
            deep_water[idx] = true;
        }
    }

    // Node grid over 2x2 build-cell blocks `(bx, by)` covering `(bx..=bx+1, by..=by+1)`.
    // Any 2x2 block free of deep water and CliffFace provides >= 40px half-width clearance,
    // cleanly fitting HeavyCombat (body_radius = 22.0) and Artillery through every gap/ramp.
    let bcols = cols - 1;
    let brows = rows - 1;
    let btotal = bcols * brows;
    let block_has_water = |bx: usize, by: usize| -> bool {
        deep_water[by * cols + bx]
            || deep_water[by * cols + bx + 1]
            || deep_water[(by + 1) * cols + bx]
            || deep_water[(by + 1) * cols + bx + 1]
    };
    let block_cliff_cost = |bx: usize, by: usize, kind: &[CliffTileKind]| -> u32 {
        u32::from(kind[by * cols + bx] == CliffTileKind::CliffFace)
            + u32::from(kind[by * cols + bx + 1] == CliffTileKind::CliffFace)
            + u32::from(kind[(by + 1) * cols + bx] == CliffTileKind::CliffFace)
            + u32::from(kind[(by + 1) * cols + bx + 1] == CliffTileKind::CliffFace)
    };

    let to_block = |cell: (i32, i32)| -> Option<usize> {
        let ix = (cell.0 - terrain.min_gx).clamp(0, bcols as i32 - 1) as usize;
        let iy = (cell.1 - terrain.min_gy).clamp(0, brows as i32 - 1) as usize;
        if !block_has_water(ix, iy) {
            return Some(iy * bcols + ix);
        }
        // Fallback to nearest non-water 2x2 block beside the Hub.
        for r in 1..=6_isize {
            for dy in -r..=r {
                for dx in -r..=r {
                    let nx = ix as isize + dx;
                    let ny = iy as isize + dy;
                    if nx >= 0
                        && ny >= 0
                        && nx < bcols as isize
                        && ny < brows as isize
                        && !block_has_water(nx as usize, ny as usize)
                    {
                        return Some(ny as usize * bcols + nx as usize);
                    }
                }
            }
        }
        None
    };

    let Some(start_b) = to_block(blue_cell) else {
        return;
    };
    let Some(goal_b) = to_block(red_cell) else {
        return;
    };

    // 0-1 / small-weight Dijkstra via bucketed VecDeque: cost 0 for open 2x2 blocks,
    // cost = cliff cells inside the 2x2 block (1..=4).
    let mut dist = vec![u32::MAX; btotal];
    let mut prev = vec![usize::MAX; btotal];
    let mut dq = VecDeque::new();
    dist[start_b] = 0;
    dq.push_front(start_b);

    while let Some(u) = dq.pop_front() {
        let d = dist[u];
        if u == goal_b {
            break;
        }
        let ux = (u % bcols) as i32;
        let uy = (u / bcols) as i32;
        for &(dx, dy, _) in &CARDINAL_BITS {
            let nx = ux + dx;
            let ny = uy + dy;
            if nx < 0 || ny < 0 || nx >= bcols as i32 || ny >= brows as i32 {
                continue;
            }
            let bx = nx as usize;
            let by = ny as usize;
            if block_has_water(bx, by) {
                continue;
            }
            let v = by * bcols + bx;
            let step_cost = block_cliff_cost(bx, by, &terrain.kind);
            let nd = d + step_cost;
            if nd < dist[v] {
                dist[v] = nd;
                prev[v] = u;
                if step_cost == 0 {
                    dq.push_front(v);
                } else {
                    dq.push_back(v);
                }
            }
        }
    }

    // Either already Heavy-navigable with 0 cliff crossings, or blocked by a zero-crossing river.
    if dist[goal_b] == 0 || dist[goal_b] == u32::MAX {
        return;
    }

    // Open every CliffFace cell touched by the 2x2 blocks along the minimal-crossing path.
    let mut breached = Vec::new();
    let mut cur = goal_b;
    while cur != usize::MAX {
        let bx = cur % bcols;
        let by = cur / bcols;
        for (ox, oy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let idx = (by + oy) * cols + (bx + ox);
            if terrain.kind[idx] == CliffTileKind::CliffFace {
                breached.push(terrain.index_to_cell(idx));
            }
        }
        if cur == start_b {
            break;
        }
        cur = prev[cur];
    }

    let deep_set: HashSet<(i32, i32)> = water_cells
        .iter()
        .copied()
        .filter(|c| !shallow_crossings.contains(c))
        .collect();
    for (gx, gy) in breached {
        let Some(idx) = terrain.cell_index(gx, gy) else {
            continue;
        };
        if terrain.kind[idx] != CliffTileKind::CliffFace {
            continue;
        }
        let tier = terrain.elevation[idx].max(1);
        if let Some(dir) = ramp_downhill_dir(terrain, gx, gy, tier, &deep_set) {
            widen_ramp_along_contour(terrain, (gx, gy), dir, tier, ramp_width, &deep_set);
        }
        terrain.kind[idx] = CliffTileKind::Ramp;
    }
}
