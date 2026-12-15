use bevy::prelude::*;
use std::collections::{HashSet, VecDeque};

use crate::battle_groups::SectorLineOrientation;
use crate::battle_groups::sector_grid::{
    CardinalDir, sector_cell_center, sector_cell_size, sector_grid_dims,
};
use crate::config::GameConfig;
use crate::map::clamp_to_map;

/// Borrowed descriptor of one battle group's Hold or Retreat line within its faction.
#[derive(Clone, Copy)]
pub(super) struct GroupLineRef<'a> {
    pub id: u32,
    pub cells: &'a [(usize, usize)],
    pub single_orient: SectorLineOrientation,
    pub ew_face_north: Option<bool>,
    pub flip_facing: bool,
}

/// Resolved world-space geometry for a battle group's Hold or Retreat line, accounting for
/// neighboring friendly battle groups (seamless L-corner connections and consistent E/W facing).
#[derive(Clone, Debug)]
pub struct ResolvedSectorLine {
    /// Ordered polyline vertices along the line (at least 2 vertices).
    pub points: Vec<Vec2>,
    /// Unit enemy-facing normal for each segment `points[i] -> points[i + 1]`.
    pub segment_normals: Vec<Vec2>,
    /// True if the resolved polyline includes at least one horizontal (E/W) segment.
    pub has_horizontal: bool,
    /// True if the resolved polyline includes at least one vertical (N/S) segment.
    pub has_vertical: bool,
    /// Unit North (`+Y`) or South (`-Y`) facing normal applied to horizontal (E/W) segments.
    pub ew_normal: Vec2,
    /// Unit East (`+X`) or West (`-X`) facing normal applied to vertical (N/S) segments.
    pub ns_normal: Vec2,
    /// True if this line was automatically shaped into an L-corner via neighboring battle groups.
    pub is_auto_corner: bool,
    /// True if a 1-sector L-corner is locked by two perpendicular neighbors (orientation toggle is a no-op).
    pub is_locked_corner: bool,
}

impl ResolvedSectorLine {
    /// Returns the unit enemy-facing normal for the segment(s) closest to `pos` (averaging tied
    /// perpendicular segments at L-corner vertices so exterior quadrants resolve cleanly).
    pub fn nearest_normal(&self, pos: Vec2) -> Vec2 {
        if self.points.len() < 2 || self.segment_normals.is_empty() {
            return Vec2::X;
        }
        let mut best_sq = f32::MAX;
        for (seg, _) in self.points.windows(2).zip(&self.segment_normals) {
            let a = seg[0];
            let b = seg[1];
            let ab = b - a;
            let len_sq = ab.length_squared();
            let t = if len_sq > 0.0001 {
                ((pos - a).dot(ab) / len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let d_sq = pos.distance_squared(a + ab * t);
            if d_sq < best_sq {
                best_sq = d_sq;
            }
        }
        let max_d = best_sq.sqrt() + 1.5;
        let max_d_sq = max_d * max_d;
        let mut sum = Vec2::ZERO;
        let mut first_n = self.segment_normals[0];
        let mut found = false;
        for (seg, &n) in self.points.windows(2).zip(&self.segment_normals) {
            let a = seg[0];
            let b = seg[1];
            let ab = b - a;
            let len_sq = ab.length_squared();
            let t = if len_sq > 0.0001 {
                ((pos - a).dot(ab) / len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            if pos.distance_squared(a + ab * t) <= max_d_sq {
                if !found {
                    first_n = n;
                    found = true;
                }
                sum += n;
            }
        }
        if sum.length_squared() > 0.001 {
            sum.normalize()
        } else {
            first_n
        }
    }
}

/// Returns true if `line`'s endpoint at `cell` naturally exits along `exit_dir` (collinear).
fn line_has_collinear_exit(
    line: &GroupLineRef<'_>,
    cell: (usize, usize),
    exit_dir: CardinalDir,
) -> bool {
    if line.cells.len() == 1 {
        if line.cells[0] != cell {
            return false;
        }
        match line.single_orient {
            SectorLineOrientation::NorthSouth => exit_dir.is_vertical(),
            SectorLineOrientation::EastWest => exit_dir.is_horizontal(),
        }
    } else {
        let n = line.cells.len();
        if line.cells[0] == cell
            && let Some(out) = CardinalDir::from_cells(line.cells[1], line.cells[0])
            && out == exit_dir
        {
            return true;
        }
        if line.cells[n - 1] == cell
            && let Some(out) = CardinalDir::from_cells(line.cells[n - 2], line.cells[n - 1])
            && out == exit_dir
        {
            return true;
        }
        false
    }
}

/// Checks whether a line has an internal 90-degree bend (multi-sector cells turning, 1-sector
/// touching two perpendicular collinear neighbors, or multi-sector endpoint touching a perpendicular
/// collinear neighbor) without invoking single-neighbor L-corner resolution (no recursion).
fn intrinsic_bend_of_line(
    line: &GroupLineRef<'_>,
    all_lines: &[GroupLineRef<'_>],
    cols: usize,
    rows: usize,
) -> Option<(CardinalDir, CardinalDir)> {
    let n = line.cells.len();
    if n == 1 {
        let cell = line.cells[0];
        let mut v_dir = None;
        let mut h_dir = None;
        for dir in CardinalDir::ALL {
            let Some(nb) = dir.step_from(cell, cols, rows) else {
                continue;
            };
            let back = dir.opposite();
            if all_lines
                .iter()
                .any(|o| o.id != line.id && line_has_collinear_exit(o, nb, back))
            {
                if dir.is_vertical() {
                    v_dir = v_dir.or(Some(dir));
                } else {
                    h_dir = h_dir.or(Some(dir));
                }
            }
        }
        if let (Some(v), Some(h)) = (v_dir, h_dir) {
            return Some((v.opposite(), h));
        }
        return None;
    }

    // Multi-sector internal cell bend
    for w in line.cells.windows(3) {
        if let (Some(d0), Some(d1)) = (
            CardinalDir::from_cells(w[0], w[1]),
            CardinalDir::from_cells(w[1], w[2]),
        ) {
            if d0.is_vertical() && d1.is_horizontal() {
                return Some((d0, d1));
            }
            if d0.is_horizontal() && d1.is_vertical() {
                return Some((d1.opposite(), d0.opposite()));
            }
        }
    }

    // Multi-sector endpoint touching a perpendicular collinear neighbor
    let ends = [
        (
            line.cells[0],
            CardinalDir::from_cells(line.cells[1], line.cells[0]),
        ),
        (
            line.cells[n - 1],
            CardinalDir::from_cells(line.cells[n - 2], line.cells[n - 1]),
        ),
    ];
    for (end_cell, default_out_opt) in ends {
        let Some(default_out) = default_out_opt else {
            continue;
        };
        let perps = if default_out.is_vertical() {
            [CardinalDir::East, CardinalDir::West]
        } else {
            [CardinalDir::North, CardinalDir::South]
        };
        for p in perps {
            if let Some(nb) = p.step_from(end_cell, cols, rows)
                && all_lines
                    .iter()
                    .any(|o| o.id != line.id && line_has_collinear_exit(o, nb, p.opposite()))
            {
                if default_out.is_vertical() {
                    return Some((default_out, p));
                } else {
                    return Some((p.opposite(), default_out.opposite()));
                }
            }
        }
    }
    None
}

/// Infers the continuous E/W normal (`+Y` North or `-Y` South) from a connected neighboring line
/// chain (via non-recursive BFS over intrinsic bends and collinear links), preferring snapshotted
/// `ew_face_north` before falling back to the enemy Hub lane Y coordinate.
fn infer_neighbor_ew_normal(
    anchor: &GroupLineRef<'_>,
    self_fallback_ew_north: Option<bool>,
    all_lines: &[GroupLineRef<'_>],
    enemy_hub_pos: Option<Vec2>,
    default_front_dir: Vec2,
    cfg: &GameConfig,
) -> Vec2 {
    let (cols, rows) = sector_grid_dims(cfg);
    let mut visited: HashSet<u32> = HashSet::new();
    let mut queue: VecDeque<u32> = VecDeque::new();
    visited.insert(anchor.id);
    queue.push_back(anchor.id);

    let mut found_bend: Option<Vec2> = None;
    while let Some(cur_id) = queue.pop_front() {
        let Some(cur) = all_lines.iter().find(|l| l.id == cur_id) else {
            continue;
        };
        if let Some((v_in, h_out)) = intrinsic_bend_of_line(cur, all_lines, cols, rows) {
            found_bend = Some(continuous_ew_normal_from_bend(
                v_in,
                h_out,
                default_front_dir,
            ));
            break;
        }
        // Step through any orthogonally adjacent collinear neighbor
        for &c in cur.cells {
            for dir in CardinalDir::ALL {
                if let Some(nb) = dir.step_from(c, cols, rows) {
                    let back = dir.opposite();
                    for o in all_lines {
                        if !visited.contains(&o.id)
                            && (line_has_collinear_exit(cur, c, dir)
                                || line_has_collinear_exit(o, nb, back))
                            && o.cells.contains(&nb)
                        {
                            visited.insert(o.id);
                            queue.push_back(o.id);
                        }
                    }
                }
            }
        }
    }

    let base = found_bend.unwrap_or_else(|| {
        if let Some(face_north) = anchor.ew_face_north.or(self_fallback_ew_north) {
            return if face_north { Vec2::Y } else { -Vec2::Y };
        }
        let mean_y = anchor
            .cells
            .iter()
            .map(|&c| sector_cell_center(c, cfg).y)
            .sum::<f32>()
            / anchor.cells.len().max(1) as f32;
        let ref_y = enemy_hub_pos.map(|p| p.y).unwrap_or(0.0);
        if mean_y <= ref_y { Vec2::Y } else { -Vec2::Y }
    });
    if anchor.flip_facing { -base } else { base }
}

/// Computes `(start_exit, end_exit, start_conn, end_conn, is_auto_corner, is_locked_corner)`
/// for a 1-sector line given all lines in its faction.
/// - Two perpendicular connected neighbors -> locked L-corner connecting both edges.
/// - One perpendicular connected neighbor (e.g. a 1-sector N/S line next to a horizontal line) ->
///   auto L-corner connecting flush to that neighbor and turning along its own axis with continuous
///   enemy-facing handedness.
fn resolve_single_sector_exits(
    line: &GroupLineRef<'_>,
    all_lines: &[GroupLineRef<'_>],
    enemy_hub_pos: Option<Vec2>,
    default_front_dir: Vec2,
    cfg: &GameConfig,
) -> (CardinalDir, CardinalDir, bool, bool, bool, bool) {
    let (cols, rows) = sector_grid_dims(cfg);
    let cell = line.cells[0];
    let mut connected: Vec<(CardinalDir, u32)> = Vec::new();
    for dir in CardinalDir::ALL {
        let Some(nb) = dir.step_from(cell, cols, rows) else {
            continue;
        };
        let back = dir.opposite();
        if let Some(o) = all_lines
            .iter()
            .find(|o| o.id != line.id && line_has_collinear_exit(o, nb, back))
        {
            connected.push((dir, o.id));
        }
    }

    let v_entry = connected.iter().copied().find(|(d, _)| d.is_vertical());
    let h_entry = connected.iter().copied().find(|(d, _)| d.is_horizontal());

    // 1. Two perpendicular connected neighbors -> locked auto L-corner!
    if let (Some((v, _)), Some((h, _))) = (v_entry, h_entry) {
        return (v, h, true, true, true, true);
    }
    // 2. Both opposite neighbors on the same axis -> straight bridge across the sector
    let has_dir = |d: CardinalDir| connected.iter().any(|&(cd, _)| cd == d);
    if has_dir(CardinalDir::North) && has_dir(CardinalDir::South) {
        return (
            CardinalDir::South,
            CardinalDir::North,
            true,
            true,
            false,
            false,
        );
    }
    if has_dir(CardinalDir::West) && has_dir(CardinalDir::East) {
        return (
            CardinalDir::West,
            CardinalDir::East,
            true,
            true,
            false,
            false,
        );
    }

    // 3. One perpendicular neighbor (opposite axis to `single_orient`) -> open auto L-corner!
    //    Matches the neighbor's continuous E/W enemy-facing normal so outer/inner corners align.
    match line.single_orient {
        SectorLineOrientation::NorthSouth => {
            if let Some((h, nb_id)) = h_entry
                && v_entry.is_none()
                && let Some(nb_line) = all_lines.iter().find(|l| l.id == nb_id)
            {
                let mut ew_norm = infer_neighbor_ew_normal(
                    nb_line,
                    line.ew_face_north,
                    all_lines,
                    enemy_hub_pos,
                    default_front_dir,
                    cfg,
                );
                if line.flip_facing {
                    ew_norm = -ew_norm;
                }
                let v = if continuous_ew_normal_from_bend(CardinalDir::South, h, default_front_dir)
                    == ew_norm
                {
                    CardinalDir::North
                } else {
                    CardinalDir::South
                };
                return (h, v, true, false, true, false);
            }
            let s_conn = has_dir(CardinalDir::South);
            let n_conn = has_dir(CardinalDir::North);
            (
                CardinalDir::South,
                CardinalDir::North,
                s_conn,
                n_conn,
                false,
                false,
            )
        }
        SectorLineOrientation::EastWest => {
            if let Some((v, nb_id)) = v_entry
                && h_entry.is_none()
                && let Some(nb_line) = all_lines.iter().find(|l| l.id == nb_id)
            {
                let mut ew_norm = infer_neighbor_ew_normal(
                    nb_line,
                    line.ew_face_north,
                    all_lines,
                    enemy_hub_pos,
                    default_front_dir,
                    cfg,
                );
                if line.flip_facing {
                    ew_norm = -ew_norm;
                }
                let h = if continuous_ew_normal_from_bend(
                    v.opposite(),
                    CardinalDir::East,
                    default_front_dir,
                ) == ew_norm
                {
                    CardinalDir::East
                } else {
                    CardinalDir::West
                };
                return (v, h, true, false, true, false);
            }
            let w_conn = has_dir(CardinalDir::West);
            let e_conn = has_dir(CardinalDir::East);
            (
                CardinalDir::West,
                CardinalDir::East,
                w_conn,
                e_conn,
                false,
                false,
            )
        }
    }
}

/// Returns `true` if another line `o` directly connects back through `nb` along `back`
/// either via a collinear endpoint or a 1-sector auto-corner.
fn other_directly_faces(
    o: &GroupLineRef<'_>,
    nb: (usize, usize),
    back: CardinalDir,
    all_lines: &[GroupLineRef<'_>],
    enemy_hub_pos: Option<Vec2>,
    default_front_dir: Vec2,
    cfg: &GameConfig,
) -> bool {
    if line_has_collinear_exit(o, nb, back) {
        return true;
    }
    if o.cells.len() == 1 && o.cells[0] == nb {
        let (od0, od1, oc0, oc1, _, _) =
            resolve_single_sector_exits(o, all_lines, enemy_hub_pos, default_front_dir, cfg);
        return (od0 == back && oc0) || (od1 == back && oc1);
    }
    false
}

/// If multi-sector `line` has an endpoint at `cell` whose straight extension is open and which
/// L-bends 90 degrees into a single perpendicular neighbor, returns that bend direction.
fn multi_sector_l_bend_dir(
    line: &GroupLineRef<'_>,
    cell: (usize, usize),
    all_lines: &[GroupLineRef<'_>],
    enemy_hub_pos: Option<Vec2>,
    default_front_dir: Vec2,
    cfg: &GameConfig,
) -> Option<CardinalDir> {
    let (cols, rows) = sector_grid_dims(cfg);
    let n = line.cells.len();
    if n < 2 {
        return None;
    }
    let default_out = if line.cells[0] == cell {
        CardinalDir::from_cells(line.cells[1], line.cells[0])?
    } else if line.cells[n - 1] == cell {
        CardinalDir::from_cells(line.cells[n - 2], line.cells[n - 1])?
    } else {
        return None;
    };

    // Straight collinear connections always take priority over bending
    if let Some(nb) = default_out.step_from(cell, cols, rows) {
        let back = default_out.opposite();
        let has_straight = all_lines.iter().any(|o| {
            o.id != line.id
                && other_directly_faces(
                    o,
                    nb,
                    back,
                    all_lines,
                    enemy_hub_pos,
                    default_front_dir,
                    cfg,
                )
        });
        if has_straight {
            return None;
        }
    }

    let perps = if default_out.is_vertical() {
        [CardinalDir::East, CardinalDir::West]
    } else {
        [CardinalDir::North, CardinalDir::South]
    };
    let mut matched = None;
    let mut count = 0usize;
    for p in perps {
        let Some(nb) = p.step_from(cell, cols, rows) else {
            continue;
        };
        let back = p.opposite();
        if all_lines.iter().any(|o| {
            o.id != line.id
                && other_directly_faces(
                    o,
                    nb,
                    back,
                    all_lines,
                    enemy_hub_pos,
                    default_front_dir,
                    cfg,
                )
        }) {
            matched = Some(p);
            count += 1;
        }
    }
    if count == 1 { matched } else { None }
}

/// Computes the exact edge exit directions for `line` (both ends for 1-sector, or start/end
/// extensions & L-bends for multi-sector lines), symmetrically connecting 1-sector and
/// multi-sector L-corners with zero gap.
fn resolved_endpoint_exits(
    line: &GroupLineRef<'_>,
    all_lines: &[GroupLineRef<'_>],
    enemy_hub_pos: Option<Vec2>,
    default_front_dir: Vec2,
    cfg: &GameConfig,
) -> (CardinalDir, bool, CardinalDir, bool, bool, bool) {
    let (cols, rows) = sector_grid_dims(cfg);
    let neighbor_accepts = |end_cell: (usize, usize), dir: CardinalDir| -> bool {
        let Some(nb) = dir.step_from(end_cell, cols, rows) else {
            return false;
        };
        let back = dir.opposite();
        all_lines.iter().any(|o| {
            o.id != line.id
                && (other_directly_faces(
                    o,
                    nb,
                    back,
                    all_lines,
                    enemy_hub_pos,
                    default_front_dir,
                    cfg,
                ) || multi_sector_l_bend_dir(
                    o,
                    nb,
                    all_lines,
                    enemy_hub_pos,
                    default_front_dir,
                    cfg,
                ) == Some(back))
        })
    };

    if line.cells.len() == 1 {
        let (d0, d1, mut c0, mut c1, is_corner, is_locked) =
            resolve_single_sector_exits(line, all_lines, enemy_hub_pos, default_front_dir, cfg);
        if !c0 && neighbor_accepts(line.cells[0], d0) {
            c0 = true;
        }
        if !c1 && neighbor_accepts(line.cells[0], d1) {
            c1 = true;
        }
        return (d0, c0, d1, c1, is_corner, is_locked);
    }

    let n = line.cells.len();
    let pick_end =
        |end_cell: (usize, usize), default_out: CardinalDir| -> (CardinalDir, bool, bool) {
            if neighbor_accepts(end_cell, default_out) {
                return (default_out, true, false);
            }
            if let Some(bend) = multi_sector_l_bend_dir(
                line,
                end_cell,
                all_lines,
                enemy_hub_pos,
                default_front_dir,
                cfg,
            ) {
                return (bend, true, true);
            }
            (default_out, false, false)
        };

    let default_start =
        CardinalDir::from_cells(line.cells[1], line.cells[0]).unwrap_or(CardinalDir::South);
    let default_end =
        CardinalDir::from_cells(line.cells[n - 2], line.cells[n - 1]).unwrap_or(CardinalDir::North);
    let (s_dir, s_conn, s_bent) = pick_end(line.cells[0], default_start);
    let (e_dir, e_conn, e_bent) = pick_end(line.cells[n - 1], default_end);
    (s_dir, s_conn, e_dir, e_conn, s_bent || e_bent, false)
}

/// Given an L-bend where a vertical segment enters the corner moving along `v_in` (`North`/`South`)
/// and leaves horizontally along `h_out` (`East`/`West`), returns the continuous enemy-facing
/// normal (`+Y` North or `-Y` South) for the horizontal leg by preserving signed handedness of
/// `default_front_dir` across the 90-degree turn.
fn continuous_ew_normal_from_bend(
    v_in: CardinalDir,
    h_out: CardinalDir,
    default_front_dir: Vec2,
) -> Vec2 {
    let v = v_in.vec2();
    let h = h_out.vec2();
    let f = Vec2::new(
        if default_front_dir.x >= 0.0 {
            1.0
        } else {
            -1.0
        },
        0.0,
    );
    let cross = v.x * f.y - v.y * f.x;
    let raw = if cross >= 0.0 {
        Vec2::new(-h.y, h.x)
    } else {
        Vec2::new(h.y, -h.x)
    };
    if raw.y >= 0.0 { Vec2::Y } else { -Vec2::Y }
}

/// Extracts `(v_in, h_out)` if a resolved polyline contains a 90-degree vertical<->horizontal bend.
fn find_bend_in_points(pts: &[Vec2]) -> Option<(CardinalDir, CardinalDir)> {
    for w in pts.windows(3) {
        let d0 = w[1] - w[0];
        let d1 = w[2] - w[1];
        if d0.length_squared() < 1.0 || d1.length_squared() < 1.0 {
            continue;
        }
        let classify = |d: Vec2| {
            if d.x.abs() >= d.y.abs() {
                if d.x >= 0.0 {
                    CardinalDir::East
                } else {
                    CardinalDir::West
                }
            } else if d.y >= 0.0 {
                CardinalDir::North
            } else {
                CardinalDir::South
            }
        };
        let c0 = classify(d0);
        let c1 = classify(d1);
        if c0.is_vertical() && c1.is_horizontal() {
            return Some((c0, c1));
        }
        if c0.is_horizontal() && c1.is_vertical() {
            return Some((c1.opposite(), c0.opposite()));
        }
    }
    None
}

/// Builds raw connected polyline points for `line` given all faction lines.
fn build_connected_points(
    line: &GroupLineRef<'_>,
    all_lines: &[GroupLineRef<'_>],
    enemy_hub_pos: Option<Vec2>,
    default_front_dir: Vec2,
    cfg: &GameConfig,
) -> (Vec<Vec2>, bool, bool) {
    let sz = sector_cell_size(cfg);
    let fwd = if default_front_dir.length_squared() > 0.001 {
        default_front_dir.normalize()
    } else {
        Vec2::X
    };
    let (s_dir, s_conn, e_dir, e_conn, is_auto_corner, is_locked_corner) =
        resolved_endpoint_exits(line, all_lines, enemy_hub_pos, fwd, cfg);

    let edge_offset = |d: CardinalDir, connected: bool, is_single: bool| -> Vec2 {
        let mult = if connected {
            0.50
        } else if is_single {
            0.42
        } else if d.vec2().dot(fwd) > 0.25 {
            0.0
        } else {
            0.35
        };
        let mag = if d.is_horizontal() {
            sz.x * mult
        } else {
            sz.y * mult
        };
        d.vec2() * mag
    };

    if line.cells.len() == 1 {
        let center = sector_cell_center(line.cells[0], cfg);
        let p0 = clamp_to_map(center + edge_offset(s_dir, s_conn, true), cfg, 24.0);
        let p1 = clamp_to_map(center + edge_offset(e_dir, e_conn, true), cfg, 24.0);
        if is_auto_corner {
            return (vec![p0, center, p1], true, is_locked_corner);
        }
        return (vec![p0, p1], false, false);
    }

    let mut pts: Vec<Vec2> = line
        .cells
        .iter()
        .map(|&c| sector_cell_center(c, cfg))
        .collect();
    let start_off = edge_offset(s_dir, s_conn, false);
    if start_off.length_squared() > 1.0 {
        pts.insert(0, clamp_to_map(pts[0] + start_off, cfg, 24.0));
    }
    let end_off = edge_offset(e_dir, e_conn, false);
    if end_off.length_squared() > 1.0 {
        let last = pts[pts.len() - 1];
        pts.push(clamp_to_map(last + end_off, cfg, 24.0));
    }
    (pts, is_auto_corner, false)
}

pub(super) fn resolve_line_in_faction(
    all_lines: &[GroupLineRef<'_>],
    target_id: u32,
    enemy_hub_pos: Option<Vec2>,
    default_front_dir: Vec2,
    cfg: &GameConfig,
) -> Option<ResolvedSectorLine> {
    let target = all_lines.iter().find(|l| l.id == target_id)?;
    let (cols, rows) = sector_grid_dims(cfg);
    let fwd = if default_front_dir.length_squared() > 0.001 {
        default_front_dir.normalize()
    } else {
        Vec2::X
    };
    let base_fwd_x = if fwd.x >= 0.0 { 1.0 } else { -1.0 };
    // Auto-face vertical (N/S) lines toward the enemy Hub when placed beyond it (e.g. a Blue
    // line placed east of the Red Hub faces West toward the Red Hub instead of off the map).
    let default_vert_normal = if let Some(ehub) = enemy_hub_pos {
        let mean_x = target
            .cells
            .iter()
            .map(|&c| sector_cell_center(c, cfg).x)
            .sum::<f32>()
            / target.cells.len().max(1) as f32;
        if (ehub.x - mean_x).abs() > 1.0 {
            Vec2::new((ehub.x - mean_x).signum(), 0.0)
        } else {
            Vec2::new(base_fwd_x, 0.0)
        }
    } else {
        Vec2::new(base_fwd_x, 0.0)
    };
    let local_fwd = Vec2::new(default_vert_normal.x, 0.0);

    let (points, is_auto_corner, is_locked_corner) =
        build_connected_points(target, all_lines, enemy_hub_pos, local_fwd, cfg);
    if points.len() < 2 {
        return None;
    }

    // Determine continuous E/W normal (+Y North or -Y South):
    // 1. A 90-degree bend inside this line itself
    // 2. BFS across connected neighboring battle groups in the same faction for an L-bend
    // 3. Fallback: snapshotted territory-aware `ew_face_north`, then enemy Hub Y lane
    let mut base_ew_normal: Option<Vec2> = find_bend_in_points(&points)
        .map(|(v_in, h_out)| continuous_ew_normal_from_bend(v_in, h_out, local_fwd));

    if base_ew_normal.is_none() {
        let mut visited: HashSet<u32> = HashSet::new();
        let mut queue: VecDeque<u32> = VecDeque::new();
        visited.insert(target.id);
        queue.push_back(target.id);

        while let Some(cur_id) = queue.pop_front() {
            let Some(cur_line) = all_lines.iter().find(|l| l.id == cur_id) else {
                continue;
            };
            if cur_id != target.id {
                let (cur_pts, cur_auto_corner, cur_locked_corner) =
                    build_connected_points(cur_line, all_lines, enemy_hub_pos, local_fwd, cfg);
                // Never inherit a bend normal from an open 1-sector auto-corner: its bend
                // direction was derived from its straight neighbor (possibly `target` itself,
                // including `target.flip_facing`), so inheriting it back would create a circular
                // dependency and double-negate `target.flip_facing`.
                let cur_is_open_single_corner =
                    cur_line.cells.len() == 1 && cur_auto_corner && !cur_locked_corner;
                if !cur_is_open_single_corner
                    && let Some((v_in, h_out)) = find_bend_in_points(&cur_pts)
                {
                    base_ew_normal = Some(continuous_ew_normal_from_bend(v_in, h_out, local_fwd));
                    break;
                }
            }
            let (s_dir, s_conn, e_dir, e_conn, _, _) =
                resolved_endpoint_exits(cur_line, all_lines, enemy_hub_pos, local_fwd, cfg);
            let endpoints = [
                (cur_line.cells[0], s_dir, s_conn),
                (cur_line.cells[cur_line.cells.len() - 1], e_dir, e_conn),
            ];
            for (ec, ed, conn) in endpoints {
                if !conn {
                    continue;
                }
                if let Some(nb_cell) = ed.step_from(ec, cols, rows) {
                    for o in all_lines {
                        if !visited.contains(&o.id) && o.cells.contains(&nb_cell) {
                            visited.insert(o.id);
                            queue.push_back(o.id);
                        }
                    }
                }
            }
        }
    }

    let default_ew = base_ew_normal.unwrap_or_else(|| {
        if let Some(face_north) = target.ew_face_north {
            return if face_north { Vec2::Y } else { -Vec2::Y };
        }
        let mean_y = points.iter().map(|p| p.y).sum::<f32>() / points.len() as f32;
        let ref_y = enemy_hub_pos.map(|p| p.y).unwrap_or(0.0);
        if mean_y <= ref_y { Vec2::Y } else { -Vec2::Y }
    });

    let mut has_horizontal = false;
    let mut has_vertical = false;
    for seg in points.windows(2) {
        let d = seg[1] - seg[0];
        if d.x.abs() > d.y.abs() {
            has_horizontal = true;
        } else {
            has_vertical = true;
        }
    }

    // Single-neighbor open 1-sector L-corners already baked `target.flip_facing` into their bend
    // direction inside `resolve_single_sector_exits`, so don't double-negate them.
    let flip_already_applied = target.cells.len() == 1 && is_auto_corner && !is_locked_corner;
    let ew_normal = if has_horizontal && target.flip_facing && !flip_already_applied {
        -default_ew
    } else {
        default_ew
    };
    let ns_normal = if has_vertical && !has_horizontal && target.flip_facing {
        -default_vert_normal
    } else {
        default_vert_normal
    };

    let mut segment_normals = Vec::with_capacity(points.len() - 1);
    for seg in points.windows(2) {
        let d = seg[1] - seg[0];
        if d.x.abs() > d.y.abs() {
            segment_normals.push(ew_normal);
        } else {
            segment_normals.push(ns_normal);
        }
    }

    Some(ResolvedSectorLine {
        points,
        segment_normals,
        has_horizontal,
        has_vertical,
        ew_normal,
        ns_normal,
        is_auto_corner,
        is_locked_corner,
    })
}

/// Offsets every vertex of `resolved` perpendicular to each segment's enemy-facing normal
/// (negative = behind the line toward friendly side; positive = ahead toward enemy).
/// At 90-degree L-corners, uses exact right-angle miter `(n_prev + n_next) * offset` so Heavy
/// Combat and Artillery form a crisp parallel inner L-shape without overlapping Light Combat.
pub fn offset_resolved_line(
    resolved: &ResolvedSectorLine,
    offset: f32,
    cfg: &GameConfig,
    margin: f32,
) -> Vec<Vec2> {
    let n_pts = resolved.points.len();
    if n_pts == 0 {
        return Vec::new();
    }
    if n_pts == 1 || resolved.segment_normals.is_empty() {
        return vec![clamp_to_map(resolved.points[0], cfg, margin)];
    }
    let mut out = Vec::with_capacity(n_pts);
    for i in 0..n_pts {
        let shift = if i == 0 {
            resolved.segment_normals[0] * offset
        } else if i == n_pts - 1 {
            resolved.segment_normals[n_pts - 2] * offset
        } else {
            let n0 = resolved.segment_normals[i - 1];
            let n1 = resolved.segment_normals[i];
            if n0.dot(n1) > 0.9 {
                n1 * offset
            } else {
                (n0 + n1) * offset
            }
        };
        out.push(clamp_to_map(resolved.points[i] + shift, cfg, margin));
    }
    out
}

/// Returns `true` if world position `pos` lies strictly beyond `resolved` on the hostile/enemy side.
/// Handles pure vertical N/S lines, pure horizontal E/W lines (1-sector or multi-sector), and
/// L-shaped bent lines consistently without blocking friendly approaches from the Hub side.
pub fn is_beyond_resolved_hold_line(
    pos: Vec2,
    resolved: &ResolvedSectorLine,
    default_front_dir: Vec2,
) -> bool {
    if resolved.points.len() < 2 || resolved.segment_normals.is_empty() {
        return false;
    }
    let margin = 36.0;
    let east_front = default_front_dir.x >= 0.0;

    let mut min_x = f32::MAX;
    let mut max_x = f32::MIN;
    let mut min_y = f32::MAX;
    let mut max_y = f32::MIN;
    for &p in &resolved.points {
        min_x = min_x.min(p.x);
        max_x = max_x.max(p.x);
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    }

    // 1. Pure vertical N/S Hold line (respects auto/flipped `ns_normal`, e.g. lines east of enemy Hub)
    if resolved.has_vertical && !resolved.has_horizontal {
        return if resolved.ns_normal.x >= 0.0 {
            pos.x > max_x + margin
        } else {
            pos.x < min_x - margin
        };
    }

    // 2. Pure horizontal E/W Hold line (1-sector or multi-sector)
    if resolved.has_horizontal && !resolved.has_vertical {
        let in_x_zone = if east_front {
            pos.x >= min_x - margin
        } else {
            pos.x <= max_x + margin
        };
        let past_ew = if resolved.ew_normal.y >= 0.0 {
            pos.y > max_y + margin
        } else {
            pos.y < min_y - margin
        };
        let past_far_x = if east_front {
            pos.x > max_x + margin
        } else {
            pos.x < min_x - margin
        };
        return (in_x_zone && past_ew) || past_far_x;
    }

    // 3. Bent / L-shaped Hold line: evaluate signed distance to closest segment(s)
    let mut best_sq = f32::MAX;
    let mut seg_evals: Vec<(f32, Vec2, Vec2)> = Vec::with_capacity(resolved.segment_normals.len());
    for (seg, &n) in resolved.points.windows(2).zip(&resolved.segment_normals) {
        let a = seg[0];
        let b = seg[1];
        let ab = b - a;
        let len_sq = ab.length_squared();
        let t = if len_sq > 0.0001 {
            ((pos - a).dot(ab) / len_sq).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let closest = a + ab * t;
        let d_sq = pos.distance_squared(closest);
        if d_sq < best_sq {
            best_sq = d_sq;
        }
        seg_evals.push((d_sq, closest, n));
    }

    let best_d = best_sq.sqrt();
    let behind_hub_x = if east_front {
        pos.x < min_x - margin
    } else {
        pos.x > max_x + margin
    };
    let mut max_signed = f32::NEG_INFINITY;
    for (d_sq, closest, n) in seg_evals {
        if d_sq.sqrt() <= best_d + 1.0 {
            if n.y.abs() > 0.5 && behind_hub_x {
                continue;
            }
            let sd = (pos - closest).dot(n);
            if sd > max_signed {
                max_signed = sd;
            }
        }
    }
    max_signed > margin
}
