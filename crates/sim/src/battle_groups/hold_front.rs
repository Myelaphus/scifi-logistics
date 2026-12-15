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

    /// Returns the unit enemy-facing normal of the Hold segment closest to `pos`.
    pub fn nearest_normal(&self, pos: Vec2) -> Vec2 {
        let mut best_sq = f32::MAX;
        let mut best_n = if self.default_front_dir.length_squared() > 0.001 {
            self.default_front_dir.normalize()
        } else {
            Vec2::X
        };
        for &(a, b, n) in &self.segments {
            let closest = closest_point_on_segment(pos, a, b);
            let d_sq = pos.distance_squared(closest);
            if d_sq < best_sq {
                best_sq = d_sq;
                best_n = n;
            }
        }
        best_n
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

        // 1. Check segments whose span directly covers `pos` (orthogonal projection falls on the
        //    segment within a 2u corner tolerance). If ANY covering segment places `pos` on its
        //    friendly side (`sd <= HOLD_HOSTILE_MARGIN`), `pos` is behind a friendly Hold line
        //    and is friendly (handles L-corners, salients, and staggered echelons cleanly without
        //    Voronoi shadows).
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
                if sd < min_covering_sd {
                    min_covering_sd = sd;
                }
            }
        }
        if min_covering_sd.is_finite() {
            return min_covering_sd > HOLD_HOSTILE_MARGIN;
        }

        // 2. Off-endpoint / exterior corner fallback: evaluate nearest segment(s).
        let mut best_sq = f32::MAX;
        for &(a, b, _) in &self.segments {
            let closest = closest_point_on_segment(pos, a, b);
            let d_sq = pos.distance_squared(closest);
            if d_sq < best_sq {
                best_sq = d_sq;
            }
        }
        let best_d = best_sq.sqrt();

        let mut max_sd = f32::NEG_INFINITY;
        for &(a, b, n) in &self.segments {
            let closest = closest_point_on_segment(pos, a, b);
            if pos.distance(closest) <= best_d + 1.5 {
                if n.y.abs() > 0.5 && behind_hub_x {
                    continue;
                }
                let sd = (pos - closest).dot(n);
                if sd > max_sd {
                    max_sd = sd;
                }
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
