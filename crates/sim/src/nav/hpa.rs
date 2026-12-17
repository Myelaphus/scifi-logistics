use bevy::prelude::*;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, VecDeque};
use std::sync::Mutex;

use crate::nav::hpa_search::PortalSearchScratch;

/// Side length of each HPA* chunk in `NavGrid` cells (`32 * 20px = 640px`, matching Sector scale).
pub const CHUNK_CELLS: usize = 32;
/// Maximum contiguous passable border cells per single portal before splitting so open borders
/// have ~2 portals per 32-cell edge (~320px spacing), minimizing portal fan-out and rebuild cost.
const MAX_PORTAL_SPAN: usize = 16;
/// Base clearance tier for Worker / Light Combat / Harvester / Miner (`body_radius <= 12`).
pub const CLEAR_TIER_SMALL: f32 = 11.5;
/// Wide clearance tier for Heavy Combat / Artillery / Transport / Tanker (`body_radius <= 18`).
pub const CLEAR_TIER_HEAVY: f32 = 19.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClearanceTier {
    Small = 0,
    Heavy = 1,
}

impl ClearanceTier {
    #[inline]
    pub fn for_radius(body_radius: f32) -> Self {
        if body_radius + 1.5 <= CLEAR_TIER_SMALL + 2.0 {
            Self::Small
        } else {
            Self::Heavy
        }
    }

    #[inline]
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Outcome of an abstract HPA* macro corridor query across the chunk portal graph.
#[derive(Clone, Debug)]
pub enum MacroCorridorResult {
    /// Start and goal are within 1 chunk (or trivial) — use windowed fine-grid A* directly.
    UseLocal,
    /// Abstract portal graph proved start and goal are disconnected (or sealed behind Hold line).
    Unreachable,
    /// Ordered sequence of intermediate border portal world coordinates leading toward `goal`.
    Portals(Vec<Vec2>),
}

/// A traversable border portal connecting cell `cell_a` in `chunk_a` to adjacent `cell_b` in `chunk_b`.
#[derive(Clone, Debug)]
pub(crate) struct PortalNode {
    pub cell_a: (usize, usize),
    pub chunk_a: u32,
    pub cell_b: (usize, usize),
    pub chunk_b: u32,
    pub world_pos: Vec2,
    pub clearance: f32,
    pub reg_small_a: u8,
    pub reg_small_b: u8,
    pub reg_heavy_a: u8,
    pub reg_heavy_b: u8,
    pub alive: bool,
}

/// Intra-chunk edge between two portals belonging to the same chunk `chunk_idx`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct IntraEdge {
    pub target: u32,
    pub cost_small: u32,
    pub cost_heavy: u32,
    pub chunk_idx: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct ChunkData {
    pub cx0: usize,
    pub cy0: usize,
    pub w: usize,
    pub h: usize,
    /// True when every single cell in this chunk has `clearance >= CLEAR_TIER_HEAVY`, allowing
    /// O(1) analytic octile intra-chunk distances with zero BFS work!
    pub uniformly_clear: bool,
    /// Per-cell connected-component ID (`0` = blocked, `1..=255` = component) at `CLEAR_TIER_SMALL`.
    pub regions_small: Vec<u8>,
    /// Per-cell connected-component ID at `CLEAR_TIER_HEAVY`.
    pub regions_heavy: Vec<u8>,
    /// Highest local region ID assigned in `regions_small` (`0` if fully blocked, `1` if uniformly clear).
    pub max_reg_small: u8,
    /// Highest local region ID assigned in `regions_heavy`.
    pub max_reg_heavy: u8,
    /// Maps local `Small` region ID (`1..=max_reg_small`) to its map-wide connected component ID (`0` = blocked).
    pub comp_small: Vec<u32>,
    /// Maps local `Heavy` region ID (`1..=max_reg_heavy`) to its map-wide connected component ID (`0` = blocked).
    pub comp_heavy: Vec<u32>,
    /// Portal IDs on this chunk's 4 borders.
    pub portals: Vec<u32>,
}

impl ChunkData {
    fn new(cx0: usize, cy0: usize, w: usize, h: usize) -> Self {
        let len = w * h;
        Self {
            cx0,
            cy0,
            w,
            h,
            uniformly_clear: false,
            regions_small: vec![0; len],
            regions_heavy: vec![0; len],
            max_reg_small: 0,
            max_reg_heavy: 0,
            comp_small: vec![0],
            comp_heavy: vec![0],
            portals: Vec::new(),
        }
    }

    #[inline]
    pub(crate) fn global_comp_for_region(&self, reg: u8, tier: ClearanceTier) -> u32 {
        let table = match tier {
            ClearanceTier::Small => &self.comp_small,
            ClearanceTier::Heavy => &self.comp_heavy,
        };
        table.get(reg as usize).copied().unwrap_or(0)
    }

    #[inline]
    pub(crate) fn region_at(&self, cx: usize, cy: usize, tier: ClearanceTier) -> u8 {
        if cx < self.cx0 || cy < self.cy0 {
            return 0;
        }
        let lx = cx - self.cx0;
        let ly = cy - self.cy0;
        if lx >= self.w || ly >= self.h {
            return 0;
        }
        if self.uniformly_clear {
            return 1;
        }
        match tier {
            ClearanceTier::Small => self.regions_small[ly * self.w + lx],
            ClearanceTier::Heavy => self.regions_heavy[ly * self.w + lx],
        }
    }
}

#[derive(Copy, Clone, Eq, PartialEq)]
struct LocalBfsNode {
    dist: u32,
    idx: u16,
}

impl Ord for LocalBfsNode {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .dist
            .cmp(&self.dist)
            .then_with(|| other.idx.cmp(&self.idx))
    }
}

impl PartialOrd for LocalBfsNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Incremental chunk-based HPA* abstract portal graph embedded inside `NavGrid`.
pub struct HpaGraph {
    pub chunk_cols: usize,
    pub chunk_rows: usize,
    pub(crate) chunks: Vec<ChunkData>,
    /// Portal IDs along the vertical border between `(qx, qy)` and `(qx + 1, qy)`.
    vert_edge_portals: Vec<Vec<u32>>,
    /// Portal IDs along the horizontal border between `(qx, qy)` and `(qx, qy + 1)`.
    horiz_edge_portals: Vec<Vec<u32>>,
    pub(crate) portals: Vec<PortalNode>,
    free_portal_ids: Vec<u32>,
    /// Adjacency list indexed by `portal_id`: intra-chunk edges to sibling portals.
    pub(crate) adj: Vec<Vec<IntraEdge>>,
    pub(crate) search_scratch: Mutex<PortalSearchScratch>,
    /// True after at least one `rebuild_dirty_chunks` pass has populated regions, portals, and components.
    pub(crate) has_built: bool,
}

impl HpaGraph {
    pub fn new(cols: usize, rows: usize) -> Self {
        let chunk_cols = cols.div_ceil(CHUNK_CELLS).max(1);
        let chunk_rows = rows.div_ceil(CHUNK_CELLS).max(1);
        let mut chunks = Vec::with_capacity(chunk_cols * chunk_rows);
        for qy in 0..chunk_rows {
            let cy0 = qy * CHUNK_CELLS;
            let h = (rows - cy0).min(CHUNK_CELLS);
            for qx in 0..chunk_cols {
                let cx0 = qx * CHUNK_CELLS;
                let w = (cols - cx0).min(CHUNK_CELLS);
                chunks.push(ChunkData::new(cx0, cy0, w, h));
            }
        }
        let total = chunk_cols * chunk_rows;
        Self {
            chunk_cols,
            chunk_rows,
            chunks,
            vert_edge_portals: vec![Vec::new(); total],
            horiz_edge_portals: vec![Vec::new(); total],
            portals: Vec::new(),
            free_portal_ids: Vec::new(),
            adj: Vec::new(),
            search_scratch: Mutex::new(PortalSearchScratch::new()),
            has_built: false,
        }
    }

    #[inline]
    pub fn cell_to_chunk(&self, cx: usize, cy: usize) -> (usize, usize) {
        (
            (cx / CHUNK_CELLS).min(self.chunk_cols - 1),
            (cy / CHUNK_CELLS).min(self.chunk_rows - 1),
        )
    }

    #[inline]
    pub fn chunk_index(&self, qx: usize, qy: usize) -> usize {
        qy * self.chunk_cols + qx
    }

    #[inline]
    pub fn region_at(&self, cx: usize, cy: usize, tier: ClearanceTier) -> (u32, u8) {
        let (qx, qy) = self.cell_to_chunk(cx, cy);
        let cidx = self.chunk_index(qx, qy);
        (cidx as u32, self.chunks[cidx].region_at(cx, cy, tier))
    }

    /// O(1) map-wide connected component ID at cell `(cx, cy)` for `tier` (`0` = blocked).
    #[inline]
    pub fn global_component_at(&self, cx: usize, cy: usize, tier: ClearanceTier) -> u32 {
        let (qx, qy) = self.cell_to_chunk(cx, cy);
        let cidx = self.chunk_index(qx, qy);
        let chunk = &self.chunks[cidx];
        let reg = chunk.region_at(cx, cy, tier);
        if reg == 0 {
            return 0;
        }
        chunk.global_comp_for_region(reg, tier)
    }

    /// O(1) dynamic reachability check across the map-wide HPA* portal graph.
    /// Automatically reflects terrain passability changes (rivers, crossings, bridges, buildings).
    pub fn same_global_component(
        &self,
        start_cell: (usize, usize),
        goal_cell: (usize, usize),
        body_radius: f32,
    ) -> bool {
        if !self.has_built {
            return true;
        }
        let tier = ClearanceTier::for_radius(body_radius);
        let cs = self.global_component_at(start_cell.0, start_cell.1, tier);
        let cg = self.global_component_at(goal_cell.0, goal_cell.1, tier);
        if cs != 0 && cg != 0 {
            if cs == cg {
                return true;
            }
            // Mid-size units (e.g. Heavy radius 16.0 -> req 17.5 < CLEAR_TIER_HEAVY 19.5) may fit
            // through a narrow 17.5..19.5 crossing that only links Small-tier portals.
            if tier == ClearanceTier::Heavy && body_radius + 1.5 < CLEAR_TIER_HEAVY {
                let ss = self.global_component_at(start_cell.0, start_cell.1, ClearanceTier::Small);
                let sg = self.global_component_at(goal_cell.0, goal_cell.1, ClearanceTier::Small);
                return ss != 0 && ss == sg;
            }
            return false;
        }
        if tier == ClearanceTier::Heavy && body_radius + 1.5 < CLEAR_TIER_HEAVY {
            let ss = self.global_component_at(start_cell.0, start_cell.1, ClearanceTier::Small);
            let sg = self.global_component_at(goal_cell.0, goal_cell.1, ClearanceTier::Small);
            if ss != 0 && sg != 0 {
                return ss == sg;
            }
        }
        // Sub-Small radii (< 10.0) might pass through cells below CLEAR_TIER_SMALL; stay conservative.
        body_radius + 1.5 < CLEAR_TIER_SMALL
    }

    /// Recomputes map-wide connected component IDs for all chunk regions via union-find over live
    /// border portals. Runs in < 0.01ms on typical maps and updates automatically whenever terrain
    /// transitions between passable and impassable (e.g. water receding or bridges built/destroyed).
    fn recompute_global_components(&mut self) {
        let n_chunks = self.chunks.len();
        let mut small_off = Vec::with_capacity(n_chunks);
        let mut heavy_off = Vec::with_capacity(n_chunks);
        let mut total_small = 0usize;
        let mut total_heavy = 0usize;
        for chunk in &self.chunks {
            small_off.push(total_small);
            heavy_off.push(total_heavy);
            total_small += chunk.max_reg_small as usize;
            total_heavy += chunk.max_reg_heavy as usize;
        }

        let mut uf_small: Vec<u32> = (0..total_small as u32).collect();
        let mut uf_heavy: Vec<u32> = (0..total_heavy as u32).collect();

        for p in &self.portals {
            if !p.alive {
                continue;
            }
            let ca = p.chunk_a as usize;
            let cb = p.chunk_b as usize;
            if p.clearance >= CLEAR_TIER_SMALL
                && p.reg_small_a != 0
                && p.reg_small_b != 0
                && p.reg_small_a <= self.chunks[ca].max_reg_small
                && p.reg_small_b <= self.chunks[cb].max_reg_small
            {
                let a = (small_off[ca] + p.reg_small_a as usize - 1) as u32;
                let b = (small_off[cb] + p.reg_small_b as usize - 1) as u32;
                uf_union(&mut uf_small, a, b);
            }
            if p.clearance >= CLEAR_TIER_HEAVY
                && p.reg_heavy_a != 0
                && p.reg_heavy_b != 0
                && p.reg_heavy_a <= self.chunks[ca].max_reg_heavy
                && p.reg_heavy_b <= self.chunks[cb].max_reg_heavy
            {
                let a = (heavy_off[ca] + p.reg_heavy_a as usize - 1) as u32;
                let b = (heavy_off[cb] + p.reg_heavy_b as usize - 1) as u32;
                uf_union(&mut uf_heavy, a, b);
            }
        }

        for (cidx, chunk) in self.chunks.iter_mut().enumerate() {
            let ms = chunk.max_reg_small as usize;
            chunk.comp_small.clear();
            chunk.comp_small.resize(ms + 1, 0);
            for (reg, slot) in chunk.comp_small.iter_mut().enumerate().skip(1) {
                let id = (small_off[cidx] + reg - 1) as u32;
                *slot = uf_find(&mut uf_small, id) + 1;
            }
            let mh = chunk.max_reg_heavy as usize;
            chunk.comp_heavy.clear();
            chunk.comp_heavy.resize(mh + 1, 0);
            for (reg, slot) in chunk.comp_heavy.iter_mut().enumerate().skip(1) {
                let id = (heavy_off[cidx] + reg - 1) as u32;
                *slot = uf_find(&mut uf_heavy, id) + 1;
            }
        }
    }

    #[inline]
    pub fn live_portal_count(&self) -> usize {
        self.portals.iter().filter(|p| p.alive).count()
    }

    fn alloc_portal(&mut self, node: PortalNode) -> u32 {
        if let Some(id) = self.free_portal_ids.pop() {
            let idx = id as usize;
            self.portals[idx] = node;
            self.adj[idx].clear();
            id
        } else {
            let id = self.portals.len() as u32;
            self.portals.push(node);
            self.adj.push(Vec::new());
            id
        }
    }

    fn free_portal(&mut self, id: u32) {
        let idx = id as usize;
        if idx < self.portals.len() && self.portals[idx].alive {
            let ca = self.portals[idx].chunk_a as usize;
            let cb = self.portals[idx].chunk_b as usize;
            self.chunks[ca].portals.retain(|&p| p != id);
            self.chunks[cb].portals.retain(|&p| p != id);
            self.portals[idx].alive = false;
            self.adj[idx].clear();
            self.free_portal_ids.push(id);
        }
    }

    /// Incrementally updates connected components, border portals, and intra-chunk edges ONLY
    /// for `dirty_chunks` (and the shared edges touching them).
    #[allow(clippy::too_many_arguments)]
    pub fn rebuild_dirty_chunks(
        &mut self,
        clearance: &[f32],
        cell_cost_mul: &[u8],
        default_cost_mul: u8,
        cols: usize,
        cell_size: f32,
        map_width: f32,
        map_height: f32,
        dirty_chunks: &[(usize, usize)],
    ) {
        if dirty_chunks.is_empty() {
            return;
        }
        let hw = map_width * 0.5;
        let hh = map_height * 0.5;
        let cell_world = |cx: usize, cy: usize| -> Vec2 {
            Vec2::new(cx as f32 * cell_size - hw, cy as f32 * cell_size - hh)
        };

        let mut need_edges = vec![false; self.chunks.len()];
        let mut vert_edges_dirty: Vec<(usize, usize)> = Vec::new();
        let mut horiz_edges_dirty: Vec<(usize, usize)> = Vec::new();

        // 1. Recompute intra-chunk connected-component maps ONLY for dirty chunks.
        // Do NOT pre-mark neighbor chunks `need_edges`; only borders whose portals actually
        // changed will trigger intra-chunk edge recomputation on the neighbor!
        for &(qx, qy) in dirty_chunks {
            let cidx = self.chunk_index(qx, qy);
            need_edges[cidx] = true;
            compute_chunk_regions(
                &mut self.chunks[cidx],
                clearance,
                cell_cost_mul,
                default_cost_mul,
                cols,
            );

            if qx + 1 < self.chunk_cols {
                vert_edges_dirty.push((qx, qy));
            }
            if qx > 0 {
                vert_edges_dirty.push((qx - 1, qy));
            }
            if qy + 1 < self.chunk_rows {
                horiz_edges_dirty.push((qx, qy));
            }
            if qy > 0 {
                horiz_edges_dirty.push((qx, qy - 1));
            }
        }

        vert_edges_dirty.sort_unstable();
        vert_edges_dirty.dedup();
        horiz_edges_dirty.sort_unstable();
        horiz_edges_dirty.dedup();

        let portals_unchanged = |old_ids: &[u32], cands: &[PortalNode], portals: &[PortalNode]| {
            if old_ids.len() != cands.len() {
                return false;
            }
            old_ids.iter().zip(cands.iter()).all(|(&pid, c)| {
                let p = &portals[pid as usize];
                p.alive
                    && p.cell_a == c.cell_a
                    && p.cell_b == c.cell_b
                    && (p.clearance - c.clearance).abs() < 0.25
                    && p.reg_small_a == c.reg_small_a
                    && p.reg_small_b == c.reg_small_b
                    && p.reg_heavy_a == c.reg_heavy_a
                    && p.reg_heavy_b == c.reg_heavy_b
            })
        };

        // 2. Rebuild vertical shared borders `(qx, qy) <-> (qx + 1, qy)` ONLY if portals changed
        for (qx, qy) in vert_edges_dirty {
            let edge_idx = self.chunk_index(qx, qy);
            let ca_idx = self.chunk_index(qx, qy);
            let cb_idx = self.chunk_index(qx + 1, qy);
            let x_a = self.chunks[ca_idx].cx0 + self.chunks[ca_idx].w - 1;
            let x_b = self.chunks[cb_idx].cx0;
            let y0 = self.chunks[ca_idx].cy0;
            let h = self.chunks[ca_idx].h;

            let spans = extract_border_spans(h, |off| {
                let cy = y0 + off;
                clearance[cy * cols + x_a].min(clearance[cy * cols + x_b])
            });
            let mut candidates: Vec<PortalNode> = Vec::with_capacity(spans.len());
            for (s0, s1) in spans {
                let best_off = pick_best_anchor(
                    s0,
                    s1,
                    |off| {
                        let cy = y0 + off;
                        clearance[cy * cols + x_a].min(clearance[cy * cols + x_b])
                    },
                    |off| {
                        let cy = y0 + off;
                        cell_cost_mul[cy * cols + x_a] < default_cost_mul
                            && cell_cost_mul[cy * cols + x_b] < default_cost_mul
                    },
                );
                let cy = y0 + best_off;
                let clear = clearance[cy * cols + x_a].min(clearance[cy * cols + x_b]);
                let wp = (cell_world(x_a, cy) + cell_world(x_b, cy)) * 0.5;
                candidates.push(PortalNode {
                    cell_a: (x_a, cy),
                    chunk_a: ca_idx as u32,
                    cell_b: (x_b, cy),
                    chunk_b: cb_idx as u32,
                    world_pos: wp,
                    clearance: clear,
                    reg_small_a: self.chunks[ca_idx].region_at(x_a, cy, ClearanceTier::Small),
                    reg_small_b: self.chunks[cb_idx].region_at(x_b, cy, ClearanceTier::Small),
                    reg_heavy_a: self.chunks[ca_idx].region_at(x_a, cy, ClearanceTier::Heavy),
                    reg_heavy_b: self.chunks[cb_idx].region_at(x_b, cy, ClearanceTier::Heavy),
                    alive: true,
                });
            }
            if portals_unchanged(
                &self.vert_edge_portals[edge_idx],
                &candidates,
                &self.portals,
            ) {
                continue;
            }
            need_edges[ca_idx] = true;
            need_edges[cb_idx] = true;
            let old_ids = std::mem::take(&mut self.vert_edge_portals[edge_idx]);
            for pid in old_ids {
                self.free_portal(pid);
            }
            for node in candidates {
                let pid = self.alloc_portal(node);
                self.chunks[ca_idx].portals.push(pid);
                self.chunks[cb_idx].portals.push(pid);
                self.vert_edge_portals[edge_idx].push(pid);
            }
        }

        // 3. Rebuild horizontal shared borders `(qx, qy) <-> (qx, qy + 1)` ONLY if portals changed
        for (qx, qy) in horiz_edges_dirty {
            let edge_idx = self.chunk_index(qx, qy);
            let ca_idx = self.chunk_index(qx, qy);
            let cb_idx = self.chunk_index(qx, qy + 1);
            let y_a = self.chunks[ca_idx].cy0 + self.chunks[ca_idx].h - 1;
            let y_b = self.chunks[cb_idx].cy0;
            let x0 = self.chunks[ca_idx].cx0;
            let w = self.chunks[ca_idx].w;

            let spans = extract_border_spans(w, |off| {
                let cx = x0 + off;
                clearance[y_a * cols + cx].min(clearance[y_b * cols + cx])
            });
            let mut candidates: Vec<PortalNode> = Vec::with_capacity(spans.len());
            for (s0, s1) in spans {
                let best_off = pick_best_anchor(
                    s0,
                    s1,
                    |off| {
                        let cx = x0 + off;
                        clearance[y_a * cols + cx].min(clearance[y_b * cols + cx])
                    },
                    |off| {
                        let cx = x0 + off;
                        cell_cost_mul[y_a * cols + cx] < default_cost_mul
                            && cell_cost_mul[y_b * cols + cx] < default_cost_mul
                    },
                );
                let cx = x0 + best_off;
                let clear = clearance[y_a * cols + cx].min(clearance[y_b * cols + cx]);
                let wp = (cell_world(cx, y_a) + cell_world(cx, y_b)) * 0.5;
                candidates.push(PortalNode {
                    cell_a: (cx, y_a),
                    chunk_a: ca_idx as u32,
                    cell_b: (cx, y_b),
                    chunk_b: cb_idx as u32,
                    world_pos: wp,
                    clearance: clear,
                    reg_small_a: self.chunks[ca_idx].region_at(cx, y_a, ClearanceTier::Small),
                    reg_small_b: self.chunks[cb_idx].region_at(cx, y_b, ClearanceTier::Small),
                    reg_heavy_a: self.chunks[ca_idx].region_at(cx, y_a, ClearanceTier::Heavy),
                    reg_heavy_b: self.chunks[cb_idx].region_at(cx, y_b, ClearanceTier::Heavy),
                    alive: true,
                });
            }
            if portals_unchanged(
                &self.horiz_edge_portals[edge_idx],
                &candidates,
                &self.portals,
            ) {
                continue;
            }
            need_edges[ca_idx] = true;
            need_edges[cb_idx] = true;
            let old_ids = std::mem::take(&mut self.horiz_edge_portals[edge_idx]);
            for pid in old_ids {
                self.free_portal(pid);
            }
            for node in candidates {
                let pid = self.alloc_portal(node);
                self.chunks[ca_idx].portals.push(pid);
                self.chunks[cb_idx].portals.push(pid);
                self.horiz_edge_portals[edge_idx].push(pid);
            }
        }

        // 4. Recompute intra-chunk portal-to-portal distances ONLY for chunks marked `need_edges`.
        // Uniformly-clear chunks (95%+ of open chunks) compute exact octile distances in O(1) with
        // zero Dijkstra work; obstacle chunks run compact early-exiting Dijkstra on <= 1,024 cells!
        let mut small_dist = vec![u32::MAX; CHUNK_CELLS * CHUNK_CELLS];
        let mut heavy_dist = vec![u32::MAX; CHUNK_CELLS * CHUNK_CELLS];
        let mut target_stamp = vec![0u32; CHUNK_CELLS * CHUNK_CELLS];
        let mut cur_stamp = 0u32;
        let mut heap: BinaryHeap<LocalBfsNode> = BinaryHeap::with_capacity(256);

        for cidx in 0..self.chunks.len() {
            if !need_edges[cidx] {
                continue;
            }
            let cidx_u32 = cidx as u32;
            let p_list = self.chunks[cidx].portals.clone();
            for &pid in &p_list {
                self.adj[pid as usize].retain(|e| e.chunk_idx != cidx_u32);
            }
            if p_list.len() < 2 {
                continue;
            }
            let chunk = &self.chunks[cidx];
            let mut local_coords: Vec<(u32, usize, usize, u8, u8)> =
                Vec::with_capacity(p_list.len());
            for &pid in &p_list {
                let p = &self.portals[pid as usize];
                let (cell, rs, rh) = if p.chunk_a == cidx_u32 {
                    (p.cell_a, p.reg_small_a, p.reg_heavy_a)
                } else {
                    (p.cell_b, p.reg_small_b, p.reg_heavy_b)
                };
                local_coords.push((pid, cell.0 - chunk.cx0, cell.1 - chunk.cy0, rs, rh));
            }

            // O(1) analytic fast path for obstacle-free, uniform-cost chunks!
            if chunk.uniformly_clear {
                let dmul = default_cost_mul as u32;
                for i in 0..local_coords.len() {
                    let (pid_i, sx, sy, _, _) = local_coords[i];
                    for &(pid_j, tx, ty, _, _) in &local_coords[(i + 1)..] {
                        let dx = sx.abs_diff(tx) as u32;
                        let dy = sy.abs_diff(ty) as u32;
                        let diag = dx.min(dy);
                        let straight = dx.max(dy) - diag;
                        let d = ((diag * 14 + straight * 10 + 10) * dmul) / 10;
                        self.adj[pid_i as usize].push(IntraEdge {
                            target: pid_j,
                            cost_small: d,
                            cost_heavy: d,
                            chunk_idx: cidx_u32,
                        });
                        self.adj[pid_j as usize].push(IntraEdge {
                            target: pid_i,
                            cost_small: d,
                            cost_heavy: d,
                            chunk_idx: cidx_u32,
                        });
                    }
                }
                continue;
            }

            let w = chunk.w;
            let h = chunk.h;
            let cx0 = chunk.cx0;
            let cy0 = chunk.cy0;

            for i in 0..local_coords.len() {
                let (pid_i, sx, sy, rs_i, rh_i) = local_coords[i];
                if rs_i == 0 {
                    continue;
                }
                cur_stamp = cur_stamp.wrapping_add(1);
                if cur_stamp == 0 {
                    target_stamp.fill(0);
                    cur_stamp = 1;
                }
                let mut small_targets = 0usize;
                for &(_, tx, ty, rs_j, _) in &local_coords[(i + 1)..] {
                    if rs_j == rs_i {
                        let t_idx = ty * w + tx;
                        if target_stamp[t_idx] != cur_stamp {
                            target_stamp[t_idx] = cur_stamp;
                            small_targets += 1;
                        }
                    }
                }
                if small_targets == 0 {
                    continue;
                }
                intra_chunk_dijkstra(
                    sx,
                    sy,
                    cx0,
                    cy0,
                    w,
                    h,
                    clearance,
                    cell_cost_mul,
                    cols,
                    CLEAR_TIER_SMALL,
                    &target_stamp,
                    cur_stamp,
                    small_targets,
                    &mut small_dist,
                    &mut heap,
                );
                let mut heavy_targets = 0usize;
                if rh_i != 0 {
                    cur_stamp = cur_stamp.wrapping_add(1);
                    if cur_stamp == 0 {
                        target_stamp.fill(0);
                        cur_stamp = 1;
                    }
                    for &(_, tx, ty, _, rh_j) in &local_coords[(i + 1)..] {
                        if rh_j == rh_i {
                            let t_idx = ty * w + tx;
                            if target_stamp[t_idx] != cur_stamp {
                                target_stamp[t_idx] = cur_stamp;
                                heavy_targets += 1;
                            }
                        }
                    }
                }
                if heavy_targets > 0 {
                    intra_chunk_dijkstra(
                        sx,
                        sy,
                        cx0,
                        cy0,
                        w,
                        h,
                        clearance,
                        cell_cost_mul,
                        cols,
                        CLEAR_TIER_HEAVY,
                        &target_stamp,
                        cur_stamp,
                        heavy_targets,
                        &mut heavy_dist,
                        &mut heap,
                    );
                }

                for &(pid_j, tx, ty, rs_j, rh_j) in &local_coords[(i + 1)..] {
                    if rs_j != rs_i {
                        continue;
                    }
                    let d_small = small_dist[ty * w + tx];
                    if d_small == u32::MAX {
                        continue;
                    }
                    let d_heavy = if heavy_targets > 0 && rh_j == rh_i {
                        heavy_dist[ty * w + tx]
                    } else {
                        u32::MAX
                    };
                    self.adj[pid_i as usize].push(IntraEdge {
                        target: pid_j,
                        cost_small: d_small.saturating_add(10),
                        cost_heavy: if d_heavy == u32::MAX {
                            u32::MAX
                        } else {
                            d_heavy.saturating_add(10)
                        },
                        chunk_idx: cidx_u32,
                    });
                    self.adj[pid_j as usize].push(IntraEdge {
                        target: pid_i,
                        cost_small: d_small.saturating_add(10),
                        cost_heavy: if d_heavy == u32::MAX {
                            u32::MAX
                        } else {
                            d_heavy.saturating_add(10)
                        },
                        chunk_idx: cidx_u32,
                    });
                }
            }
        }

        // 5. Recompute map-wide connected components across live portals for O(1) reachability.
        self.recompute_global_components();
        self.has_built = true;
    }
}

#[inline]
fn uf_find(parent: &mut [u32], mut x: u32) -> u32 {
    while parent[x as usize] != x {
        let p = parent[x as usize];
        parent[x as usize] = parent[p as usize];
        x = p;
    }
    x
}

#[inline]
fn uf_union(parent: &mut [u32], a: u32, b: u32) {
    let ra = uf_find(parent, a);
    let rb = uf_find(parent, b);
    if ra != rb {
        if ra < rb {
            parent[rb as usize] = ra;
        } else {
            parent[ra as usize] = rb;
        }
    }
}

fn extract_border_spans(len: usize, clearance_at: impl Fn(usize) -> f32) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < len {
        if clearance_at(i) < CLEAR_TIER_SMALL {
            i += 1;
            continue;
        }
        let start = i;
        while i < len && clearance_at(i) >= CLEAR_TIER_SMALL {
            i += 1;
        }
        let end = i;
        let mut s = start;
        while s < end {
            let chunk_end = (s + MAX_PORTAL_SPAN).min(end);
            out.push((s, chunk_end - 1));
            s = chunk_end;
        }
    }
    out
}

fn pick_best_anchor(
    s0: usize,
    s1: usize,
    clearance_at: impl Fn(usize) -> f32,
    is_road_at: impl Fn(usize) -> bool,
) -> usize {
    let mid = (s0 + s1) as f32 * 0.5;
    let mut best_off = (s0 + s1) / 2;
    let mut best_score = f32::NEG_INFINITY;
    for off in s0..=s1 {
        let c = clearance_at(off).min(60.0);
        let dist_mid = (off as f32 - mid).abs();
        let heavy_bonus = if c >= CLEAR_TIER_HEAVY { 25.0 } else { 0.0 };
        let road_bonus = if is_road_at(off) { 40.0 } else { 0.0 };
        let score = c + heavy_bonus + road_bonus - dist_mid * 0.35;
        if score > best_score {
            best_score = score;
            best_off = off;
        }
    }
    best_off
}

fn compute_chunk_regions(
    chunk: &mut ChunkData,
    clearance: &[f32],
    cell_cost_mul: &[u8],
    default_cost_mul: u8,
    cols: usize,
) {
    // Fast check: if every cell in this chunk has `clearance >= CLEAR_TIER_HEAVY` AND uniform
    // surface travel cost, skip both flood fills and mark `uniformly_clear = true` (instant O(1)
    // regions & analytic portal edges!).
    let mut all_heavy_and_uniform = true;
    'scan: for ly in 0..chunk.h {
        let row = (chunk.cy0 + ly) * cols + chunk.cx0;
        for lx in 0..chunk.w {
            if clearance[row + lx] < CLEAR_TIER_HEAVY || cell_cost_mul[row + lx] != default_cost_mul
            {
                all_heavy_and_uniform = false;
                break 'scan;
            }
        }
    }
    if all_heavy_and_uniform {
        chunk.uniformly_clear = true;
        chunk.max_reg_small = 1;
        chunk.max_reg_heavy = 1;
        return;
    }
    chunk.uniformly_clear = false;
    chunk.max_reg_small = fill_regions_for_tier(
        chunk.cx0,
        chunk.cy0,
        chunk.w,
        chunk.h,
        clearance,
        cols,
        CLEAR_TIER_SMALL,
        &mut chunk.regions_small,
    );
    chunk.max_reg_heavy = fill_regions_for_tier(
        chunk.cx0,
        chunk.cy0,
        chunk.w,
        chunk.h,
        clearance,
        cols,
        CLEAR_TIER_HEAVY,
        &mut chunk.regions_heavy,
    );
}

#[allow(clippy::too_many_arguments)]
fn fill_regions_for_tier(
    cx0: usize,
    cy0: usize,
    w: usize,
    h: usize,
    clearance: &[f32],
    cols: usize,
    min_clear: f32,
    out: &mut [u8],
) -> u8 {
    out.fill(0);
    let mut queue: VecDeque<(usize, usize)> = VecDeque::with_capacity(64);
    let mut next_id = 1u8;
    let mut max_assigned = 0u8;
    const DIRS: [(isize, isize); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

    for ly in 0..h {
        let g_row = (cy0 + ly) * cols + cx0;
        let l_row = ly * w;
        for lx in 0..w {
            if out[l_row + lx] != 0 || clearance[g_row + lx] < min_clear {
                continue;
            }
            let reg = next_id;
            max_assigned = max_assigned.max(reg);
            next_id = next_id.saturating_add(1).max(1);
            out[l_row + lx] = reg;
            queue.clear();
            queue.push_back((lx, ly));
            while let Some((x, y)) = queue.pop_front() {
                for &(dx, dy) in &DIRS {
                    let nx = x as isize + dx;
                    let ny = y as isize + dy;
                    if nx < 0 || ny < 0 || nx >= w as isize || ny >= h as isize {
                        continue;
                    }
                    let (ux, uy) = (nx as usize, ny as usize);
                    let l_idx = uy * w + ux;
                    if out[l_idx] != 0 {
                        continue;
                    }
                    if clearance[(cy0 + uy) * cols + (cx0 + ux)] < min_clear {
                        continue;
                    }
                    out[l_idx] = reg;
                    queue.push_back((ux, uy));
                }
            }
        }
    }
    max_assigned
}

/// Fast zero-allocation early-exiting 8-connected intra-chunk Dijkstra (`<= 1,024` cells)
/// writing octile distances (`10` cardinal, `14` diagonal) into `dist_buf[..w*h]` and stopping
/// as soon as all `target_count` sibling portals stamped with `target_stamp_id` are settled.
#[allow(clippy::too_many_arguments)]
fn intra_chunk_dijkstra(
    sx: usize,
    sy: usize,
    cx0: usize,
    cy0: usize,
    w: usize,
    h: usize,
    clearance: &[f32],
    cell_cost_mul: &[u8],
    cols: usize,
    min_clear: f32,
    target_stamp: &[u32],
    target_stamp_id: u32,
    mut remaining_targets: usize,
    dist_buf: &mut [u32],
    heap: &mut BinaryHeap<LocalBfsNode>,
) {
    let n = w * h;
    dist_buf[..n].fill(u32::MAX);
    heap.clear();
    if clearance[(cy0 + sy) * cols + (cx0 + sx)] < min_clear || remaining_targets == 0 {
        return;
    }
    let s_idx = sy * w + sx;
    dist_buf[s_idx] = 0;
    heap.push(LocalBfsNode {
        dist: 0,
        idx: s_idx as u16,
    });

    const DIRS: [(isize, isize, u32); 8] = [
        (1, 0, 10),
        (-1, 0, 10),
        (0, 1, 10),
        (0, -1, 10),
        (1, 1, 14),
        (1, -1, 14),
        (-1, 1, 14),
        (-1, -1, 14),
    ];

    while let Some(cur) = heap.pop() {
        let idx = cur.idx as usize;
        if cur.dist > dist_buf[idx] {
            continue;
        }
        if target_stamp[idx] == target_stamp_id {
            remaining_targets = remaining_targets.saturating_sub(1);
            if remaining_targets == 0 {
                break;
            }
        }
        let x = idx % w;
        let y = idx / w;
        for &(dx, dy, step) in &DIRS {
            let nx = x as isize + dx;
            let ny = y as isize + dy;
            if nx < 0 || ny < 0 || nx >= w as isize || ny >= h as isize {
                continue;
            }
            let (ux, uy) = (nx as usize, ny as usize);
            if clearance[(cy0 + uy) * cols + (cx0 + ux)] < min_clear {
                continue;
            }
            if dx != 0 && dy != 0 {
                let s1 = clearance[(cy0 + y) * cols + (cx0 + ux)] >= min_clear;
                let s2 = clearance[(cy0 + uy) * cols + (cx0 + x)] >= min_clear;
                if !s1 || !s2 {
                    continue;
                }
            }
            let g_idx = (cy0 + uy) * cols + (cx0 + ux);
            let weighted_step = (step * cell_cost_mul[g_idx] as u32) / 10;
            let nd = cur.dist + weighted_step;
            let n_idx = uy * w + ux;
            if nd < dist_buf[n_idx] {
                dist_buf[n_idx] = nd;
                heap.push(LocalBfsNode {
                    dist: nd,
                    idx: n_idx as u16,
                });
            }
        }
    }
}
