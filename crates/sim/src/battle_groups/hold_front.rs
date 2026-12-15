use bevy::prelude::*;

use crate::battle_groups::ResolvedSectorLine;

/// Hard hostile margin beyond any Hold line segment (just past a Light Combat drone's radius).
/// Keeps units from ever stepping out in front of any friendly Hold line into enemy fire.
pub const HOLD_HOSTILE_MARGIN: f32 = 16.0;

/// Unified faction-wide Hold front combining every friendly battle group's resolved Hold line.
/// Enforces a single non-crossing hostile boundary across all friendly battle groups and defines
/// the rear transit buffer so en-route units travel behind holding troops instead of through them.
#[derive(Clone, Debug)]
pub struct FactionHoldFront {
    /// Oriented Hold segments `(a, b, unit_enemy_normal)` across all battle groups of this faction.
    pub segments: Vec<(Vec2, Vec2, Vec2)>,
    pub default_front_dir: Vec2,
    pub min_x: f32,
    pub max_x: f32,
}

/// Depth of the local non-crossing wall immediately in front of a deeply recessed rear/staging
/// Hold line (`> 600u` behind the faction's forwardmost Hold line). Keeps rear units behind their
/// own line without casting an infinite hostile shadow across forward battle groups' corridors.
const DEEP_REAR_RECESS_THRESHOLD: f32 = 600.0;
const DEEP_REAR_GUARD_DEPTH: f32 = 220.0;

impl FactionHoldFront {
    pub fn from_resolved_lines(
        lines: &[ResolvedSectorLine],
        default_front_dir: Vec2,
    ) -> Option<Self> {
        let mut segments = Vec::new();
        let mut min_x = f32::MAX;
        let mut max_x = f32::MIN;
        for line in lines {
            for &p in &line.points {
                min_x = min_x.min(p.x);
                max_x = max_x.max(p.x);
            }
            for (seg, &n) in line.points.windows(2).zip(&line.segment_normals) {
                if seg[0].distance_squared(seg[1]) > 1.0 {
                    segments.push((seg[0], seg[1], n));
                }
            }
        }
        if segments.is_empty() {
            return None;
        }
        Some(Self {
            segments,
            default_front_dir,
            min_x,
            max_x,
        })
    }

    /// Returns the unit enemy-facing normal of the Hold segment(s) closest to `pos`.
    /// At 90-degree L-corners where two perpendicular segments tie at the corner vertex (within
    /// `1.5u`), returns their normalized vector sum (e.g. `(+0.707, -0.707)` in the SE quadrant)
    /// so every inward retreat direction has a consistent negative dot product.
    pub fn nearest_normal(&self, pos: Vec2) -> Vec2 {
        let fallback = if self.default_front_dir.length_squared() > 0.001 {
            self.default_front_dir.normalize()
        } else {
            Vec2::X
        };
        let mut best_sq = f32::MAX;
        for &(a, b, _) in &self.segments {
            let closest = closest_point_on_segment(pos, a, b);
            let d_sq = pos.distance_squared(closest);
            if d_sq < best_sq {
                best_sq = d_sq;
            }
        }
        if !best_sq.is_finite() {
            return fallback;
        }
        let max_d = best_sq.sqrt() + 1.5;
        let max_d_sq = max_d * max_d;
        let mut sum = Vec2::ZERO;
        let mut first_n = fallback;
        let mut found = false;
        for &(a, b, n) in &self.segments {
            let closest = closest_point_on_segment(pos, a, b);
            if pos.distance_squared(closest) <= max_d_sq {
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

    /// Returns `true` if stepping `cur -> nxt` into a forbidden cell is a valid backward retreat
    /// toward the friendly side:
    /// - When already inside forbidden space (`cur_forbidden`), permits any step not moving deeper
    ///   into hostile territory (`(nxt - cur).dot(nearest_normal(cur)) <= 0.1`).
    /// - When outside forbidden space (`!cur_forbidden`, e.g. approaching the far enemy-side face
    ///   of a bounded `DEEP_REAR_GUARD_DEPTH` slab from forward friendly territory), permits ONLY
    ///   strictly inward steps (`dir.dot(nearest_normal(nxt)) <= -0.35`) so returning units cross
    ///   back smoothly to their Hold line while units on the friendly side can never step outward
    ///   across the Hold line.
    #[inline]
    pub fn allows_retreat_step(&self, cur: Vec2, nxt: Vec2, cur_forbidden: bool) -> bool {
        let d = nxt - cur;
        if cur_forbidden {
            d.dot(self.nearest_normal(cur)) <= 0.1
        } else {
            let len = d.length();
            len > 0.001 && (d / len).dot(self.nearest_normal(nxt)) <= -0.35
        }
    }

    /// Returns `true` if `pos` lies strictly beyond ANY friendly Hold line segment on the hostile
    /// enemy side. Safely allows friendly approaches from the Hub side (`min_x` / `max_x`) and
    /// never lets a recessed echelon segment block friendly transit behind a forward segment.
    pub fn is_beyond(&self, pos: Vec2) -> bool {
        let east_front = self.default_front_dir.x >= 0.0;
        let has_reverse_vert = self
            .segments
            .iter()
            .any(|&(_, _, n)| if east_front { n.x < -0.5 } else { n.x > 0.5 });
        let past_far_x = !has_reverse_vert
            && if east_front {
                pos.x > self.max_x + 36.0
            } else {
                pos.x < self.min_x - 36.0
            };
        if past_far_x {
            return true;
        }

        let behind_hub_x = if east_front {
            pos.x < self.min_x - 36.0
        } else {
            pos.x > self.max_x + 36.0
        };

        let is_deep_rear_seg = |a: Vec2, b: Vec2, n: Vec2| -> bool {
            if n.x.abs() <= 0.5 {
                return false;
            }
            let seg_mid_x = (a.x + b.x) * 0.5;
            if east_front {
                n.x > 0.5 && (self.max_x - seg_mid_x) > DEEP_REAR_RECESS_THRESHOLD
            } else {
                n.x < -0.5 && (seg_mid_x - self.min_x) > DEEP_REAR_RECESS_THRESHOLD
            }
        };

        // 1. Check segments whose span directly covers `pos` (orthogonal projection falls on the
        //    segment within a 2u corner tolerance). If ANY covering segment places `pos` on its
        //    friendly side (`sd <= HOLD_HOSTILE_MARGIN`), `pos` is behind a friendly Hold line
        //    and is friendly (handles L-corners, salients, and staggered echelons cleanly without
        //    Voronoi shadows). Deeply recessed rear/staging lines only guard their immediate front
        //    (`<= DEEP_REAR_GUARD_DEPTH`) so they never shadow forward battle groups.
        let mut min_covering_sd = f32::INFINITY;
        for &(a, b, n) in &self.segments {
            if n.y.abs() > 0.5 && behind_hub_x {
                continue;
            }
            let ab = b - a;
            let len_sq = ab.length_squared();
            if len_sq <= 0.0001 {
                continue;
            }
            let len = len_sq.sqrt();
            let proj = (pos - a).dot(ab) / len;
            if proj >= -2.0 && proj <= len + 2.0 {
                let closest = a + ab * (proj / len).clamp(0.0, 1.0);
                let sd = (pos - closest).dot(n);
                if sd > DEEP_REAR_GUARD_DEPTH && is_deep_rear_seg(a, b, n) {
                    continue;
                }
                if sd < min_covering_sd {
                    min_covering_sd = sd;
                }
            }
        }
        if min_covering_sd.is_finite() {
            return min_covering_sd > HOLD_HOSTILE_MARGIN;
        }

        // 2. Off-endpoint / exterior corner fallback: evaluate nearest non-shadowed segment(s).
        //    A recessed vertical Hold segment (`seg_mid_x` strictly behind the faction's forwardmost
        //    same-facing Hold line `max_x` / `min_x`) still guards its own direct front via Step 1,
        //    but must NOT cast a hostile shadow past its vertical endpoints onto open ground (such as
        //    a river crossing) that lies strictly behind a more-forward friendly BG's Hold line!
        let is_recessed_vert = |a: Vec2, b: Vec2, n: Vec2| -> bool {
            if n.x.abs() <= 0.5 {
                return false;
            }
            let seg_mid_x = (a.x + b.x) * 0.5;
            if east_front {
                n.x > 0.5 && seg_mid_x < self.max_x - 40.0
            } else {
                n.x < -0.5 && seg_mid_x > self.min_x + 40.0
            }
        };
        let behind_forward_front = !has_reverse_vert
            && if east_front {
                pos.x <= self.max_x + HOLD_HOSTILE_MARGIN
            } else {
                pos.x >= self.min_x - HOLD_HOSTILE_MARGIN
            };

        let mut best_sq = f32::MAX;
        for &(a, b, n) in &self.segments {
            if n.y.abs() > 0.5 && behind_hub_x {
                continue;
            }
            if behind_forward_front && is_recessed_vert(a, b, n) {
                continue;
            }
            let closest = closest_point_on_segment(pos, a, b);
            let sd = (pos - closest).dot(n);
            if sd > DEEP_REAR_GUARD_DEPTH && is_deep_rear_seg(a, b, n) {
                continue;
            }
            let d_sq = pos.distance_squared(closest);
            if d_sq < best_sq {
                best_sq = d_sq;
            }
        }
        if !best_sq.is_finite() {
            return false;
        }
        let best_d = best_sq.sqrt();

        let mut max_sd = f32::NEG_INFINITY;
        for &(a, b, n) in &self.segments {
            if n.y.abs() > 0.5 && behind_hub_x {
                continue;
            }
            if behind_forward_front && is_recessed_vert(a, b, n) {
                continue;
            }
            let closest = closest_point_on_segment(pos, a, b);
            let sd = (pos - closest).dot(n);
            if sd > DEEP_REAR_GUARD_DEPTH && is_deep_rear_seg(a, b, n) {
                continue;
            }
            if pos.distance(closest) <= best_d + 1.5 && sd > max_sd {
                max_sd = sd;
            }
        }
        max_sd > HOLD_HOSTILE_MARGIN
    }

    /// Returns `true` if `pos` lies inside the frontline troop band (within `rear_clearance` behind
    /// any friendly Hold line segment) where en-route units should avoid transiting so they don't
    /// walk through enemy fire or collide with holding troops.
    pub fn is_in_frontline_transit_band(&self, pos: Vec2, rear_clearance: f32) -> bool {
        let east_front = self.default_front_dir.x >= 0.0;
        let behind_hub_x = if east_front {
            pos.x < self.min_x - 36.0
        } else {
            pos.x > self.max_x + 36.0
        };
        let max_dist_sq = (rear_clearance + 16.0).powi(2);

        for &(a, b, n) in &self.segments {
            if n.y.abs() > 0.5 && behind_hub_x {
                continue;
            }
            let closest = closest_point_on_segment(pos, a, b);
            let d_sq = pos.distance_squared(closest);
            if d_sq > max_dist_sq {
                continue;
            }
            let sd = (pos - closest).dot(n);
            if sd > -rear_clearance {
                return true;
            }
        }
        false
    }
}

#[inline]
fn closest_point_on_segment(p: Vec2, a: Vec2, b: Vec2) -> Vec2 {
    let ab = b - a;
    let len_sq = ab.length_squared();
    let t = if len_sq > 0.0001 {
        ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    a + ab * t
}
