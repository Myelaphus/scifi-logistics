use bevy::prelude::*;

use crate::battle_groups::{ResolvedSectorLine, sector_cell_for_pos};
use crate::config::GameConfig;
use crate::map::clamp_to_map;
use crate::nav::NavGrid;

/// A contiguous passable polyline segment extracted from a battle group's line after trimming
/// impassable water/buildings or pulling back onto the friendly shoreline.
#[derive(Clone, Debug)]
pub struct PassableSpan {
    pub points: Vec<Vec2>,
    pub normals: Vec<Vec2>,
    pub length: f32,
}

impl PassableSpan {
    fn from_samples(points: Vec<Vec2>, normals: Vec<Vec2>) -> Self {
        let mut length = 0.0_f32;
        for seg in points.windows(2) {
            length += seg[0].distance(seg[1]);
        }
        Self {
            points,
            normals,
            length,
        }
    }

    /// Samples `(position, unit_enemy_normal)` at arc-length `dist` along this span.
    pub fn sample_at(&self, dist: f32) -> (Vec2, Vec2) {
        if self.points.is_empty() {
            return (Vec2::ZERO, Vec2::X);
        }
        if self.points.len() == 1 || self.length <= 0.001 {
            return (self.points[0], self.normals[0]);
        }
        let target = dist.clamp(0.0, self.length);
        let mut accum = 0.0_f32;
        for i in 0..(self.points.len() - 1) {
            let a = self.points[i];
            let b = self.points[i + 1];
            let seg_len = a.distance(b);
            if accum + seg_len >= target || i + 2 == self.points.len() {
                let frac = if seg_len > 0.0001 {
                    ((target - accum) / seg_len).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let p = a.lerp(b, frac);
                let n = self.normals[i]
                    .lerp(self.normals[i + 1], frac)
                    .normalize_or_zero();
                return (
                    p,
                    if n.length_squared() > 0.01 {
                        n
                    } else {
                        self.normals[i]
                    },
                );
            }
            accum += seg_len;
        }
        (*self.points.last().unwrap(), *self.normals.last().unwrap())
    }
}

/// Uniformly samples `polyline` every `step` units, preserving exact segment endpoints and corners.
fn discretize_polyline(polyline: &[Vec2], step: f32) -> (Vec<Vec2>, f32) {
    let mut out = Vec::new();
    let mut total_len = 0.0_f32;
    if polyline.is_empty() {
        return (out, 0.0);
    }
    out.push(polyline[0]);
    for seg in polyline.windows(2) {
        let a = seg[0];
        let b = seg[1];
        let len = a.distance(b);
        if len < 0.1 {
            continue;
        }
        total_len += len;
        let sub = (len / step.max(4.0)).ceil().max(1.0) as usize;
        for k in 1..=sub {
            out.push(a.lerp(b, k as f32 / sub as f32));
        }
    }
    (out, total_len)
}

/// Extracts contiguous passable dry sub-segments along `polyline`, discarding spans submerged
/// inside water or blocked by buildings/obstacles. Returns `(spans, dry_ratio)`.
pub fn extract_passable_spans(
    polyline: &[Vec2],
    active_res: &ResolvedSectorLine,
    nav: &NavGrid,
    unit_r: f32,
    is_hostile: &impl Fn(Vec2) -> bool,
) -> (Vec<PassableSpan>, f32) {
    let (samples, total_len) = discretize_polyline(polyline, 16.0);
    if samples.is_empty() {
        return (Vec::new(), 0.0);
    }

    let req_clear = unit_r + 2.0;
    let mut raw_spans: Vec<PassableSpan> = Vec::new();
    let mut cur_pts: Vec<Vec2> = Vec::new();
    let mut cur_norms: Vec<Vec2> = Vec::new();

    for p in samples {
        let ok = nav.exact_clearance(p) >= req_clear && !is_hostile(p);
        if ok {
            cur_pts.push(p);
            cur_norms.push(active_res.nearest_normal(p));
        } else if !cur_pts.is_empty() {
            raw_spans.push(PassableSpan::from_samples(
                std::mem::take(&mut cur_pts),
                std::mem::take(&mut cur_norms),
            ));
        }
    }
    if !cur_pts.is_empty() {
        raw_spans.push(PassableSpan::from_samples(cur_pts, cur_norms));
    }

    // Prefer spans wide enough to hold at least one unit; keep slivers only if nothing wider exists
    let min_span_len = unit_r * 1.1;
    let has_wide = raw_spans.iter().any(|s| s.length >= min_span_len);
    let spans: Vec<PassableSpan> = if has_wide {
        raw_spans
            .into_iter()
            .filter(|s| s.length >= min_span_len)
            .collect()
    } else {
        raw_spans
    };

    let dry_len: f32 = spans.iter().map(|s| s.length).sum();
    let dry_ratio = if total_len > 1.0 {
        (dry_len / total_len).clamp(0.0, 1.0)
    } else if !spans.is_empty() {
        1.0
    } else {
        0.0
    };
    (spans, dry_ratio)
}

/// Fallback when most of a drawn line (`dry_ratio < 0.40`) is submerged in a lake or blocked:
/// marches obstructed samples backward along `-normal` (friendly side, preferring `active_cells`
/// and relaxing past the sector edge if the lake spans the entire friendly half of the sector)
/// onto the nearest dry shoreline contour, smoothing micro-staircases.
#[allow(clippy::too_many_arguments)]
pub fn extract_shoreline_pullback_spans(
    polyline: &[Vec2],
    active_res: &ResolvedSectorLine,
    active_cells: &[(usize, usize)],
    nav: &NavGrid,
    unit_r: f32,
    is_hostile: &impl Fn(Vec2) -> bool,
    margin: f32,
    cfg: &GameConfig,
) -> Vec<PassableSpan> {
    let (samples, _) = discretize_polyline(polyline, 16.0);
    if samples.is_empty() {
        return Vec::new();
    }

    let req_clear = unit_r + 2.0;
    let step_back = 16.0_f32;

    let run_pass = |restrict_to_cells: bool, max_pullback: f32| -> Vec<PassableSpan> {
        let mut spans: Vec<PassableSpan> = Vec::new();
        let mut cur_pts: Vec<Vec2> = Vec::new();
        let mut cur_norms: Vec<Vec2> = Vec::new();

        for &p in &samples {
            let n = active_res.nearest_normal(p);
            let found = if nav.exact_clearance(p) >= req_clear && !is_hostile(p) {
                Some(p)
            } else {
                let mut d = step_back;
                let mut hit = None;
                while d <= max_pullback {
                    let q = clamp_to_map(p - n * d, cfg, margin);
                    let cell_ok = !restrict_to_cells
                        || active_cells.is_empty()
                        || active_cells.contains(&sector_cell_for_pos(q, cfg));
                    if cell_ok && nav.exact_clearance(q) >= req_clear && !is_hostile(q) {
                        hit = Some(q);
                        break;
                    }
                    d += step_back;
                }
                hit
            };

            if let Some(pt) = found {
                // Break into a new span if shoreline jumps discontinuously across a deep cove
                if let Some(&prev) = cur_pts.last()
                    && prev.distance_squared(pt) > 72.0 * 72.0
                {
                    spans.push(PassableSpan::from_samples(
                        std::mem::take(&mut cur_pts),
                        std::mem::take(&mut cur_norms),
                    ));
                }
                cur_pts.push(pt);
                cur_norms.push(n);
            } else if !cur_pts.is_empty() {
                spans.push(PassableSpan::from_samples(
                    std::mem::take(&mut cur_pts),
                    std::mem::take(&mut cur_norms),
                ));
            }
        }
        if !cur_pts.is_empty() {
            spans.push(PassableSpan::from_samples(cur_pts, cur_norms));
        }

        // Gentle 1-pass Laplacian smooth on interior shoreline vertices (only when smoothed point stays dry)
        for span in &mut spans {
            if span.points.len() >= 3 {
                let orig = span.points.clone();
                for i in 1..(orig.len() - 1) {
                    let cand = (orig[i - 1] + orig[i] * 2.0 + orig[i + 1]) * 0.25;
                    if nav.exact_clearance(cand) >= req_clear && !is_hostile(cand) {
                        span.points[i] = cand;
                    }
                }
                let mut len = 0.0_f32;
                for seg in span.points.windows(2) {
                    len += seg[0].distance(seg[1]);
                }
                span.length = len;
            }
        }
        spans
    };

    let in_sector_spans = run_pass(true, 176.0);
    let in_sector_len: f32 = in_sector_spans.iter().map(|s| s.length).sum();
    if in_sector_len >= 48.0 {
        return in_sector_spans;
    }

    // Lake floods the entire friendly half of the sector -> allow pulling back onto the dry
    // friendly shore just behind the sector edge so units spread cleanly instead of jamming
    // into a single cove pixel.
    let relaxed = run_pass(false, 280.0);
    let relaxed_len: f32 = relaxed.iter().map(|s| s.length).sum();
    if relaxed_len > in_sector_len + 16.0 {
        relaxed
    } else {
        in_sector_spans
    }
}

/// Returns `(closest_point, distance)` from `p` to the nearest segment across `spans`.
pub fn nearest_point_on_spans(p: Vec2, spans: &[PassableSpan]) -> Option<(Vec2, f32)> {
    let mut best_sq = f32::MAX;
    let mut best_pt = None;
    for span in spans {
        if span.points.len() == 1 {
            let d_sq = p.distance_squared(span.points[0]);
            if d_sq < best_sq {
                best_sq = d_sq;
                best_pt = Some(span.points[0]);
            }
            continue;
        }
        for seg in span.points.windows(2) {
            let a = seg[0];
            let b = seg[1];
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
                best_pt = Some(closest);
            }
        }
    }
    best_pt.map(|pt| (pt, best_sq.sqrt()))
}

/// Returns `true` if any point strictly between `a` and `b` falls within impassable terrain
/// (deep water or cliff face) clearance.
fn segment_crosses_water(a: Vec2, b: Vec2, nav: &NavGrid, unit_r: f32) -> bool {
    if nav.impassable_terrain_tile_count() == 0 {
        return false;
    }
    let dist = a.distance(b);
    if dist < 4.0 {
        return false;
    }
    let req_clear = unit_r + 2.0;
    let steps = (dist / 16.0).ceil().clamp(2.0, 64.0) as usize;
    for s in 1..steps {
        let p = a.lerp(b, s as f32 / steps as f32);
        if nav.terrain_clearance(p, 1) < req_clear {
            return true;
        }
    }
    false
}

/// Ensures a battle group's formation spans never split across opposite sides of a river or
/// dividing water barrier. Consecutive spans separated by water that cannot be bypassed locally
/// on the friendly side (without crossing `is_hostile` or detouring to a distant crossing) are
/// placed in separate bank clusters, and only ONE bank cluster is retained — strictly preferring
/// the reachable near/friendly side of the river relative to `approach_origin`.
pub fn filter_spans_to_single_river_bank(
    spans: Vec<PassableSpan>,
    approach_origin: Option<Vec2>,
    nav: &NavGrid,
    unit_r: f32,
    is_hostile: &impl Fn(Vec2) -> bool,
) -> Vec<PassableSpan> {
    if spans.len() <= 1 || nav.impassable_terrain_tile_count() == 0 {
        return spans;
    }

    let mut clusters: Vec<Vec<usize>> = vec![vec![0]];
    for i in 1..spans.len() {
        let end_a = *spans[i - 1].points.last().unwrap();
        let start_b = spans[i].points[0];
        let split_by_river = segment_crosses_water(end_a, start_b, nav, unit_r)
            && !nav.can_locally_bypass_obstacle(end_a, start_b, unit_r, 18, 650.0, is_hostile);
        if split_by_river {
            clusters.push(vec![i]);
        } else {
            clusters.last_mut().unwrap().push(i);
        }
    }
    if clusters.len() <= 1 {
        return spans;
    }

    struct ClusterEval {
        indices: Vec<usize>,
        total_len: f32,
        path_dist: Option<f32>,
    }

    let evals: Vec<ClusterEval> = clusters
        .into_iter()
        .map(|indices| {
            let total_len: f32 = indices.iter().map(|&idx| spans[idx].length).sum();
            let rep = indices
                .iter()
                .map(|&idx| &spans[idx])
                .max_by(|a, b| a.length.total_cmp(&b.length))
                .map(|s| s.sample_at(s.length * 0.5).0)
                .unwrap_or(Vec2::ZERO);
            let path_dist = approach_origin
                .and_then(|orig| nav.friendly_path_distance(orig, rep, unit_r, is_hostile));
            ClusterEval {
                indices,
                total_len,
                path_dist,
            }
        })
        .collect();

    let any_reachable = evals.iter().any(|e| e.path_dist.is_some());
    let any_wide_reachable = evals
        .iter()
        .any(|e| e.path_dist.is_some() && e.total_len >= 80.0);

    let best_idx = if any_reachable {
        evals
            .iter()
            .enumerate()
            .filter(|(_, e)| e.path_dist.is_some() && (!any_wide_reachable || e.total_len >= 60.0))
            .min_by(|(_, a), (_, b)| {
                let da = a.path_dist.unwrap_or(f32::MAX);
                let db = b.path_dist.unwrap_or(f32::MAX);
                if (da - db).abs() <= 160.0 {
                    b.total_len.total_cmp(&a.total_len)
                } else {
                    da.total_cmp(&db)
                }
            })
            .map(|(i, _)| i)
            .unwrap_or(0)
    } else {
        evals
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.total_len.total_cmp(&b.total_len))
            .map(|(i, _)| i)
            .unwrap_or(0)
    };

    let keep = &evals[best_idx].indices;
    spans
        .into_iter()
        .enumerate()
        .filter(|(i, _)| keep.contains(i))
        .map(|(_, s)| s)
        .collect()
}

/// Filters `spans` (such as Heavy Combat or Artillery support lines) to only those lying on the
/// same side of any river/water barrier as `anchor` (the BG's Light Combat bank). Returns an
/// empty `Vec` if all candidate spans ended up on the opposite side of a river from `anchor`.
pub fn filter_spans_to_anchor_bank(
    spans: Vec<PassableSpan>,
    anchor: Vec2,
    nav: &NavGrid,
    unit_r: f32,
    is_hostile: &impl Fn(Vec2) -> bool,
) -> Vec<PassableSpan> {
    if spans.is_empty() || nav.impassable_terrain_tile_count() == 0 {
        return spans;
    }
    spans
        .into_iter()
        .filter(|s| {
            let mid = s.sample_at(s.length * 0.5).0;
            !segment_crosses_water(anchor, mid, nav, unit_r)
                || nav.can_locally_bypass_obstacle(anchor, mid, unit_r, 18, 650.0, is_hostile)
        })
        .collect()
}

/// When a Hold line's dry centerline sits perched on the far bank of a river with impassable water
/// immediately behind it along `-normal` (leaving no room for rear ranks, Heavies, or Artillery on
/// the same bank), pulls the formation across that river onto the dry near/friendly shoreline so
/// Lights, Heavies, and Artillery form up coherently on the near bank facing across the river.
#[allow(clippy::too_many_arguments)]
fn extract_near_bank_pullback_spans(
    polyline: &[Vec2],
    active_res: &ResolvedSectorLine,
    nav: &NavGrid,
    unit_r: f32,
    is_hostile: &impl Fn(Vec2) -> bool,
    margin: f32,
    cfg: &GameConfig,
) -> Vec<PassableSpan> {
    extract_near_bank_pullback_spans_with_range(
        polyline, active_res, nav, unit_r, is_hostile, margin, cfg, 340.0, 96.0,
    )
}

#[allow(clippy::too_many_arguments)]
fn extract_near_bank_pullback_spans_with_range(
    polyline: &[Vec2],
    active_res: &ResolvedSectorLine,
    nav: &NavGrid,
    unit_r: f32,
    is_hostile: &impl Fn(Vec2) -> bool,
    margin: f32,
    cfg: &GameConfig,
    max_pullback: f32,
    max_barrier_search: f32,
) -> Vec<PassableSpan> {
    let (samples, _) = discretize_polyline(polyline, 16.0);
    if samples.is_empty() {
        return Vec::new();
    }
    let req_clear = unit_r + 2.0;
    let step_back = 16.0_f32;
    let mut spans: Vec<PassableSpan> = Vec::new();
    let mut cur_pts: Vec<Vec2> = Vec::new();
    let mut cur_norms: Vec<Vec2> = Vec::new();

    for &p in &samples {
        let n = active_res.nearest_normal(p);
        // Step back along `-n`: first verify we encounter water/cliff within `0..=max_barrier_search`,
        // then keep stepping past the barrier until hitting dry, non-hostile ground on the near side.
        let mut saw_water = nav.terrain_clearance(p, 1) < req_clear;
        let mut d = step_back;
        let mut hit = None;
        while d <= max_pullback {
            let q = clamp_to_map(p - n * d, cfg, margin);
            let wc = nav.terrain_clearance(q, 1);
            if wc < req_clear {
                saw_water = true;
            } else if saw_water && nav.exact_clearance(q) >= req_clear && !is_hostile(q) {
                hit = Some(q);
                break;
            }
            if !saw_water && d > max_barrier_search {
                break;
            }
            d += step_back;
        }
        // If this segment of the line had no river behind it, accept a dry point at `p` only if
        // we didn't already jump across water; otherwise start a fresh span.
        if hit.is_none() && !saw_water && nav.exact_clearance(p) >= req_clear && !is_hostile(p) {
            hit = Some(p);
        }

        if let Some(pt) = hit {
            if let Some(&prev) = cur_pts.last()
                && (prev.distance_squared(pt) > 72.0 * 72.0
                    || segment_crosses_water(prev, pt, nav, unit_r))
            {
                spans.push(PassableSpan::from_samples(
                    std::mem::take(&mut cur_pts),
                    std::mem::take(&mut cur_norms),
                ));
            }
            cur_pts.push(pt);
            cur_norms.push(n);
        } else if !cur_pts.is_empty() {
            spans.push(PassableSpan::from_samples(
                std::mem::take(&mut cur_pts),
                std::mem::take(&mut cur_norms),
            ));
        }
    }
    if !cur_pts.is_empty() {
        spans.push(PassableSpan::from_samples(cur_pts, cur_norms));
    }

    for span in &mut spans {
        if span.points.len() >= 3 {
            let orig = span.points.clone();
            for i in 1..(orig.len() - 1) {
                let cand = (orig[i - 1] + orig[i] * 2.0 + orig[i + 1]) * 0.25;
                if nav.exact_clearance(cand) >= req_clear && !is_hostile(cand) {
                    span.points[i] = cand;
                }
            }
            let mut len = 0.0_f32;
            for seg in span.points.windows(2) {
                len += seg[0].distance(seg[1]);
            }
            span.length = len;
        }
    }
    spans
}

/// Returns the fraction of sampled points along `spans` that have impassable water directly
/// behind them along `-normal` within `24..=96px` (blocking rear ranks, Heavies, and Artillery).
fn rear_river_backed_fraction(spans: &[PassableSpan], nav: &NavGrid, unit_r: f32) -> f32 {
    if spans.is_empty() || nav.impassable_terrain_tile_count() == 0 {
        return 0.0;
    }
    let req_clear = unit_r + 2.0;
    let mut blocked = 0usize;
    let mut total = 0usize;
    for span in spans {
        let steps = (span.length / 24.0).ceil().clamp(1.0, 24.0) as usize;
        for k in 0..=steps {
            let d = (k as f32 / steps as f32) * span.length;
            let (p, n) = span.sample_at(d);
            total += 1;
            if [32.0_f32, 60.0, 88.0]
                .iter()
                .any(|&off| nav.terrain_clearance(p - n * off, 1) < req_clear)
            {
                blocked += 1;
            }
        }
    }
    if total == 0 {
        0.0
    } else {
        blocked as f32 / total as f32
    }
}

/// Resolves the effective passable spans for a battle group's polyline:
/// - If `>= 40%` of the drawn line is passable dry ground, trims out submerged/blocked segments
///   so all units distribute cleanly across the dry frontage (no shoreline clumping).
/// - If `< 40%` of the drawn line is dry (mostly submerged), pulls obstructed samples back onto
///   the dry friendly shoreline inside `active_cells` whenever that recovers wider frontage.
/// - Never splits a formation across opposite sides of a river or dividing water barrier: keeps
///   only the single reachable near-bank side relative to `approach_origin`.
/// - If a river-spanning sector's dry centerline sits perched on the far bank with water directly
///   at its back (preventing rear ranks, Heavies, and Artillery from deploying on the same bank),
///   pulls the whole formation onto the dry near/friendly riverbank instead.
///
/// Returns `(spans, used_shoreline_pullback)`.
#[allow(clippy::too_many_arguments)]
pub fn resolve_effective_spans(
    polyline: &[Vec2],
    active_res: &ResolvedSectorLine,
    active_cells: &[(usize, usize)],
    approach_origin: Option<Vec2>,
    nav: &NavGrid,
    unit_r: f32,
    is_hostile: &impl Fn(Vec2) -> bool,
    margin: f32,
    cfg: &GameConfig,
) -> (Vec<PassableSpan>, bool) {
    let (raw_direct_spans, dry_ratio) =
        extract_passable_spans(polyline, active_res, nav, unit_r, is_hostile);
    let direct_spans = filter_spans_to_single_river_bank(
        raw_direct_spans,
        approach_origin,
        nav,
        unit_r,
        is_hostile,
    );
    if dry_ratio >= 0.40 && !direct_spans.is_empty() {
        // Check if `direct_spans` sits perched on the far edge of a river with water directly
        // behind it along `-normal`, while `approach_origin` approaches from the near bank.
        if let Some(orig) = approach_origin
            && rear_river_backed_fraction(&direct_spans, nav, unit_r) >= 0.50
        {
            let near_raw = extract_near_bank_pullback_spans(
                polyline, active_res, nav, unit_r, is_hostile, margin, cfg,
            );
            let near_spans =
                filter_spans_to_single_river_bank(near_raw, Some(orig), nav, unit_r, is_hostile);
            let direct_len: f32 = direct_spans.iter().map(|s| s.length).sum();
            let near_len: f32 = near_spans.iter().map(|s| s.length).sum();
            if near_len >= 96.0_f32.min(direct_len * 0.55) {
                let direct_mid = direct_spans
                    .iter()
                    .max_by(|a, b| a.length.total_cmp(&b.length))
                    .map(|s| s.sample_at(s.length * 0.5).0)
                    .unwrap_or(Vec2::ZERO);
                let near_mid = near_spans
                    .iter()
                    .max_by(|a, b| a.length.total_cmp(&b.length))
                    .map(|s| s.sample_at(s.length * 0.5).0)
                    .unwrap_or(Vec2::ZERO);
                let separated_by_river = segment_crosses_water(direct_mid, near_mid, nav, unit_r)
                    && !nav.can_locally_bypass_obstacle(
                        direct_mid, near_mid, unit_r, 18, 650.0, is_hostile,
                    );
                if separated_by_river {
                    let near_dist = nav.friendly_path_distance(orig, near_mid, unit_r, is_hostile);
                    let direct_dist =
                        nav.friendly_path_distance(orig, direct_mid, unit_r, is_hostile);
                    let near_is_closer_bank = match (near_dist, direct_dist) {
                        (Some(_), None) => true,
                        (Some(nd), Some(dd)) => nd + 60.0 < dd,
                        _ => false,
                    };
                    if near_is_closer_bank {
                        return (near_spans, true);
                    }
                }
            }
        }
        // Also check if `direct_spans` sits perched on a plateau whose only ramp lies on the
        // hostile side of the Hold line (`is_hostile`), making `direct_spans` completely
        // unreachable from `approach_origin` without crossing the line. Pull back past the
        // intervening cliff wall onto the reachable friendly side so units form up cleanly
        // instead of stalling against the cliff base with `unreachable = true`.
        if let Some(orig) = approach_origin
            && nav.impassable_terrain_tile_count() > 0
        {
            let direct_mid = direct_spans
                .iter()
                .max_by(|a, b| a.length.total_cmp(&b.length))
                .map(|s| s.sample_at(s.length * 0.5).0)
                .unwrap_or(Vec2::ZERO);
            if nav
                .friendly_path_distance(orig, direct_mid, unit_r, is_hostile)
                .is_none()
            {
                let near_raw = extract_near_bank_pullback_spans_with_range(
                    polyline, active_res, nav, unit_r, is_hostile, margin, cfg, 680.0, 520.0,
                );
                let near_spans = filter_spans_to_single_river_bank(
                    near_raw,
                    Some(orig),
                    nav,
                    unit_r,
                    is_hostile,
                );
                let near_len: f32 = near_spans.iter().map(|s| s.length).sum();
                if near_len >= 64.0 {
                    let near_mid = near_spans
                        .iter()
                        .max_by(|a, b| a.length.total_cmp(&b.length))
                        .map(|s| s.sample_at(s.length * 0.5).0)
                        .unwrap_or(Vec2::ZERO);
                    if nav
                        .friendly_path_distance(orig, near_mid, unit_r, is_hostile)
                        .is_some()
                    {
                        return (near_spans, true);
                    }
                }
            }
        }
        return (direct_spans, false);
    }
    let raw_pullback_spans = extract_shoreline_pullback_spans(
        polyline,
        active_res,
        active_cells,
        nav,
        unit_r,
        is_hostile,
        margin,
        cfg,
    );
    let pullback_spans = filter_spans_to_single_river_bank(
        raw_pullback_spans,
        approach_origin,
        nav,
        unit_r,
        is_hostile,
    );
    let direct_len: f32 = direct_spans.iter().map(|s| s.length).sum();
    let pull_len: f32 = pullback_spans.iter().map(|s| s.length).sum();
    if pull_len > direct_len + 24.0 || (direct_spans.is_empty() && !pullback_spans.is_empty()) {
        (pullback_spans, true)
    } else {
        (direct_spans, false)
    }
}

/// Shifts every vertex of `spans` along its enemy-facing normal by `offset` (negative = behind
/// toward friendly side), re-extracting passable dry spans for Heavy Combat / Artillery behind a
/// pulled-back shoreline contour.
pub fn offset_passable_spans(
    spans: &[PassableSpan],
    offset: f32,
    nav: &NavGrid,
    unit_r: f32,
    is_hostile: &impl Fn(Vec2) -> bool,
    margin: f32,
    cfg: &GameConfig,
) -> Vec<PassableSpan> {
    let req_clear = unit_r + 2.0;
    let mut out = Vec::new();
    for span in spans {
        let mut cur_pts = Vec::new();
        let mut cur_norms = Vec::new();
        for (&p, &n) in span.points.iter().zip(&span.normals) {
            let shifted = clamp_to_map(p + n * offset, cfg, margin);
            if nav.exact_clearance(shifted) >= req_clear && !is_hostile(shifted) {
                cur_pts.push(shifted);
                cur_norms.push(n);
            } else if !cur_pts.is_empty() {
                out.push(PassableSpan::from_samples(
                    std::mem::take(&mut cur_pts),
                    std::mem::take(&mut cur_norms),
                ));
            }
        }
        if !cur_pts.is_empty() {
            out.push(PassableSpan::from_samples(cur_pts, cur_norms));
        }
    }
    out
}

/// Allocates `total` units proportionally across `spans` by arc length using the Largest Remainder
/// method so `sum == total` and every dry segment receives its fair share.
fn allocate_counts_across_spans(spans: &[PassableSpan], total: usize) -> Vec<usize> {
    if spans.is_empty() || total == 0 {
        return vec![0; spans.len()];
    }
    let total_len: f32 = spans.iter().map(|s| s.length).sum();
    if total_len <= 0.01 {
        let mut counts = vec![0; spans.len()];
        for i in 0..total {
            counts[i % spans.len()] += 1;
        }
        return counts;
    }

    let mut counts = vec![0usize; spans.len()];
    let mut remainders: Vec<(usize, f32)> = Vec::with_capacity(spans.len());
    let mut assigned = 0usize;
    for (i, s) in spans.iter().enumerate() {
        let exact = (s.length / total_len) * total as f32;
        let base = exact.floor() as usize;
        counts[i] = base;
        assigned += base;
        remainders.push((i, exact - base as f32));
    }
    remainders.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for &(idx, _) in remainders.iter().take(total.saturating_sub(assigned)) {
        counts[idx] += 1;
    }
    counts
}

/// Samples non-overlapping slots across `spans`, spilling excess units into staggered rear rank(s)
/// (`rank_spacing` behind along `-normal`) whenever `allow_multi_rank` is true and `total_count`
/// exceeds single-rank comfortable spacing (`3.4 * unit_r`).
/// When multiple ranks are needed, units are balanced across ranks (front ranks taking any
/// remainder) so Rank 0 is never jammed shoulder-to-shoulder while Rank 1 holds a single straggler.
/// Computes evenly-spaced lateral parameters `t in (0.0, 1.0)` for `count` units in a backline
/// formation row, staggering them laterally off the columns occupied by the immediately preceding
/// row (`avoid_prev`) and second preceding row (`avoid_prev2`) so Artillery, Heavy, IFV, and
/// Commander units do not line up directly behind one another.
pub fn compute_staggered_row_ts(
    count: usize,
    avoid_prev: &[f32],
    avoid_prev2: &[f32],
    default_shift: f32,
) -> Vec<f32> {
    if count == 0 {
        return Vec::new();
    }
    if count == 1 {
        if avoid_prev.is_empty() && avoid_prev2.is_empty() {
            return vec![(0.50 + default_shift).clamp(0.22, 0.78)];
        }
        let mut best_t = (0.50 + default_shift).clamp(0.22, 0.78);
        let mut best_score = f32::NEG_INFINITY;
        for step in 0..=28 {
            let t = 0.22 + step as f32 * 0.02;
            let d_prev = avoid_prev
                .iter()
                .map(|&a| (t - a).abs())
                .fold(0.25_f32, f32::min);
            let d_prev2 = avoid_prev2
                .iter()
                .map(|&a| (t - a).abs())
                .fold(0.25_f32, f32::min);
            let score = d_prev.min(0.18) * 5.0 + d_prev2.min(0.14) * 1.8
                - (t - (0.50 + default_shift)).abs() * 0.75;
            if score > best_score {
                best_score = score;
                best_t = t;
            }
        }
        return vec![best_t];
    }

    if avoid_prev.is_empty() && avoid_prev2.is_empty() {
        let span_frac = 0.90_f32;
        return (0..count)
            .map(|k| {
                (0.5 + ((k as f32 + 0.5) / count as f32 - 0.5) * span_frac + default_shift)
                    .clamp(0.05, 0.95)
            })
            .collect();
    }

    let mut best_ts: Vec<f32> = (0..count)
        .map(|k| (k as f32 + 0.5) / count as f32)
        .collect();
    let mut best_score = f32::NEG_INFINITY;
    let span_fracs = [0.76_f32, 0.84, 0.92, 1.00];
    let mut cand: Vec<f32> = Vec::with_capacity(count);

    for &span_frac in &span_fracs {
        for s_idx in -6..=6 {
            let shift = s_idx as f32 * 0.02;
            cand.clear();
            let mut valid = true;
            for k in 0..count {
                let t = 0.5 + ((k as f32 + 0.5) / count as f32 - 0.5) * span_frac + shift;
                if !(0.04..=0.96).contains(&t) {
                    valid = false;
                    break;
                }
                cand.push(t);
            }
            if !valid {
                continue;
            }
            let mut min_prev = 0.25_f32;
            let mut sum_prev = 0.0_f32;
            let mut min_prev2 = 0.25_f32;
            for &t in &cand {
                let dp = avoid_prev
                    .iter()
                    .map(|&a| (t - a).abs())
                    .fold(0.25_f32, f32::min);
                let dp2 = avoid_prev2
                    .iter()
                    .map(|&a| (t - a).abs())
                    .fold(0.25_f32, f32::min);
                min_prev = min_prev.min(dp);
                sum_prev += dp.min(0.16);
                min_prev2 = min_prev2.min(dp2);
            }
            let avg_prev = sum_prev / count as f32;
            let score = min_prev.min(0.16) * 5.5
                + avg_prev * 2.2
                + min_prev2.min(0.14) * 1.6
                + span_frac * 0.10
                - (shift - default_shift).abs() * 0.25;
            if score > best_score {
                best_score = score;
                best_ts.clear();
                best_ts.extend_from_slice(&cand);
            }
        }
    }

    best_ts
}

/// Returns a `Vec` of ranks (`ranks[0]` = front rank, `ranks[1]` = staggered 2nd rank, etc.),
/// each item being `(world_slot_pos, unit_enemy_normal)`.
#[allow(clippy::too_many_arguments)]
pub fn sample_ranked_slots_from_spans(
    spans: &[PassableSpan],
    total_count: usize,
    unit_r: f32,
    rank_spacing: f32,
    allow_multi_rank: bool,
    nav: &NavGrid,
    is_hostile: &impl Fn(Vec2) -> bool,
    margin: f32,
    cfg: &GameConfig,
) -> Vec<Vec<(Vec2, Vec2)>> {
    sample_ranked_slots_from_spans_staggered(
        spans,
        total_count,
        unit_r,
        rank_spacing,
        allow_multi_rank,
        &[],
        &[],
        0.0,
        nav,
        is_hostile,
        margin,
        cfg,
    )
}

/// Like `sample_ranked_slots_from_spans`, but staggers lateral slot positions away from
/// `avoid_prev` and `avoid_prev2` (normalized `0..1` fractions along the total span length) so
/// backline rows do not line up in the same columns.
#[allow(clippy::too_many_arguments)]
pub fn sample_ranked_slots_from_spans_staggered(
    spans: &[PassableSpan],
    total_count: usize,
    unit_r: f32,
    rank_spacing: f32,
    allow_multi_rank: bool,
    avoid_prev: &[f32],
    avoid_prev2: &[f32],
    default_shift: f32,
    nav: &NavGrid,
    is_hostile: &impl Fn(Vec2) -> bool,
    margin: f32,
    cfg: &GameConfig,
) -> Vec<Vec<(Vec2, Vec2)>> {
    if total_count == 0 || spans.is_empty() {
        return Vec::new();
    }

    let total_len: f32 = spans.iter().map(|s| s.length).sum();
    // Leave comfortable maneuvering & visual-ring clearance between adjacent units in a rank
    // (for Light Combat r=11, 3.4 * r = 37.4u -> ~10 per 1-sector row, well above 23u collision
    // and 24u slot_occupied radii).
    let min_along_spacing = unit_r * 3.4;
    let rank_cap = ((total_len / min_along_spacing).floor() as usize).max(1);

    let rank_sizes: Vec<usize> = if !allow_multi_rank || total_count <= rank_cap {
        vec![total_count]
    } else {
        let num_ranks = total_count.div_ceil(rank_cap).clamp(2, 5);
        let base = total_count / num_ranks;
        let rem = total_count % num_ranks;
        (0..num_ranks)
            .map(|r_idx| base + usize::from(r_idx < rem))
            .filter(|&c| c > 0)
            .collect()
    };

    let use_stagger = !avoid_prev.is_empty() || !avoid_prev2.is_empty() || default_shift != 0.0;
    let min_sep_sq = (unit_r * 2.0 + 3.0).powi(2);
    let mut chosen_all: Vec<Vec2> = Vec::with_capacity(total_count);
    let mut ranks: Vec<Vec<(Vec2, Vec2)>> = Vec::with_capacity(rank_sizes.len());

    for (r_idx, r_count) in rank_sizes.into_iter().enumerate() {
        let back_offset = r_idx as f32 * rank_spacing;
        let span_counts = allocate_counts_across_spans(spans, r_count);
        let mut rank_slots: Vec<(Vec2, Vec2)> = Vec::with_capacity(r_count);

        let mut acc_len = 0.0_f32;
        for (span, &sc) in spans.iter().zip(&span_counts) {
            let span_ts: Option<Vec<f32>> = if use_stagger && sc > 0 && total_len > 1e-3 {
                let s0 = acc_len / total_len;
                let s_w = (span.length / total_len).max(1e-4);
                let map_local = |src: &[f32]| -> Vec<f32> {
                    src.iter()
                        .map(|&gt| (gt - s0) / s_w)
                        .filter(|&lt| (-0.15..=1.15).contains(&lt))
                        .collect()
                };
                let local_prev = map_local(avoid_prev);
                let local_prev2 = map_local(avoid_prev2);
                let shift = if r_idx % 2 == 1 {
                    -default_shift
                } else {
                    default_shift
                };
                Some(compute_staggered_row_ts(
                    sc,
                    &local_prev,
                    &local_prev2,
                    shift,
                ))
            } else {
                None
            };
            acc_len += span.length;

            for k in 0..sc {
                let t = if let Some(ref ts) = span_ts {
                    ts[k]
                } else if r_idx % 2 == 1 && sc >= 2 {
                    (k as f32 + 0.75) / (sc as f32 + 0.5)
                } else {
                    (k as f32 + 0.5) / sc as f32
                };
                let (p, n) = span.sample_at(t * span.length);
                let raw = clamp_to_map(p - n * back_offset, cfg, margin);
                let raw_in_water =
                    nav.water_tile_count > 0 && nav.water_clearance(raw, 1) < unit_r + 1.5;
                let prefer_pt = if raw_in_water { p } else { raw - n * 45.0 };
                let clear =
                    nav.nearest_clear_point_filtered(raw, unit_r, Some(prefer_pt), &|cand| {
                        is_hostile(cand)
                            || !nav.is_ground_reachable(p, cand, unit_r)
                            || (raw_in_water && segment_crosses_water(p, cand, nav, unit_r))
                            || chosen_all
                                .iter()
                                .any(|&s| cand.distance_squared(s) < min_sep_sq)
                    });
                let pt = clamp_to_map(clear, cfg, margin);
                chosen_all.push(pt);
                rank_slots.push((pt, n));
            }
        }
        ranks.push(rank_slots);
    }

    ranks
}
