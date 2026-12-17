use bevy::prelude::*;

use crate::nav::grid::{NavGrid, box_signed_distance};

impl NavGrid {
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

    /// True if build-grid cell `(gx, gy)` is an impassable cliff face tile.
    #[inline]
    pub fn is_cliff_cell(&self, gx: i32, gy: i32) -> bool {
        if self.cliff_tile_count == 0 {
            return false;
        }
        let ux = gx + self.water_half_cols;
        let uy = gy + self.water_half_rows;
        if ux < 0 || uy < 0 || ux >= self.water_cols as i32 || uy >= self.water_rows as i32 {
            return false;
        }
        self.cliff_cells[uy as usize * self.water_cols + ux as usize]
    }

    /// True if world position `pos` lies inside an impassable cliff face tile.
    #[inline]
    pub fn is_cliff_at(&self, pos: Vec2) -> bool {
        if self.cliff_tile_count == 0 {
            return false;
        }
        let gx = (pos.x / self.build_grid_size).floor() as i32;
        let gy = (pos.y / self.build_grid_size).floor() as i32;
        self.is_cliff_cell(gx, gy)
    }

    /// True if build-grid cell `(gx, gy)` is a completed road tile.
    #[inline]
    pub fn is_road_cell(&self, gx: i32, gy: i32) -> bool {
        if self.road_tile_count == 0 {
            return false;
        }
        let ux = gx + self.water_half_cols;
        let uy = gy + self.water_half_rows;
        if ux < 0 || uy < 0 || ux >= self.water_cols as i32 || uy >= self.water_rows as i32 {
            return false;
        }
        self.road_cells[uy as usize * self.water_cols + ux as usize]
    }

    /// True if world position `pos` lies on a completed road tile.
    #[inline]
    pub fn is_road_at(&self, pos: Vec2) -> bool {
        if self.road_tile_count == 0 {
            return false;
        }
        let gx = (pos.x / self.build_grid_size).floor() as i32;
        let gy = (pos.y / self.build_grid_size).floor() as i32;
        self.is_road_cell(gx, gy)
    }

    /// True if build-grid cell `(gx, gy)` is a cliff ramp tile.
    #[inline]
    pub fn is_ramp_cell(&self, gx: i32, gy: i32) -> bool {
        if self.ramp_tile_count == 0 {
            return false;
        }
        let ux = gx + self.water_half_cols;
        let uy = gy + self.water_half_rows;
        if ux < 0 || uy < 0 || ux >= self.water_cols as i32 || uy >= self.water_rows as i32 {
            return false;
        }
        self.ramp_cells[uy as usize * self.water_cols + ux as usize]
    }

    /// True if world position `pos` lies on a cliff ramp tile.
    #[inline]
    pub fn is_ramp_at(&self, pos: Vec2) -> bool {
        if self.ramp_tile_count == 0 {
            return false;
        }
        let gx = (pos.x / self.build_grid_size).floor() as i32;
        let gy = (pos.y / self.build_grid_size).floor() as i32;
        self.is_ramp_cell(gx, gy)
    }

    /// True if build-grid cell `(gx, gy)` is a passable shallow river crossing tile.
    #[inline]
    pub fn is_crossing_cell(&self, gx: i32, gy: i32) -> bool {
        if self.crossing_tile_count == 0 {
            return false;
        }
        let ux = gx + self.water_half_cols;
        let uy = gy + self.water_half_rows;
        if ux < 0 || uy < 0 || ux >= self.water_cols as i32 || uy >= self.water_rows as i32 {
            return false;
        }
        self.crossing_cells[uy as usize * self.water_cols + ux as usize]
    }

    /// True if world position `pos` lies on a shallow river crossing tile.
    #[inline]
    pub fn is_crossing_at(&self, pos: Vec2) -> bool {
        if self.crossing_tile_count == 0 {
            return false;
        }
        let gx = (pos.x / self.build_grid_size).floor() as i32;
        let gy = (pos.y / self.build_grid_size).floor() as i32;
        self.is_crossing_cell(gx, gy)
    }

    /// Returns the ground movement speed multiplier at `pos` (road > river crossing > cliff ramp > default).
    #[inline]
    pub fn ground_speed_multiplier_at(&self, pos: Vec2, cfg: &crate::config::GameConfig) -> f32 {
        let gx = (pos.x / self.build_grid_size).floor() as i32;
        let gy = (pos.y / self.build_grid_size).floor() as i32;
        if self.is_road_cell(gx, gy) {
            cfg.terrain_speed.road_mult
        } else if self.is_crossing_cell(gx, gy) {
            cfg.terrain_speed.river_crossing_mult
        } else if self.is_ramp_cell(gx, gy) {
            cfg.terrain_speed.cliff_ramp_mult
        } else {
            cfg.terrain_speed.default_mult
        }
    }

    /// O(1) check whether any HPA* chunk overlapping the padded bounding box of `a..=b` contains a road.
    #[inline]
    pub(crate) fn has_road_near_segment(&self, a: Vec2, b: Vec2, pad_chunks: usize) -> bool {
        if self.road_tile_count == 0 {
            return false;
        }
        let (acx, acy) = self.world_to_cell(a);
        let (bcx, bcy) = self.world_to_cell(b);
        let (aqx, aqy) = self.hpa.cell_to_chunk(acx, acy);
        let (bqx, bqy) = self.hpa.cell_to_chunk(bcx, bcy);
        let qx0 = aqx.min(bqx).saturating_sub(pad_chunks);
        let qx1 = (aqx.max(bqx) + pad_chunks).min(self.hpa.chunk_cols.saturating_sub(1));
        let qy0 = aqy.min(bqy).saturating_sub(pad_chunks);
        let qy1 = (aqy.max(bqy) + pad_chunks).min(self.hpa.chunk_rows.saturating_sub(1));
        for qy in qy0..=qy1 {
            let row = qy * self.hpa.chunk_cols;
            for qx in qx0..=qx1 {
                if self.chunk_has_road[row + qx] {
                    return true;
                }
            }
        }
        false
    }

    /// True if every sampled point along `a -> b` (except short endpoints) already rides on a road.
    #[inline]
    pub(crate) fn segment_mostly_on_road(&self, a: Vec2, b: Vec2) -> bool {
        if self.road_tile_count == 0 {
            return false;
        }
        let dist = a.distance(b);
        let steps = ((dist / self.build_grid_size).ceil() as usize).clamp(2, 24);
        let mut on_road = 0usize;
        for i in 1..steps {
            let t = i as f32 / steps as f32;
            if self.is_road_at(a.lerp(b, t)) {
                on_road += 1;
            }
        }
        on_road * 5 >= (steps - 1) * 4
    }

    /// True if build-grid cell `(gx, gy)` is impassable terrain (deep water OR cliff face).
    #[inline]
    pub fn is_impassable_terrain_cell(&self, gx: i32, gy: i32) -> bool {
        self.is_water_cell(gx, gy) || self.is_cliff_cell(gx, gy)
    }

    /// True if world position `pos` lies inside impassable terrain (deep water OR cliff face).
    #[inline]
    pub fn is_impassable_terrain_at(&self, pos: Vec2) -> bool {
        if self.water_tile_count == 0 && self.cliff_tile_count == 0 {
            return false;
        }
        let gx = (pos.x / self.build_grid_size).floor() as i32;
        let gy = (pos.y / self.build_grid_size).floor() as i32;
        self.is_impassable_terrain_cell(gx, gy)
    }

    /// Total count of active impassable terrain tiles (deep water + cliff faces).
    #[inline]
    pub fn impassable_terrain_tile_count(&self) -> usize {
        self.water_tile_count + self.cliff_tile_count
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

    /// Exact signed distance from `pos` to the nearest impassable terrain tile (deep water OR
    /// cliff face) within `search_cells` build-grid cells (negative inside impassable terrain).
    #[inline]
    pub fn terrain_clearance(&self, pos: Vec2, search_cells: i32) -> f32 {
        if self.water_tile_count == 0 && self.cliff_tile_count == 0 {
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
                if self.is_impassable_terrain_cell(cx, cy) {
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

    #[inline]
    pub fn world_to_cell(&self, pos: Vec2) -> (usize, usize) {
        let fx = ((pos.x + self.map_width * 0.5) / self.cell_size).round() as isize;
        let fy = ((pos.y + self.map_height * 0.5) / self.cell_size).round() as isize;
        let cx = fx.clamp(0, self.cols as isize - 1) as usize;
        let cy = fy.clamp(0, self.rows as isize - 1) as usize;
        (cx, cy)
    }

    #[inline]
    pub fn cell_to_world(&self, cx: usize, cy: usize) -> Vec2 {
        Vec2::new(
            cx as f32 * self.cell_size - self.map_width * 0.5,
            cy as f32 * self.cell_size - self.map_height * 0.5,
        )
    }

    /// True if a drone with `body_radius` fits cleanly in cell `(cx, cy)`.
    #[inline]
    pub fn is_passable(&self, cx: usize, cy: usize, body_radius: f32) -> bool {
        self.clearance[cy * self.cols + cx] >= body_radius + 1.5
    }

    #[allow(dead_code)]
    pub fn is_blocked(&self, cx: usize, cy: usize) -> bool {
        !self.is_passable(cx, cy, 10.0)
    }

    /// Exact signed distance from `pos` to the nearest solid obstacle, water surface, or map border
    /// (negative inside). Uses per-chunk spatial obstacle buckets so lookup cost is O(1) even on large maps.
    pub fn exact_clearance(&self, pos: Vec2) -> f32 {
        let mut min_c = (self.map_width * 0.5 - pos.x.abs())
            .min(self.map_height * 0.5 - pos.y.abs())
            .min(999.0);
        let (cx, cy) = self.world_to_cell(pos);
        let (qx, qy) = self.hpa.cell_to_chunk(cx, cy);
        let cidx = self.hpa.chunk_index(qx, qy);

        for &oi in &self.chunk_circles[cidx] {
            let (center, radius) = self.obstacles[oi as usize];
            let c = pos.distance(center) - radius;
            if c < min_c {
                min_c = c;
            }
        }
        for &bi in &self.chunk_boxes[cidx] {
            let (center, half) = self.box_obstacles[bi as usize];
            let c = box_signed_distance(pos, center, half);
            if c < min_c {
                min_c = c;
            }
        }
        if self.water_tile_count > 0 || self.cliff_tile_count > 0 {
            let tc = self.terrain_clearance(pos, 2);
            if tc < min_c {
                min_c = tc;
            }
        }
        min_c
    }

    /// Exact continuous segment-vs-circle / segment-vs-box / segment-vs-water line-of-sight check.
    pub fn line_of_sight_clear(&self, from: Vec2, to: Vec2, body_radius: f32) -> bool {
        self.line_of_sight_clear_filtered(from, to, body_radius, &|_| false)
    }

    /// Like `line_of_sight_clear`, additionally forbidding any intermediate/end sample where
    /// `is_forbidden(pos)` returns `true`.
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
        if is_forbidden(from) {
            return false;
        }
        let ab_len = ab_len_sq.sqrt();
        {
            let steps = (ab_len / 16.0).ceil().clamp(2.0, 256.0) as usize;
            for i in 1..=steps {
                let t = i as f32 / steps as f32;
                if is_forbidden(from + ab * t) {
                    return false;
                }
            }
        }
        let pad = body_radius + 1.5;
        let seg_min = from.min(to);
        let seg_max = from.max(to);

        for &(center, radius) in &self.obstacles {
            let req = radius + pad;
            if seg_max.x < center.x - req
                || seg_min.x > center.x + req
                || seg_max.y < center.y - req
                || seg_min.y > center.y + req
            {
                continue;
            }
            let t = ((center - from).dot(ab) / ab_len_sq).clamp(0.0, 1.0);
            let closest = from + ab * t;
            if closest.distance_squared(center) < req * req {
                if t <= 0.0001 && (from - center).dot(ab) > 0.0 {
                    continue;
                }
                return false;
            }
        }
        if !self.box_obstacles.is_empty() {
            let steps = (ab_len / 12.0).ceil().clamp(2.0, 48.0) as usize;
            for &(center, half) in &self.box_obstacles {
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
                        if i == 1 && d > start_d + 0.25 {
                            continue;
                        }
                        return false;
                    }
                }
            }
        }
        if self.water_tile_count > 0 || self.cliff_tile_count > 0 {
            let steps = (ab_len / 14.0).ceil().clamp(2.0, 256.0) as usize;
            let r_cells = ((pad / self.build_grid_size).ceil() as i32).clamp(1, 2);
            let start_d = self.terrain_clearance(from, r_cells);
            for i in 1..=steps {
                let t = i as f32 / steps as f32;
                let p = from + ab * t;
                let d = self.terrain_clearance(p, r_cells);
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

    pub(crate) fn nearest_reachable_start_cell(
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

    pub fn nearest_clear_point(
        &self,
        target: Vec2,
        body_radius: f32,
        prefer_toward: Option<Vec2>,
    ) -> Vec2 {
        self.nearest_clear_point_filtered(target, body_radius, prefer_toward, &|_| false)
    }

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
        for ring in 0..=56isize {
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

    pub(crate) fn nearest_free_cell_filtered(
        &self,
        cx: usize,
        cy: usize,
        body_radius: f32,
        prefer_toward: Option<Vec2>,
        is_forbidden: &impl Fn(Vec2) -> bool,
    ) -> Option<(usize, usize)> {
        let center_forb = is_forbidden(self.cell_to_world(cx, cy));
        if self.is_passable(cx, cy, body_radius) && !center_forb {
            return Some((cx, cy));
        }
        // For terrain/lake obstructions, spiral up to 56 cells (1120u) to find the shoreline;
        // for goals inside forbidden hostile territory, only snap within 8 cells (160u) so
        // deep-enemy unreachable queries reject in microseconds instead of scanning 12k cells.
        let max_ring = if center_forb { 8isize } else { 56isize };
        for ring in 1..=max_ring {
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
                        let mut score = (dx * dx + dy * dy) as f32;
                        if let Some(bias) = prefer_toward {
                            score += wp.distance(bias) * 0.02;
                        }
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

    /// O(1) dynamic reachability check between `start_world` and `goal_world` across the
    /// HPA* global connected components. Automatically reflects terrain transitions between
    /// passable and impassable (rivers, crossings, water receding, buildable/destroyable bridges).
    ///
    /// Returns `false` if `goal_world` has no passable cell within 2 nav cells (`40px`, avoiding
    /// snapping across a river onto the wrong bank) or lies in a disconnected component.
    pub fn is_ground_reachable(
        &self,
        start_world: Vec2,
        goal_world: Vec2,
        body_radius: f32,
    ) -> bool {
        if !self.has_built {
            return true;
        }
        let Some(start_cell) = self.nearest_reachable_start_cell(start_world, body_radius) else {
            return false;
        };
        let (gcx, gcy) = self.world_to_cell(goal_world);
        let goal_cell = if self.is_passable(gcx, gcy, body_radius) {
            (gcx, gcy)
        } else {
            let mut found: Option<((usize, usize), isize)> = None;
            for ring in 1..=2isize {
                for dy in -ring..=ring {
                    for dx in -ring..=ring {
                        if dx.abs() != ring && dy.abs() != ring {
                            continue;
                        }
                        let nx = gcx as isize + dx;
                        let ny = gcy as isize + dy;
                        if nx < 0 || ny < 0 || nx >= self.cols as isize || ny >= self.rows as isize
                        {
                            continue;
                        }
                        let (ux, uy) = (nx as usize, ny as usize);
                        if self.is_passable(ux, uy, body_radius) {
                            let d2 = dx * dx + dy * dy;
                            if found.is_none_or(|(_, bd)| d2 < bd) {
                                found = Some(((ux, uy), d2));
                            }
                        }
                    }
                }
                if found.is_some() {
                    break;
                }
            }
            let Some((cell, _)) = found else {
                return false;
            };
            cell
        };
        self.hpa
            .same_global_component(start_cell, goal_cell, body_radius)
    }
}
