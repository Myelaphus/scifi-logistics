use bevy::prelude::*;
use std::collections::{HashMap, HashSet, VecDeque};

use crate::config::GameConfig;

/// Threshold below which a water tile or body is considered dried up.
pub const WATER_DRY_EPS: f32 = 0.05;

/// Per-tile component for a 1x1 build-grid cell belonging to a body of water.
/// Ground units cannot traverse active water tiles (`remaining > WATER_DRY_EPS`),
/// and buildings/lines/trenches cannot be placed on them. When a body of water is drained,
/// higher-elevation shoreline tiles dry up and despawn first so water recedes toward the center.
#[derive(Component, Clone, Copy, Debug)]
pub struct WaterTile {
    pub body_id: u32,
    pub cell: (i32, i32),
    /// Basin bed elevation (`0.0` at the deepest center, higher toward outer shorelines).
    pub bed_elevation: f32,
    /// Current water volume held on this tile.
    pub remaining: f32,
    /// Full water volume held on this tile when the body is at 100% capacity.
    pub max_water: f32,
    /// Normalized depth ratio in `0.0..=1.0` relative to the body's full maximum depth
    /// (used for visual depth shading: deep blue in center, shallow cyan near shorelines).
    pub depth_fraction: f32,
    /// True for shallow river crossing (ford) tiles: visually water and blocks building placement,
    /// but passable to ground units (`NavGrid` excludes shallow crossings from water obstacles).
    pub is_shallow_crossing: bool,
}

/// Aggregate state for a single body of water.
///
/// Tracks total remaining water volume and computes exact water-table recession toward
/// the body's deepest interior `center` as water is drained.
#[derive(Clone, Debug)]
pub struct WaterBody {
    pub id: u32,
    /// Deepest interior center of the water body (world coordinates), toward which water recedes.
    pub center: Vec2,
    /// Total remaining water volume across all tiles in this body.
    pub remaining: f32,
    /// Initial full water volume of this body.
    pub max_water: f32,
    /// Current water surface level `L` in basin-elevation units.
    pub surface_level: f32,
    /// Full water surface level `L_max` at 100% capacity.
    pub max_surface_level: f32,
    /// Volume units per unit of elevation-depth on one tile (`sum(scale * (L_max - h_i)) == max_water`).
    pub volume_per_depth: f32,
    /// Original number of submerged tiles when full.
    pub initial_tiles: usize,
    /// Current number of active submerged tiles (`remaining > WATER_DRY_EPS`).
    pub active_tiles: usize,
    /// Sorted bed elevations of all original tiles (ascending, deepest first) for exact
    /// closed-form inversion of `remaining -> surface_level`.
    pub sorted_elevations: Vec<f32>,
    /// True when `remaining` changed and `WaterTile` entities need their depths/despawns synced.
    pub dirty: bool,
}

impl WaterBody {
    /// Fraction of original water remaining (`0.0..=1.0`).
    #[inline]
    pub fn fill_fraction(&self) -> f32 {
        if self.max_water <= 0.0 {
            0.0
        } else {
            (self.remaining / self.max_water).clamp(0.0, 1.0)
        }
    }

    /// True if this body of water has completely dried out.
    #[inline]
    pub fn is_dry(&self) -> bool {
        self.remaining <= WATER_DRY_EPS || self.active_tiles == 0
    }

    /// Computes a tile's water volume and normalized depth fraction at the current `surface_level`.
    #[inline]
    pub fn tile_water_at(&self, bed_elevation: f32) -> (f32, f32) {
        if self.remaining <= WATER_DRY_EPS || self.surface_level <= bed_elevation {
            return (0.0, 0.0);
        }
        let depth = (self.surface_level - bed_elevation).max(0.0);
        let volume = depth * self.volume_per_depth;
        if volume <= WATER_DRY_EPS {
            return (0.0, 0.0);
        }
        let depth_frac = if self.max_surface_level > 0.0 {
            (depth / self.max_surface_level).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (volume, depth_frac)
    }

    /// Drains up to `amount` units of water from this body, updating its surface level
    /// so outer shoreline tiles recede toward `center`. Returns the exact volume drained.
    pub fn drain(&mut self, amount: f32) -> f32 {
        if amount <= 0.0 || self.remaining <= WATER_DRY_EPS {
            return 0.0;
        }
        let taken = amount.min(self.remaining);
        self.remaining = (self.remaining - taken).max(0.0);
        if self.remaining <= WATER_DRY_EPS {
            self.remaining = 0.0;
        }
        self.recompute_surface_level();
        self.dirty = true;
        taken
    }

    /// Exact piecewise-linear inversion from total volume `self.remaining` to basin `surface_level`.
    /// Preserves exact volume conservation: `sum_i max(0, L - h_i) * volume_per_depth == remaining`.
    pub fn recompute_surface_level(&mut self) {
        if self.remaining <= WATER_DRY_EPS
            || self.sorted_elevations.is_empty()
            || self.volume_per_depth <= 0.0
        {
            self.remaining = 0.0;
            self.surface_level = 0.0;
            self.active_tiles = 0;
            return;
        }

        let target_depth_sum = self.remaining / self.volume_per_depth;
        let n = self.sorted_elevations.len();
        let mut prefix_h = 0.0_f32;
        let mut solved_l = 0.0_f32;
        for k in 1..=n {
            prefix_h += self.sorted_elevations[k - 1];
            let cand_l = (target_depth_sum + prefix_h) / (k as f32);
            if k == n || cand_l <= self.sorted_elevations[k] {
                solved_l = cand_l.max(self.sorted_elevations[0]);
                break;
            }
        }
        self.surface_level = solved_l.clamp(0.0, self.max_surface_level);
        self.active_tiles = self
            .sorted_elevations
            .iter()
            .filter(|&&h| (self.surface_level - h) * self.volume_per_depth > WATER_DRY_EPS)
            .count();
    }
}

/// Global registry tracking every body of water in the current match.
#[derive(Resource, Default, Clone, Debug)]
pub struct WaterBodies {
    pub bodies: HashMap<u32, WaterBody>,
    pub next_id: u32,
}

impl WaterBodies {
    pub fn allocate_id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id
    }

    pub fn register(&mut self, body: WaterBody) {
        self.bodies.insert(body.id, body);
    }

    pub fn get(&self, body_id: u32) -> Option<&WaterBody> {
        self.bodies.get(&body_id)
    }

    pub fn get_mut(&mut self, body_id: u32) -> Option<&mut WaterBody> {
        self.bodies.get_mut(&body_id)
    }

    /// Drains up to `amount` units of water from `body_id`, causing it to recede toward its center.
    /// Returns the exact amount drained (`0.0` if unknown or already dry).
    pub fn drain(&mut self, body_id: u32, amount: f32) -> f32 {
        self.bodies
            .get_mut(&body_id)
            .map(|b| b.drain(amount))
            .unwrap_or(0.0)
    }

    /// Total remaining water volume across all water bodies on the map.
    pub fn total_remaining(&self) -> f32 {
        self.bodies.values().map(|b| b.remaining).sum()
    }

    /// Clears all bodies of water (used on match reset).
    pub fn reset(&mut self) {
        self.bodies.clear();
        self.next_id = 0;
    }
}

/// Computed initial layout for a single tile in a `WaterBasinProfile`.
#[derive(Clone, Copy, Debug)]
pub struct WaterBasinTile {
    pub cell: (i32, i32),
    pub pos: Vec2,
    pub bed_elevation: f32,
    pub remaining: f32,
    pub depth_fraction: f32,
}

/// Computed basin layout for a set of grid cells forming a body of water.
#[derive(Clone, Debug)]
pub struct WaterBasinProfile {
    pub body: WaterBody,
    pub tiles: Vec<WaterBasinTile>,
}

/// Computes a smooth, shoreline-to-center basin elevation profile for `cells`.
///
/// Uses BFS distance from the shoreline (`shore_dist`) combined with distance to the deepest
/// interior centroid so that:
/// - Outer shoreline tiles always have higher bed elevation than interior tiles (no dry holes
///   appear inside a lake while draining).
/// - Within each shoreline ring, tips/peninsulas furthest from the center dry first.
/// - Total water across all tiles equals `cells.len() as f32 * water_per_tile`.
pub fn compute_water_basin_profile(
    body_id: u32,
    cells: &[(i32, i32)],
    water_per_tile: f32,
    cfg: &GameConfig,
) -> WaterBasinProfile {
    let g = cfg.map.build_grid_size.max(8.0);
    let cell_world = |gx: i32, gy: i32| Vec2::new((gx as f32 + 0.5) * g, (gy as f32 + 0.5) * g);

    let cell_set: HashSet<(i32, i32)> = cells.iter().copied().collect();
    const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

    // 1. Multi-source BFS from shoreline cells (distance 1 = touches non-water)
    let mut shore_dist: HashMap<(i32, i32), u32> = HashMap::with_capacity(cells.len());
    let mut queue: VecDeque<(i32, i32)> = VecDeque::new();
    for &c in cells {
        let on_shore = DIRS
            .iter()
            .any(|&(dx, dy)| !cell_set.contains(&(c.0 + dx, c.1 + dy)));
        if on_shore {
            shore_dist.insert(c, 1);
            queue.push_back(c);
        }
    }
    while let Some(cur) = queue.pop_front() {
        let d = shore_dist[&cur];
        for (dx, dy) in DIRS {
            let nb = (cur.0 + dx, cur.1 + dy);
            if cell_set.contains(&nb) && !shore_dist.contains_key(&nb) {
                shore_dist.insert(nb, d + 1);
                queue.push_back(nb);
            }
        }
    }

    // 2. Deepest interior center = centroid of cells with maximum shore_dist
    let max_shore = shore_dist.values().copied().max().unwrap_or(1);
    let mut deep_sum = Vec2::ZERO;
    let mut deep_count = 0usize;
    for &c in cells {
        if shore_dist.get(&c).copied().unwrap_or(1) == max_shore {
            deep_sum += cell_world(c.0, c.1);
            deep_count += 1;
        }
    }
    let center = if deep_count > 0 {
        deep_sum / deep_count as f32
    } else if let Some(&first) = cells.first() {
        cell_world(first.0, first.1)
    } else {
        Vec2::ZERO
    };

    let max_center_dist = cells
        .iter()
        .map(|&(gx, gy)| cell_world(gx, gy).distance(center))
        .fold(0.0_f32, f32::max);

    // 3. Depth score: integer shore_dist dominates + smooth radial bonus toward center
    let mut raw_scores: Vec<((i32, i32), Vec2, f32)> = Vec::with_capacity(cells.len());
    let mut max_score = 0.0_f32;
    for &c in cells {
        let wp = cell_world(c.0, c.1);
        let sd = shore_dist.get(&c).copied().unwrap_or(1) as f32;
        let norm_r = if max_center_dist > 0.01 {
            (wp.distance(center) / max_center_dist).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let score = sd + (1.0 - norm_r) * 0.85;
        if score > max_score {
            max_score = score;
        }
        raw_scores.push((c, wp, score));
    }

    let mut max_elev = 0.0_f32;
    let mut elevations: Vec<((i32, i32), Vec2, f32)> = Vec::with_capacity(cells.len());
    for (c, wp, score) in raw_scores {
        let elev = (max_score - score).max(0.0);
        if elev > max_elev {
            max_elev = elev;
        }
        elevations.push((c, wp, elev));
    }

    // 4. Full water surface level leaves positive depth even at the shallowest shoreline
    let max_surface_level = max_elev + 0.65;
    let full_depth_sum: f32 = elevations
        .iter()
        .map(|&(_, _, h)| (max_surface_level - h).max(0.0))
        .sum();
    let max_water = (cells.len() as f32 * water_per_tile).max(0.0);
    let volume_per_depth = if full_depth_sum > 0.0001 {
        max_water / full_depth_sum
    } else {
        0.0
    };

    let mut sorted_elevations: Vec<f32> = elevations.iter().map(|&(_, _, h)| h).collect();
    sorted_elevations.sort_by(|a, b| a.total_cmp(b));

    let body = WaterBody {
        id: body_id,
        center,
        remaining: max_water,
        max_water,
        surface_level: max_surface_level,
        max_surface_level,
        volume_per_depth,
        initial_tiles: cells.len(),
        active_tiles: cells.len(),
        sorted_elevations,
        dirty: false,
    };

    let tiles = elevations
        .into_iter()
        .map(|(cell, pos, bed_elevation)| {
            let (remaining, depth_fraction) = body.tile_water_at(bed_elevation);
            WaterBasinTile {
                cell,
                pos,
                bed_elevation,
                remaining,
                depth_fraction,
            }
        })
        .collect();

    WaterBasinProfile { body, tiles }
}
