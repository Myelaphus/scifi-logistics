use bevy::prelude::*;
use std::collections::{HashSet, VecDeque};

use crate::battle_groups::SectorLineOrientation;
use crate::config::GameConfig;
use crate::fog::FogOfWar;
use crate::map::clamp_to_map;
use crate::nav::NavGrid;
use crate::types::Faction;

/// Water-area fraction threshold above which a strategic sector is considered majority-lake
/// and therefore invalid for Hold/Retreat sector orders.
pub const SECTOR_LAKE_INVALID_FRACTION: f32 = 0.50;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CardinalDir {
    North,
    South,
    East,
    West,
}

impl CardinalDir {
    pub const ALL: [Self; 4] = [Self::North, Self::South, Self::East, Self::West];

    #[inline]
    pub fn offset(self) -> (isize, isize) {
        match self {
            Self::North => (0, 1),
            Self::South => (0, -1),
            Self::East => (1, 0),
            Self::West => (-1, 0),
        }
    }

    #[inline]
    pub fn vec2(self) -> Vec2 {
        match self {
            Self::North => Vec2::Y,
            Self::South => -Vec2::Y,
            Self::East => Vec2::X,
            Self::West => -Vec2::X,
        }
    }

    #[inline]
    pub fn opposite(self) -> Self {
        match self {
            Self::North => Self::South,
            Self::South => Self::North,
            Self::East => Self::West,
            Self::West => Self::East,
        }
    }

    #[inline]
    pub fn is_vertical(self) -> bool {
        matches!(self, Self::North | Self::South)
    }

    #[inline]
    pub fn is_horizontal(self) -> bool {
        matches!(self, Self::East | Self::West)
    }

    #[inline]
    pub fn from_cells(from: (usize, usize), to: (usize, usize)) -> Option<Self> {
        let dx = to.0 as isize - from.0 as isize;
        let dy = to.1 as isize - from.1 as isize;
        match (dx, dy) {
            (0, 1) => Some(Self::North),
            (0, -1) => Some(Self::South),
            (1, 0) => Some(Self::East),
            (-1, 0) => Some(Self::West),
            _ => None,
        }
    }

    #[inline]
    pub fn step_from(
        self,
        cell: (usize, usize),
        cols: usize,
        rows: usize,
    ) -> Option<(usize, usize)> {
        let (dx, dy) = self.offset();
        let nx = cell.0 as isize + dx;
        let ny = cell.1 as isize + dy;
        if nx < 0 || ny < 0 || nx >= cols as isize || ny >= rows as isize {
            None
        } else {
            Some((nx as usize, ny as usize))
        }
    }
}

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

/// Returns `(min_x, max_x, min_y, max_y)` for `cell`, applying `outer_pad` only along edges that
/// do NOT connect to another cell in `cells` (so multi-sector BGs have seamless internal seams
/// while keeping units strictly inside the outer boundary of their assigned sector(s)).
#[inline]
fn padded_cell_bounds(
    cell: (usize, usize),
    cells: &[(usize, usize)],
    outer_pad: f32,
    cfg: &GameConfig,
) -> (f32, f32, f32, f32) {
    let center = sector_cell_center(cell, cfg);
    let sz = sector_cell_size(cfg);
    let half_x = sz.x * 0.5;
    let half_y = sz.y * 0.5;
    let pad_x = outer_pad.clamp(0.0, (half_x - 2.0).max(0.0));
    let pad_y = outer_pad.clamp(0.0, (half_y - 2.0).max(0.0));
    let has_west = cell.0 > 0 && cells.contains(&(cell.0 - 1, cell.1));
    let has_east = cells.contains(&(cell.0 + 1, cell.1));
    let has_south = cell.1 > 0 && cells.contains(&(cell.0, cell.1 - 1));
    let has_north = cells.contains(&(cell.0, cell.1 + 1));
    (
        center.x - half_x + if has_west { 0.0 } else { pad_x },
        center.x + half_x - if has_east { 0.0 } else { pad_x },
        center.y - half_y + if has_south { 0.0 } else { pad_y },
        center.y + half_y - if has_north { 0.0 } else { pad_y },
    )
}

/// Returns `true` if `p` lies inside the union of `cells`, inset by `outer_pad` on outer borders.
/// Always returns `true` when `cells` is empty (no sector constraint).
#[inline]
pub fn point_inside_sector_line(
    p: Vec2,
    cells: &[(usize, usize)],
    outer_pad: f32,
    cfg: &GameConfig,
) -> bool {
    if cells.is_empty() {
        return true;
    }
    cells.iter().any(|&cell| {
        let (x0, x1, y0, y1) = padded_cell_bounds(cell, cells, outer_pad, cfg);
        p.x >= x0 && p.x <= x1 && p.y >= y0 && p.y <= y1
    })
}

/// Clamps `p` to the nearest point inside the union of `cells`, inset by `outer_pad` on outer borders.
#[inline]
pub fn clamp_point_to_sector_line(
    p: Vec2,
    cells: &[(usize, usize)],
    outer_pad: f32,
    cfg: &GameConfig,
) -> Vec2 {
    if cells.is_empty() {
        return p;
    }
    let mut best = p;
    let mut best_d2 = f32::INFINITY;
    for &cell in cells {
        let (x0, x1, y0, y1) = padded_cell_bounds(cell, cells, outer_pad, cfg);
        let cand = Vec2::new(p.x.clamp(x0, x1), p.y.clamp(y0, y1));
        let d2 = cand.distance_squared(p);
        if d2 < best_d2 {
            best_d2 = d2;
            best = cand;
        }
    }
    best
}

/// Samples a uniform 10x10 grid inside strategic sector `cell` and returns the fraction
/// (`0.0..=1.0`) covered by impassable terrain (deep water or cliff faces).
pub fn sector_water_fraction(cell: (usize, usize), nav: &NavGrid, cfg: &GameConfig) -> f32 {
    let center = sector_cell_center(cell, cfg);
    let sz = sector_cell_size(cfg);
    let x0 = center.x - sz.x * 0.5;
    let y0 = center.y - sz.y * 0.5;
    const STEPS: usize = 10;
    let mut blocked = 0usize;
    for iy in 0..STEPS {
        let wy = y0 + ((iy as f32 + 0.5) / STEPS as f32) * sz.y;
        for ix in 0..STEPS {
            let wx = x0 + ((ix as f32 + 0.5) / STEPS as f32) * sz.x;
            if nav.is_impassable_terrain_at(Vec2::new(wx, wy)) {
                blocked += 1;
            }
        }
    }
    blocked as f32 / (STEPS * STEPS) as f32
}

/// Returns `true` if strictly more than half of sector `cell` is covered by lake/water.
#[inline]
pub fn is_sector_majority_lake(cell: (usize, usize), nav: &NavGrid, cfg: &GameConfig) -> bool {
    sector_water_fraction(cell, nav, cfg) > SECTOR_LAKE_INVALID_FRACTION
}

/// Samples a uniform 10x10 grid inside strategic sector `cell` and returns the fraction
/// (`0.0..=1.0`) of the sector's total area that has BOTH been revealed to `faction` in
/// `FogOfWar` AND is covered by water. Hidden fog tiles never count as water, so unexplored
/// sectors remain selectable until revealed.
pub fn sector_revealed_water_fraction(
    cell: (usize, usize),
    faction: Faction,
    nav: &NavGrid,
    fog: &FogOfWar,
    cfg: &GameConfig,
) -> f32 {
    let center = sector_cell_center(cell, cfg);
    let sz = sector_cell_size(cfg);
    let x0 = center.x - sz.x * 0.5;
    let y0 = center.y - sz.y * 0.5;
    const STEPS: usize = 10;
    let mut revealed_water = 0usize;
    for iy in 0..STEPS {
        let wy = y0 + ((iy as f32 + 0.5) / STEPS as f32) * sz.y;
        for ix in 0..STEPS {
            let wx = x0 + ((ix as f32 + 0.5) / STEPS as f32) * sz.x;
            let p = Vec2::new(wx, wy);
            if fog.is_revealed(faction, p) && nav.is_impassable_terrain_at(p) {
                revealed_water += 1;
            }
        }
    }
    revealed_water as f32 / (STEPS * STEPS) as f32
}

/// Returns `true` if `faction` has revealed enough of sector `cell` to know that strictly more
/// than half of the sector is lake/water (never leaks unexplored fog information).
#[inline]
pub fn is_sector_known_majority_lake(
    cell: (usize, usize),
    faction: Faction,
    nav: &NavGrid,
    fog: &FogOfWar,
    cfg: &GameConfig,
) -> bool {
    sector_revealed_water_fraction(cell, faction, nav, fog, cfg) > SECTOR_LAKE_INVALID_FRACTION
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
/// `target`, capped at `max_len` sectors. Dragging back onto an already-drafted sector always
/// truncates the tail back to that sector.
pub fn extend_sector_draft_orthogonally(
    draft: &mut Vec<(usize, usize)>,
    target: (usize, usize),
    max_len: usize,
    cfg: &GameConfig,
    can_visit: impl Fn((usize, usize)) -> bool,
) {
    let (cols, rows) = sector_grid_dims(cfg);
    if max_len == 0 || target.0 >= cols || target.1 >= rows {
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
    if draft.len() >= max_len || !can_visit(target) {
        return;
    }

    let start = *draft.last().unwrap();
    if are_sectors_orthogonal_adjacent(start, target) {
        draft.push(target);
        return;
    }

    let remaining = max_len - draft.len();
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
    let mut dist = vec![usize::MAX; total];
    let mut queue = VecDeque::new();
    visited[idx_of(start)] = true;
    dist[idx_of(start)] = 0;
    queue.push_back(start);

    let mut found = false;
    while let Some(cur) = queue.pop_front() {
        if cur == target {
            found = true;
            break;
        }
        let cd = dist[idx_of(cur)];
        if cd >= remaining {
            continue;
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
            dist[nidx] = cd + 1;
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
    if draft.len() + path.len() <= max_len {
        draft.extend(path);
    }
}

/// Returns `true` if `candidate` is a valid retreat sector given a Hub at `hub_pos` and a battle
/// group's drawn `hold_line`: it must NOT overlap any Hold sector and must lie between the Hub
/// and the Hold line.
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

/// Standalone polyline conversion for a draft/preview line without neighboring group context.
pub fn sector_line_polyline(
    cells: &[(usize, usize)],
    single_orientation: SectorLineOrientation,
    front_dir: Vec2,
    cfg: &GameConfig,
) -> Vec<Vec2> {
    if cells.is_empty() {
        return Vec::new();
    }
    let sz = sector_cell_size(cfg);
    let fwd = if front_dir.length_squared() > 0.001 {
        front_dir.normalize()
    } else {
        Vec2::X
    };
    if cells.len() == 1 {
        let center = sector_cell_center(cells[0], cfg);
        let (axis, span) = match single_orientation {
            SectorLineOrientation::NorthSouth => (Vec2::Y, sz.y * 0.42),
            SectorLineOrientation::EastWest => (Vec2::X, sz.x * 0.42),
        };
        return vec![
            clamp_to_map(center - axis * span, cfg, 30.0),
            clamp_to_map(center + axis * span, cfg, 30.0),
        ];
    }
    let mut pts: Vec<Vec2> = cells.iter().map(|&c| sector_cell_center(c, cfg)).collect();
    let first_out = (pts[0] - pts[1]).normalize_or_zero();
    let last_idx = pts.len() - 1;
    let last_out = (pts[last_idx] - pts[last_idx - 1]).normalize_or_zero();
    let start_ext = if first_out.dot(fwd) > 0.25 {
        0.0
    } else if first_out.x.abs() >= first_out.y.abs() {
        sz.x * 0.35
    } else {
        sz.y * 0.35
    };
    let end_ext = if last_out.dot(fwd) > 0.25 {
        0.0
    } else if last_out.x.abs() >= last_out.y.abs() {
        sz.x * 0.35
    } else {
        sz.y * 0.35
    };
    if start_ext > 1.0 {
        pts.insert(0, clamp_to_map(pts[0] + first_out * start_ext, cfg, 30.0));
    }
    if end_ext > 1.0 {
        let last = pts[pts.len() - 1];
        pts.push(clamp_to_map(last + last_out * end_ext, cfg, 30.0));
    }
    pts
}
