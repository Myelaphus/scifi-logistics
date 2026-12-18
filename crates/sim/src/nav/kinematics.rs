use bevy::prelude::*;
use std::f32::consts::PI;

use crate::config::{DroneStats, GameConfig};
use crate::map::clamp_to_map;
use crate::nav::grid::NavGrid;
use crate::spatial::SpatialIndex;
use crate::types::{Faction, PropulsionKind, UnitKinematics};

/// Wraps an angle in radians into `(-PI, PI]`.
#[inline]
pub fn wrap_angle(mut a: f32) -> f32 {
    while a > PI {
        a -= std::f32::consts::TAU;
    }
    while a <= -PI {
        a += std::f32::consts::TAU;
    }
    a
}

/// Parameters controlling active unit-unit local avoidance for a moving ground drone.
#[derive(Clone, Copy)]
pub struct AvoidanceQuery<'a> {
    pub self_entity: Entity,
    pub pos: Vec2,
    pub body_radius: f32,
    pub mass: f32,
    pub desired_dir: Vec2,
    pub desired_speed: f32,
    pub goal: Vec2,
    /// Optional target drone to ignore during avoidance (e.g., carrier being boarded or unit being serviced).
    pub ignore_entity: Option<Entity>,
    /// Optional `(faction, group_id)` whose members are ignored (used by a column-anchoring
    /// Commander so its own tethered Artillery/Heavy ranks directly ahead don't stall it, while
    /// it still actively avoids other BGs, Supply drones, Workers, and Reserves).
    pub ignore_same_bg: Option<(Faction, u32)>,
    pub nav: &'a NavGrid,
    pub spatial: &'a SpatialIndex,
}

/// Computes an actively collision-avoiding steering direction and speed throttle `(dir, speed_scale)`
/// using predictive Time-to-Collision (velocity-obstacle style), personal-space separation,
/// mass-priority yielding (lighter drones yield cleanly around heavier/immovable drones), and
/// right-hand passing discipline.
pub fn compute_unit_avoidance(
    q: &AvoidanceQuery<'_>,
    is_forbidden: &impl Fn(Vec2) -> bool,
) -> (Vec2, f32) {
    let dir = q.desired_dir.normalize_or_zero();
    if dir.length_squared() < 0.001 || q.desired_speed <= 0.05 {
        return (dir, 1.0);
    }

    // Scale lookahead time inversely with speed (~95u spatial lookahead) so slower-turning heavy
    // vehicles start curving early while agile legged drones don't over-detour around distant peers.
    let lookahead_time = (95.0 / q.desired_speed.max(30.0)).clamp(1.35, 2.25);
    let search_r = (q.body_radius * 2.8 + q.desired_speed * lookahead_time).clamp(90.0, 210.0);
    let my_vel = dir * q.desired_speed;
    let right = Vec2::new(dir.y, -dir.x);
    let dist_to_goal = q.pos.distance(q.goal);

    let side_clear = |side_dir: Vec2, probe: f32| -> bool {
        let p = q.pos + side_dir * probe;
        !is_forbidden(p) && q.nav.exact_clearance(p) >= q.body_radius + 1.5
    };
    let probe_d = q.body_radius + 16.0;
    let right_ok = side_clear(right, probe_d);
    let left_ok = side_clear(-right, probe_d);

    let mut avoid_vec = Vec2::ZERO;
    let mut speed_scale = 1.0_f32;
    let mut active_threats = 0u32;
    let mut blocked_ahead_urg = 0.0_f32;
    let mut cluster_count = 0u32;
    let mut cluster_left_inner = f32::NEG_INFINITY;
    let mut cluster_right_inner = f32::INFINITY;
    let mut cluster_outer_left = f32::INFINITY;
    let mut cluster_outer_right = f32::NEG_INFINITY;

    q.spatial.for_each_drone_near(q.pos, search_r, |other| {
        if other.entity == q.self_entity
            || other.is_aerial
            || other.is_hub_building
            || q.ignore_entity == Some(other.entity)
            || (q.ignore_same_bg.is_some()
                && q.ignore_same_bg == other.bg_group_id.map(|gid| (other.faction, gid)))
        {
            return;
        }
        // If `other` is literally sitting on our exact boarding/docking target (e.g. an IFV or APC
        // we are walking directly to board, or a drone being serviced), don't steer away from it!
        if other.pos.distance_squared(q.goal) <= (other.radius + 10.0).powi(2) {
            return;
        }

        let rel_pos = other.pos - q.pos;
        let dist_sq = rel_pos.length_squared();
        let combined_r = q.body_radius + other.radius + 2.8;
        let max_consider = search_r + other.radius;
        if dist_sq > max_consider * max_consider {
            return;
        }
        let dist = dist_sq.sqrt();
        let to_other = if dist > 0.001 { rel_pos / dist } else { right };
        let ahead_dot = to_other.dot(dir);

        // Ignore drones clearly behind us unless already overlapping.
        if ahead_dot < -0.25 && dist > combined_r {
            return;
        }

        let rel_vel = my_vel - other.velocity;
        let closing_speed = to_other.dot(rel_vel);
        let same_heading = other.velocity.length_squared() > 9.0
            && other.velocity.normalize_or_zero().dot(dir) > 0.72;

        // Mass-hierarchy yield weight: lighter units yield most strongly around heavier/immovable
        // units; equal-mass units share avoidance smoothly; heavier units STILL actively steer
        // around stationary AND oncoming/crossing lighter units (workers, support drones, LCDs,
        // Commanders) whenever lateral passing room exists — mass hierarchy governs physical
        // collision pushing, not refusing to path around friendly units.
        let base_yield_w = if other.is_immovable || other.mass > q.mass + 0.05 {
            1.15_f32
        } else if (other.mass - q.mass).abs() <= 0.05 {
            0.80_f32
        } else if !same_heading && (right_ok || left_ok) {
            0.95_f32
        } else if same_heading {
            0.35_f32
        } else {
            0.30_f32
        };
        // Keep same-heading formation/column-mates flowing smoothly without wide sideways swerves
        // unless they are right on top of each other, while giving full early avoidance around
        // stationary, oncoming, or crossing traffic (workers, support drones, other BGs).
        let yield_w = if same_heading && dist > combined_r + 6.0 {
            base_yield_w * 0.45
        } else {
            base_yield_w
        };

        // Pick passing side: prefer passing on our RIGHT (+right) for dead-ahead/head-on traffic
        // (matching road right-hand discipline), or pass on the open side away from `other`'s offset.
        let lat = rel_pos.dot(right);
        let dead_ahead = lat.abs() < combined_r * 0.45;
        let preferred_side = if dead_ahead {
            if right_ok || !left_ok { right } else { -right }
        } else if lat > 0.0 {
            // Other is to our right -> pass on the left if clear, else right
            if left_ok || !right_ok { -right } else { right }
        } else {
            // Other is to our left -> pass on the right if clear, else left
            if right_ok || !left_ok { right } else { -right }
        };

        // Smoothly fade soft avoidance right beside our goal so units stepping into tight
        // formation/waiting slots settle cleanly without bouncing off neighboring slots.
        let goal_fade = if dist < combined_r {
            1.0
        } else {
            ((dist_to_goal - (combined_r + 4.0)) / 18.0).clamp(0.15, 1.0)
        };

        // 1. Immediate proximity separation before physical overlap occurs.
        // Skip proximity repulsion/throttle when cruising behind a formation/column-mate that
        // is already outside `combined_r` and not closing on us.
        let prox_band = combined_r + 7.5;

        // Track close stationary or heavier slow-crawling blockers ahead that form a multi-unit
        // V-pocket or wall narrower than our body diameter (e.g. two parked APCs side-by-side, or
        // two slow Heavy tanks blocking an overtaking IFV inside a forming column). Excluding
        // equal-mass same-heading formation-mates keeps tight 3-abreast Light columns undisturbed.
        let other_speed_sq = other.velocity.length_squared();
        let slow_relative_blocker = other_speed_sq < 4.0
            || (!same_heading && other_speed_sq < 64.0)
            || (other.mass > q.mass + 0.5 && closing_speed > 10.0);
        if ahead_dot > 0.25
            && slow_relative_blocker
            && closing_speed > 8.0
            && dist < combined_r + 20.0
            && lat.abs() < combined_r * 2.2 + other.radius
        {
            let edge_l = lat - other.radius;
            let edge_r = lat + other.radius;
            cluster_count += 1;
            cluster_outer_left = cluster_outer_left.min(edge_l);
            cluster_outer_right = cluster_outer_right.max(edge_r);
            if edge_l < 0.0 {
                cluster_left_inner = cluster_left_inner.max(edge_r);
            }
            if edge_r > 0.0 {
                cluster_right_inner = cluster_right_inner.min(edge_l);
            }
        }

        if dist < prox_band && (dist < combined_r || closing_speed > 3.0) {
            let prox_urg = ((prox_band - dist) / prox_band).clamp(0.0, 1.0) * yield_w * goal_fade;
            let away = -to_other;
            let lat_scale = if same_heading && closing_speed <= 3.0 {
                0.35
            } else {
                1.0
            };
            let prox_mult = if !same_heading && q.mass > other.mass + 0.5 {
                1.45
            } else {
                1.25
            };
            avoid_vec += (preferred_side * 0.90 + away * 0.35) * (prox_urg * prox_mult * lat_scale);
            active_threats += 1;
            if ahead_dot > 0.45 && closing_speed > 3.0 {
                blocked_ahead_urg = blocked_ahead_urg.max(prox_urg);
            }

            // If a heavier/immovable unit directly blocks our nose, or a non-same-heading lighter
            // unit (worker, support drone, halted Commander) sits directly in front of a heavier
            // combat drone's nose, throttle briefly so tracked/wheeled vehicles finish curving
            // around instead of ramming. Equal-mass units dodge at full speed unless very close.
            if ahead_dot > 0.62 && closing_speed > 3.0 {
                if other.is_immovable || other.mass > q.mass + 0.05 {
                    let both_tight = !right_ok && !left_ok;
                    let throttle: f32 = if both_tight { 0.25 } else { 0.60 };
                    speed_scale = speed_scale.min(throttle.max(1.0 - prox_urg * 0.65));
                } else if (other.mass - q.mass).abs() <= 0.05 && dist < combined_r + 3.0 {
                    let both_tight = !right_ok && !left_ok;
                    let throttle: f32 = if both_tight { 0.30 } else { 0.68 };
                    speed_scale = speed_scale.min(throttle.max(1.0 - prox_urg * 0.55));
                } else if !same_heading
                    && q.mass > other.mass + 0.5
                    && dist < combined_r + 5.0
                    && closing_speed > 6.0
                    && (right_ok || left_ok)
                {
                    speed_scale = speed_scale.min(0.48);
                }
            }
        }

        // 2. Predictive Time-to-Collision (TTC) avoidance using relative velocity
        let rel_speed_sq = rel_vel.length_squared();
        if rel_speed_sq > 9.0 && rel_pos.dot(rel_vel) > 0.0 && closing_speed > 2.5 {
            let t_cpa = (rel_pos.dot(rel_vel) / rel_speed_sq).clamp(0.0, lookahead_time);
            let cpa_vec = rel_pos - rel_vel * t_cpa;
            let cpa_dist = cpa_vec.length();
            let safety_r = combined_r + 5.5;
            if cpa_dist < safety_r {
                let time_factor = ((lookahead_time - t_cpa) / lookahead_time).clamp(0.0, 1.0);
                let pen_factor = ((safety_r - cpa_dist) / safety_r).clamp(0.0, 1.0);
                let geom_deflect = (safety_r / dist.max(safety_r * 0.70)).clamp(0.45, 1.45);
                let urgency = (0.35 + 0.65 * time_factor) * pen_factor * yield_w * goal_fade;

                // If `cpa_vec` gives a clear lateral offset (and not dead-ahead), steer away from it;
                // otherwise use our right-hand preferred passing side to prevent head-on deadlocks.
                let pass_dir = if cpa_dist > 2.0 && !dead_ahead {
                    let away_cpa = -cpa_vec / cpa_dist;
                    let side_sign = if away_cpa.dot(right) >= 0.0 {
                        if right_ok || !left_ok { 1.0 } else { -1.0 }
                    } else if left_ok || !right_ok {
                        -1.0
                    } else {
                        1.0
                    };
                    (right * side_sign * 0.8 + away_cpa * 0.2).normalize_or_zero()
                } else {
                    preferred_side
                };

                let ttc_scale = if !same_heading && q.mass > other.mass + 0.5 {
                    1.20 + 0.65 * geom_deflect
                } else {
                    1.40
                };
                avoid_vec += pass_dir * (urgency * ttc_scale);
                active_threats += 1;
                if ahead_dot > 0.45 {
                    blocked_ahead_urg = blocked_ahead_urg.max(urgency);
                }

                if t_cpa < 0.60 && cpa_dist < combined_r * 0.88 && ahead_dot > 0.68 && !same_heading
                {
                    if other.is_immovable || other.mass > q.mass + 0.05 {
                        let min_s = if !right_ok && !left_ok { 0.22 } else { 0.48 };
                        speed_scale = speed_scale.min(min_s);
                    } else if q.mass > other.mass + 0.5 && (right_ok || left_ok) {
                        speed_scale = speed_scale.min(0.58);
                    }
                }
            }
        }
    });

    if active_threats == 0 || (avoid_vec.length_squared() < 0.0004 && blocked_ahead_urg < 0.1) {
        return (dir, speed_scale);
    }

    // Multi-unit closed-gap wall avoidance: when 2+ stationary/non-same-heading drones span
    // across our forward ray with a gap narrower than our body diameter (e.g. two parked APCs
    // forming a V-pocket), summing per-drone repulsions oscillates between them. Instead commit
    // monotonically to one outer flank (right-hand biased by +28px so we never flip-flop) until
    // our forward ray clears the outside of the entire cluster.
    let closed_wall_ahead = cluster_count >= 2
        && cluster_left_inner.is_finite()
        && cluster_right_inner.is_finite()
        && (cluster_right_inner - cluster_left_inner) < q.body_radius * 2.0 + 3.0
        && dist_to_goal > 45.0
        && q.desired_speed >= 12.0;

    if closed_wall_ahead && (right_ok || left_ok) {
        let flank_side = if right_ok
            && (!left_ok || cluster_outer_right.abs() <= cluster_outer_left.abs() + 28.0)
        {
            right
        } else {
            -right
        };
        avoid_vec = flank_side * 1.55;
    } else {
        // Break symmetric V-pocket cancellation: when units sit on both left and right ahead of us,
        // their opposing lateral terms cancel while backward repulsion stacks. Never let avoidance
        // push us backward against `dir`; instead commit cleanly to a lateral passing side!
        let back_comp = avoid_vec.dot(dir);
        if back_comp < -0.20 {
            avoid_vec -= dir * (back_comp + 0.20);
        }
        let lat_comp = avoid_vec.dot(right);
        if active_threats >= 2
            && (right_ok || left_ok)
            && blocked_ahead_urg > 0.15
            && lat_comp.abs() < 0.25
            && dist_to_goal > 45.0
            && q.desired_speed >= 12.0
        {
            let side = if right_ok { right } else { -right };
            avoid_vec += side * (blocked_ahead_urg.clamp(0.45, 0.90));
        }

        // Clamp max deflection strength so avoidance curves cleanly around traffic (~50-52 deg)
        // without bogging down narrow ford crossings or slamming tracked vehicles into pivots.
        let max_avoid = 1.25_f32;
        let avoid_mag = avoid_vec.length();
        if avoid_mag > max_avoid {
            avoid_vec *= max_avoid / avoid_mag;
        }
    }

    // Try full blended avoidance, then damped blend if terrain/forbidden borders constrain us.
    let look_dist = (q.body_radius + 10.0).max(16.0);
    for blend in [1.0_f32, 0.55, 0.25] {
        let cand = (dir + avoid_vec * blend).normalize_or_zero();
        if cand.length_squared() < 0.001 {
            continue;
        }
        let probe_pt = q.pos + cand * look_dist;
        if !is_forbidden(probe_pt) && q.nav.exact_clearance(probe_pt) >= q.body_radius + 1.0 {
            return (cand, speed_scale);
        }
    }

    (dir, speed_scale)
}

/// Integrates one fixed-timestep ground movement update obeying the drone's `PropulsionKind`,
/// directional speed multipliers (fastest moving forward), turn constraints, and variable
/// acceleration time (`stats.accel_time`).
///
/// Returns `(next_pos, is_pivoting_in_place)`:
/// - `Wheeled`: drives forward or reverse ONLY; turns strictly proportional to `|v| / min_turn_radius`
///   (cannot turn in place when `|v| == 0`). Automatically reverses for close rear targets or K-turns
///   when nose-blocked against an obstacle.
/// - `Tracked`: drives forward or reverse ONLY; can pivot/turn in place up to `turn_rate`.
/// - `Legged`: omnidirectional movement + in-place turning, fastest moving forward (`1.0x`),
///   smoothly scaled to `strafe_speed_mult` sideways and `reverse_speed_mult` backward.
#[allow(clippy::too_many_arguments)]
pub fn step_ground_kinematics(
    propulsion: PropulsionKind,
    kin: &mut UnitKinematics,
    pos: Vec2,
    desired_dir: Vec2,
    max_speed: f32,
    dist_to_stop: f32,
    stats: &DroneStats,
    dt: f32,
    nav: &NavGrid,
    is_forbidden: &impl Fn(Vec2) -> bool,
    cfg: &GameConfig,
) -> (Vec2, bool) {
    if dt <= 0.0 || max_speed <= 0.01 || desired_dir.length_squared() < 0.0001 {
        kin.decelerate_to_stop(max_speed.max(10.0), stats.accel_time, dt);
        return (pos, false);
    }

    let dir = desired_dir.normalize();
    let desired_angle = dir.y.atan2(dir.x);
    let accel_time = stats.accel_time.max(0.05);
    // True physical engine acceleration rate: time from standstill to `stats.speed` equals `accel_time`.
    // When cruising at a lower speed cap (terrain penalty, group speed, throttle), the engine still
    // accelerates at its full physical rate up to `max_speed`.
    let accel = stats.speed.max(max_speed) / accel_time;
    let decel = accel * 2.4;
    let turn_rate = stats.turn_rate.max(0.5);
    let rev_mult = stats.reverse_speed_mult.clamp(0.2, 0.95);
    let strafe_mult = stats.strafe_speed_mult.clamp(0.3, 0.98);
    let body_r = stats.body_radius;

    // Smooth braking cap when approaching final destination (not intermediate waypoints).
    let stop_speed_cap = if dist_to_stop < 200.0 {
        (2.0 * decel * dist_to_stop.max(0.0))
            .sqrt()
            .max(max_speed * 0.18)
            .min(max_speed)
    } else {
        max_speed
    };

    match propulsion {
        PropulsionKind::Legged => {
            // Turn in place smoothly toward desired movement direction.
            let angle_err = wrap_angle(desired_angle - kin.facing);
            let dtheta = angle_err.clamp(-turn_rate * dt, turn_rate * dt);
            kin.facing = wrap_angle(kin.facing + dtheta);

            // Fastest going forward (1.0x), smoothly interpolating to strafe & reverse speeds.
            let cos_align = kin.heading_vec().dot(dir).clamp(-1.0, 1.0);
            let dir_mult = if cos_align >= 0.0 {
                strafe_mult + (1.0 - strafe_mult) * cos_align
            } else {
                strafe_mult + (rev_mult - strafe_mult) * (-cos_align)
            };

            let target_speed = (max_speed * dir_mult).min(stop_speed_cap);
            let target_vel = dir * target_speed;
            let dv = target_vel - kin.velocity;
            let dv_len = dv.length();
            let max_dv = if target_vel.length_squared() < kin.velocity.length_squared() {
                decel * dt
            } else {
                accel * dt
            };
            if dv_len <= max_dv {
                kin.velocity = target_vel;
            } else {
                kin.velocity += (dv / dv_len) * max_dv;
            }
            kin.forward_speed = kin.velocity.length();

            let mut step = kin.velocity * dt;
            if dist_to_stop < step.length() {
                step = step.normalize_or_zero() * dist_to_stop;
            }
            let next = clamp_to_map(pos + step, cfg, body_r + 4.0);
            (next, false)
        }
        PropulsionKind::Tracked => {
            let angle_err = wrap_angle(desired_angle - kin.facing);
            // Short rear-target reverse without needing a full 180° pivot; longer moves pivot & drive forward.
            let use_reverse = angle_err.abs() > 2.35 && dist_to_stop <= body_r * 5.5;
            let mut pivoting_in_place = false;

            let target_signed_speed = if use_reverse {
                let rear_err = wrap_angle((desired_angle + PI) - kin.facing);
                let dtheta = rear_err.clamp(-turn_rate * dt, turn_rate * dt);
                kin.facing = wrap_angle(kin.facing + dtheta);
                let align = rear_err.cos().clamp(0.0, 1.0);
                -(max_speed * rev_mult * align).min(stop_speed_cap)
            } else {
                let dtheta = angle_err.clamp(-turn_rate * dt, turn_rate * dt);
                kin.facing = wrap_angle(kin.facing + dtheta);
                let post_err = wrap_angle(desired_angle - kin.facing).abs();
                if post_err > 1.28 {
                    // Neutral-steer pivot in place before accelerating forward on sharp turns
                    pivoting_in_place = true;
                    0.0
                } else {
                    let align = post_err.cos().clamp(0.30, 1.0);
                    (max_speed * align).min(stop_speed_cap)
                }
            };

            // Accelerate/decelerate signed forward speed along hull axis
            let dv = target_signed_speed - kin.forward_speed;
            let braking = target_signed_speed.abs() < kin.forward_speed.abs()
                || (target_signed_speed * kin.forward_speed < 0.0);
            let max_dv = if braking { decel * dt } else { accel * dt };
            kin.forward_speed += dv.clamp(-max_dv, max_dv);

            let heading = kin.heading_vec();
            kin.velocity = heading * kin.forward_speed;

            let mut step = kin.velocity * dt;
            if dist_to_stop < step.length() && step.dot(dir) > 0.0 {
                step = step.normalize_or_zero() * dist_to_stop;
            }
            let next = clamp_to_map(pos + step, cfg, body_r + 4.0);
            (next, pivoting_in_place)
        }
        PropulsionKind::Wheeled => {
            let angle_err = wrap_angle(desired_angle - kin.facing);
            let heading = kin.heading_vec();
            let turn_radius = stats.min_turn_radius.max(body_r * 1.35).max(12.0);

            // Immediate forward-arc probe: only trigger K-turn reverse when an obstacle actually
            // blocks our near turning arc (NOT 50px away across a factory aisle).
            let turn_sign = if angle_err >= 0.0 { 1.0 } else { -1.0 };
            let nose_probe = pos + heading * (body_r + 10.0);
            let arc_probe = pos + Vec2::from_angle(kin.facing + turn_sign * 0.45) * (body_r + 14.0);
            let forward_arc_blocked = angle_err.abs() > 0.70
                && (nav.exact_clearance(nose_probe) < body_r + 0.5
                    || is_forbidden(nose_probe)
                    || nav.exact_clearance(arc_probe) < body_r + 0.5
                    || is_forbidden(arc_probe));
            let rear_probe = pos - heading * (body_r + 6.0);
            let rear_clear =
                nav.exact_clearance(rear_probe) >= body_r + 0.4 && !is_forbidden(rear_probe);

            // Turning-circle dead-zone: reverse-out when a close target lies sharply beside
            // or behind us inside our turning circle (diameter ~2*R*sin(angle)), while staying
            // below building interaction reach radii so we never oscillate outside a building.
            let in_turn_deadzone =
                angle_err.abs() > 1.05 && dist_to_stop < 1.85 * turn_radius * angle_err.abs().sin();
            let close_behind = angle_err.abs() > 2.15 && dist_to_stop <= turn_radius * 2.2;
            // Reversing hysteresis: once a K-turn reverse begins, keep backing cleanly until the
            // heading is within ~55° (0.95 rad) so the vehicle never oscillates against a wall.
            let already_reversing = kin.forward_speed < -1.0;
            let k_turn_reverse = !close_behind
                && rear_clear
                && (in_turn_deadzone
                    || forward_arc_blocked
                    || (already_reversing && angle_err.abs() > 0.95));
            let use_reverse = (close_behind && rear_clear) || k_turn_reverse;

            let target_signed_speed = if use_reverse {
                -(max_speed * rev_mult).min(stop_speed_cap)
            } else {
                // Moderate speed during tight turns so wheeled arcs stay crisp and controlled
                let corner_mult = if angle_err.abs() > 0.95 { 0.75 } else { 1.0 };
                (max_speed * corner_mult).min(stop_speed_cap)
            };

            let dv = target_signed_speed - kin.forward_speed;
            let braking = target_signed_speed.abs() < kin.forward_speed.abs()
                || (target_signed_speed * kin.forward_speed < 0.0);
            let max_dv = if braking { decel * dt } else { accel * dt };
            kin.forward_speed += dv.clamp(-max_dv, max_dv);

            // Wheeled constraint: angular rate strictly bounded by `|v| / min_turn_radius`!
            // When `forward_speed == 0.0`, `max_dtheta == 0.0` (cannot turn in place).
            let speed_abs = kin.forward_speed.abs();
            let max_dtheta = (speed_abs / turn_radius).min(turn_rate) * dt;
            if max_dtheta > 0.0 {
                let steer_err = if kin.forward_speed < 0.0 && close_behind {
                    // Backing cleanly into a close rear target: align rear (-heading) toward `dir`
                    wrap_angle((desired_angle + PI) - kin.facing)
                } else {
                    // Forward turn or K-turn backing: rotate nose toward `desired_angle`
                    angle_err
                };
                let dtheta = steer_err.clamp(-max_dtheta, max_dtheta);
                kin.facing = wrap_angle(kin.facing + dtheta);
            }

            let new_heading = kin.heading_vec();
            kin.velocity = new_heading * kin.forward_speed;
            let mut step = kin.velocity * dt;
            if dist_to_stop < step.length() && step.dot(dir) > 0.0 {
                step = step.normalize_or_zero() * dist_to_stop;
            }
            let cand = clamp_to_map(pos + step, cfg, body_r + 4.0);

            // Prevent curved wheeled arc from clipping into a solid wall/water/cliff or forbidden zone.
            let pos_clear = nav.exact_clearance(pos) >= body_r + 0.5 && !is_forbidden(pos);
            let cand_blocked =
                pos_clear && (nav.exact_clearance(cand) < body_r + 0.5 || is_forbidden(cand));
            if cand_blocked {
                if angle_err.abs() <= 0.85 || !rear_clear || kin.forward_speed < 0.0 {
                    let try_x = clamp_to_map(Vec2::new(cand.x, pos.y), cfg, body_r + 4.0);
                    let try_y = clamp_to_map(Vec2::new(pos.x, cand.y), cfg, body_r + 4.0);
                    let x_ok = nav.exact_clearance(try_x) >= body_r + 0.4
                        && !is_forbidden(try_x)
                        && try_x.distance_squared(pos) > 0.0001;
                    let y_ok = nav.exact_clearance(try_y) >= body_r + 0.4
                        && !is_forbidden(try_y)
                        && try_y.distance_squared(pos) > 0.0001;
                    if x_ok && (!y_ok || (try_x.x - pos.x).abs() >= (try_y.y - pos.y).abs()) {
                        return (try_x, false);
                    } else if y_ok {
                        return (try_y, false);
                    }
                }
                // Kick into reverse hysteresis cleanly when blocked forward with room behind
                // so wheeled vehicles immediately K-turn out of tight pockets instead of stalling.
                if kin.forward_speed >= 0.0 && rear_clear {
                    kin.forward_speed = -2.0;
                } else {
                    kin.forward_speed *= 0.25;
                }
                kin.velocity = new_heading * kin.forward_speed;
                (pos, false)
            } else {
                (cand, false)
            }
        }
    }
}
