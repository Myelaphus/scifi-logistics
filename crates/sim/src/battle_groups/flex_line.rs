use bevy::prelude::*;

use crate::battle_groups::{ResolvedSectorLine, point_inside_sector_line, sector_cell_size};
use crate::config::GameConfig;
use crate::map::clamp_to_map;
use crate::nav::NavGrid;

/// Flexes interior portions of a resolved Hold/Retreat polyline around impassable terrain
/// (cliffs and water) strictly inside `active_cells` to give units appropriate frontline and rear
/// formation space, while keeping connected sector-border endpoints and L-corner vertices pinned
/// so adjacent lines remain seamlessly joined.
pub fn flex_resolved_line_around_obstacles(
    base: &ResolvedSectorLine,
    active_cells: &[(usize, usize)],
    nav: &NavGrid,
    cfg: &GameConfig,
) -> ResolvedSectorLine {
    if base.points.len() < 2
        || base.segment_normals.is_empty()
        || active_cells.is_empty()
        || nav.impassable_terrain_tile_count() == 0
    {
        return base.clone();
    }

    // 1. Collapse consecutive collinear segments with identical normals into maximal straight runs
    //    so multi-sector straight lines flex as one smooth contour without pinching at mid-centers.
    struct StraightRun {
        start: Vec2,
        end: Vec2,
        normal: Vec2,
    }
    let mut runs: Vec<StraightRun> = Vec::new();
    for (seg, &n) in base.points.windows(2).zip(&base.segment_normals) {
        let a = seg[0];
        let b = seg[1];
        let ab = b - a;
        if ab.length_squared() < 1.0 {
            continue;
        }
        let dir = ab.normalize();
        if let Some(last) = runs.last_mut() {
            let last_dir = (last.end - last.start).normalize_or_zero();
            if last.normal.dot(n) > 0.99 && last_dir.dot(dir) > 0.99 {
                last.end = b;
                continue;
            }
        }
        runs.push(StraightRun {
            start: a,
            end: b,
            normal: n,
        });
    }
    if runs.is_empty() {
        return base.clone();
    }

    let sector_sz = sector_cell_size(cfg);
    let light_r = cfg.drones.light_combat.body_radius;
    let heavy_r = cfg.drones.heavy_combat.body_radius;
    let cmdr_r = cfg.drones.commander.body_radius;
    let edge_pad = light_r + 20.0;
    let front_clear = light_r + 12.0;
    let rear_clear = heavy_r + 8.0;
    let sample_step = 36.0_f32;
    // Cap flex slope at <= 0.45 (~24.2 deg) so flexed segment normals retain |n.x| >= 0.91 on N/S
    // lines (and |n.y| >= 0.91 on E/W lines), keeping FactionHoldFront orientation predicates exact.
    let max_slope = 0.45_f32;

    let mut out_points: Vec<Vec2> = Vec::new();
    let mut out_normals: Vec<Vec2> = Vec::new();
    let mut any_flexed = false;
    let run_count = runs.len();

    for (ri, run) in runs.iter().enumerate() {
        let run_len = run.start.distance(run.end);
        let seg_n = run.normal.normalize_or_zero();
        if run_len < 16.0 || seg_n.length_squared() < 0.01 {
            append_segment(
                &mut out_points,
                &mut out_normals,
                run.start,
                run.end,
                run.normal,
            );
            continue;
        }

        // Connected endpoints sit directly on a shared outer sector edge (`mult = 0.50`, dist ~0
        // from edge), whereas free endpoints are inset by >= 0.08 * sector_sz (~61u). Pin all
        // connected endpoints and all internal L-corner vertices at offset 0.0 so adjacent lines
        // and L-corners always stay 100% seamlessly joined.
        let pin_start = ri > 0 || !point_inside_sector_line(run.start, active_cells, 26.0, cfg);
        let pin_end =
            ri + 1 < run_count || !point_inside_sector_line(run.end, active_cells, 26.0, cfg);

        let half_sector = (seg_n.x.abs() * sector_sz.x + seg_n.y.abs() * sector_sz.y) * 0.5;
        let rear_need = (cfg.territory.artillery_offset_behind
            + cfg.territory.commander_behind_artillery
            + cmdr_r)
            .min(half_sector * 0.78);

        let m = (run_len / sample_step).ceil().max(2.0) as usize;
        let step_len = run_len / m as f32;
        let max_delta = step_len * max_slope;

        let base_pts: Vec<Vec2> = (0..=m)
            .map(|i| run.start.lerp(run.end, i as f32 / m as f32))
            .collect();

        let rear_depth_clear = |q: Vec2| -> f32 {
            // Measure continuous clear depth behind `q` along `-seg_n` up to `rear_need`
            let mut clear_d = 0.0_f32;
            let mut d = 24.0_f32;
            while d <= rear_need + 1.0 {
                let probe = q - seg_n * d.min(rear_need);
                if nav.terrain_clearance(probe, 2) < rear_clear {
                    return clear_d;
                }
                clear_d = d.min(rear_need);
                if d >= rear_need {
                    break;
                }
                d += 24.0;
            }
            rear_need
        };

        let mut target_off = vec![0.0_f32; m + 1];
        let mut has_nonzero = false;

        for i in 0..=m {
            if (i == 0 && pin_start) || (i == m && pin_end) {
                continue;
            }
            let p = base_pts[i];
            let p_clear = nav.terrain_clearance(p, 2) >= front_clear;
            if p_clear {
                let base_rear = rear_depth_clear(p);
                if base_rear >= rear_need - 1.0 {
                    continue;
                }
                // Obstacle crowds the rear formation space behind a clear centerline:
                // flex FORWARD (+seg_n) through continuous clear ground strictly inside `active_cells`
                // just far enough to open `rear_need` of formation depth behind the line.
                let mut best_d = 0.0_f32;
                let mut best_rear = base_rear;
                let mut d = 18.0_f32;
                while d <= half_sector {
                    let q = clamp_to_map(p + seg_n * d, cfg, 24.0);
                    if !point_inside_sector_line(q, active_cells, edge_pad, cfg) {
                        break;
                    }
                    if nav.terrain_clearance(q, 2) < front_clear {
                        // Never jump forward across an impassable obstacle
                        break;
                    }
                    let r = rear_depth_clear(q);
                    if r > best_rear + 8.0 {
                        best_rear = r;
                        best_d = d;
                        if best_rear >= rear_need - 1.0 {
                            break;
                        }
                    }
                    d += 18.0;
                }
                if best_d > 0.0 {
                    target_off[i] = best_d;
                    has_nonzero = true;
                }
            } else {
                // Centerline itself is obstructed by impassable terrain (cliff/lake):
                // flex BACKWARD (-seg_n) onto clear friendly ground strictly inside `active_cells`.
                let mut d = 18.0_f32;
                while d <= half_sector {
                    let q = clamp_to_map(p - seg_n * d, cfg, 24.0);
                    if !point_inside_sector_line(q, active_cells, edge_pad, cfg) {
                        break;
                    }
                    if nav.terrain_clearance(q, 2) >= front_clear {
                        target_off[i] = -d;
                        has_nonzero = true;
                        break;
                    }
                    d += 18.0;
                }
            }
        }

        if !has_nonzero {
            append_segment(
                &mut out_points,
                &mut out_normals,
                run.start,
                run.end,
                run.normal,
            );
            continue;
        }

        // 2. Build slope-limited positive & negative envelopes that taper smoothly into open ground
        //    while respecting pinned endpoints (`off = 0.0`).
        let mut fwd = vec![0.0_f32; m + 1];
        let mut bwd = vec![0.0_f32; m + 1];
        for i in 0..=m {
            if target_off[i] > 0.0 {
                fwd[i] = target_off[i];
            } else if target_off[i] < 0.0 {
                bwd[i] = target_off[i];
            }
        }
        // Clamp against pinned-endpoint linear cones first so envelope cannot violate pins
        for i in 0..=m {
            let mut max_mag = half_sector;
            if pin_start {
                max_mag = max_mag.min(i as f32 * max_delta);
            }
            if pin_end {
                max_mag = max_mag.min((m - i) as f32 * max_delta);
            }
            fwd[i] = fwd[i].min(max_mag);
            bwd[i] = bwd[i].max(-max_mag);
        }
        // Outward slope envelope propagation (left-to-right and right-to-left)
        for i in 1..=m {
            fwd[i] = fwd[i].max((fwd[i - 1] - max_delta).max(0.0));
            bwd[i] = bwd[i].min((bwd[i - 1] + max_delta).min(0.0));
        }
        for i in (0..m).rev() {
            fwd[i] = fwd[i].max((fwd[i + 1] - max_delta).max(0.0));
            bwd[i] = bwd[i].min((bwd[i + 1] + max_delta).min(0.0));
        }
        // Re-enforce pinned cones after envelope propagation
        for i in 0..=m {
            let mut max_mag = half_sector;
            if pin_start {
                max_mag = max_mag.min(i as f32 * max_delta);
            }
            if pin_end {
                max_mag = max_mag.min((m - i) as f32 * max_delta);
            }
            fwd[i] = fwd[i].min(max_mag);
            bwd[i] = bwd[i].max(-max_mag);
        }

        let mut off = vec![0.0_f32; m + 1];
        for i in 0..=m {
            off[i] = if target_off[i] < 0.0 {
                bwd[i]
            } else if target_off[i] > 0.0 {
                fwd[i]
            } else {
                fwd[i] + bwd[i]
            };
        }

        // 3. Ensure every displaced sample stays strictly inside `active_cells` and never gets
        //    pushed from clear ground into an impassable obstacle by a neighboring envelope taper.
        for i in 0..=m {
            if (i == 0 && pin_start) || (i == m && pin_end) {
                off[i] = 0.0;
                continue;
            }
            let p = base_pts[i];
            let p_clear = nav.terrain_clearance(p, 2) >= front_clear;
            let mut d = off[i];
            let mut tries = 0;
            while d.abs() > 1.0 && tries < 24 {
                let q = clamp_to_map(p + seg_n * d, cfg, 24.0);
                let in_sec = point_inside_sector_line(q, active_cells, edge_pad, cfg);
                let clear_ok = !p_clear || nav.terrain_clearance(q, 2) >= front_clear;
                if in_sec && clear_ok {
                    break;
                }
                d *= 0.75;
                if d.abs() < 4.0 {
                    d = 0.0;
                    break;
                }
                tries += 1;
            }
            off[i] = d;
        }

        // 4. Gentle 2-pass Laplacian smooth on unpinned interior offsets + final slope cap
        for _ in 0..2 {
            let prev = off.clone();
            for i in 1..m {
                let cand = 0.25 * prev[i - 1] + 0.5 * prev[i] + 0.25 * prev[i + 1];
                let q = clamp_to_map(base_pts[i] + seg_n * cand, cfg, 24.0);
                let p_clear = nav.terrain_clearance(base_pts[i], 2) >= front_clear;
                let in_sec = point_inside_sector_line(q, active_cells, edge_pad, cfg);
                let clear_ok = !p_clear || nav.terrain_clearance(q, 2) >= front_clear;
                if in_sec && clear_ok {
                    off[i] = cand;
                }
            }
        }
        // Final strict slope clamp so no segment ever exceeds `max_slope`
        for i in 1..=m {
            if i == m && pin_end {
                off[i] = 0.0;
            } else {
                off[i] = off[i].clamp(off[i - 1] - max_delta, off[i - 1] + max_delta);
            }
        }
        for i in (0..m).rev() {
            if i == 0 && pin_start {
                off[i] = 0.0;
            } else {
                off[i] = off[i].clamp(off[i + 1] - max_delta, off[i + 1] + max_delta);
            }
        }

        if off.iter().all(|&d| d.abs() < 4.0) {
            append_segment(
                &mut out_points,
                &mut out_normals,
                run.start,
                run.end,
                run.normal,
            );
            continue;
        }

        any_flexed = true;
        let dense: Vec<Vec2> = (0..=m)
            .map(|i| {
                if (i == 0 && pin_start) || (i == m && pin_end) {
                    base_pts[i]
                } else {
                    clamp_to_map(base_pts[i] + seg_n * off[i], cfg, 24.0)
                }
            })
            .collect();
        let simplified = douglas_peucker(&dense, 4.0);
        for seg in simplified.windows(2) {
            let a = seg[0];
            let b = seg[1];
            let ab = b - a;
            if ab.length_squared() < 1.0 {
                continue;
            }
            let dir = ab.normalize();
            let perp = Vec2::new(-dir.y, dir.x);
            let n = if perp.dot(seg_n) >= 0.0 { perp } else { -perp };
            append_segment(&mut out_points, &mut out_normals, a, b, n);
        }
    }

    if !any_flexed || out_points.len() < 2 || out_normals.is_empty() {
        return base.clone();
    }

    ResolvedSectorLine {
        points: out_points,
        segment_normals: out_normals,
        has_horizontal: base.has_horizontal,
        has_vertical: base.has_vertical,
        ew_normal: base.ew_normal,
        ns_normal: base.ns_normal,
        is_auto_corner: base.is_auto_corner,
        is_locked_corner: base.is_locked_corner,
    }
}

fn append_segment(
    out_points: &mut Vec<Vec2>,
    out_normals: &mut Vec<Vec2>,
    a: Vec2,
    b: Vec2,
    normal: Vec2,
) {
    if a.distance_squared(b) < 1.0 {
        return;
    }
    if out_points.is_empty() {
        out_points.push(a);
    } else if out_points.last().unwrap().distance_squared(a) > 0.25 {
        out_points.push(a);
        // Ensure vertex/normal alignment stays exact
        out_normals.push(normal);
    }
    out_points.push(b);
    out_normals.push(normal);
}

fn douglas_peucker(pts: &[Vec2], eps: f32) -> Vec<Vec2> {
    if pts.len() <= 2 {
        return pts.to_vec();
    }
    let a = pts[0];
    let b = *pts.last().unwrap();
    let ab = b - a;
    let ab_len_sq = ab.length_squared();
    let mut best_idx = 0usize;
    let mut best_dist_sq = 0.0_f32;
    for (i, &p) in pts.iter().enumerate().skip(1).take(pts.len() - 2) {
        let proj = if ab_len_sq > 0.0001 {
            a + ab * ((p - a).dot(ab) / ab_len_sq).clamp(0.0, 1.0)
        } else {
            a
        };
        let d_sq = p.distance_squared(proj);
        if d_sq > best_dist_sq {
            best_dist_sq = d_sq;
            best_idx = i;
        }
    }
    if best_dist_sq > eps * eps && best_idx > 0 && best_idx + 1 < pts.len() {
        let mut left = douglas_peucker(&pts[..=best_idx], eps);
        let right = douglas_peucker(&pts[best_idx..], eps);
        left.pop();
        left.extend(right);
        left
    } else {
        vec![a, b]
    }
}
