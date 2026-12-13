use bevy::prelude::*;

use crate::config::DroneStats;

/// Shared Z-height constants for aerial drones so flying drones render clearly above ground
/// structures (`z = 2.0`), ground units (`z = 3.0..4.0`), and overhead power wires (`z = 6.5`).
pub const AERIAL_GROUND_Z: f32 = 3.2;
pub const AERIAL_CRUISE_Z: f32 = 12.0;

/// Shared takeoff and landing altitude transition rate (normalized altitude units per second).
pub const AERIAL_ALTITUDE_RATE: f32 = 2.5;

/// Shared flight state attached to every aerial drone (`DroneKind::is_aerial()`).
#[derive(Component, Clone, Debug)]
pub struct AerialFlight {
    /// Normalized altitude: `0.0` = landed on ground/pad, `1.0` = cruise flight altitude.
    pub altitude: f32,
    /// True while taking off, flying, orbiting, or returning (false when landed/idle).
    pub is_flying: bool,
    /// Assigned `(launch_station_entity, pad_index)` if assigned to a friendly Launch Station.
    pub home_pad: Option<(Entity, usize)>,
    /// True while physically parked on its assigned Launch Station pad.
    pub parked_on_pad: bool,
    /// Fallback landing coordinates when returning with no assigned Launch Station pad.
    pub return_fallback: Vec2,
    /// Continuous phase (radians) for visual rotor/thruster animation while airborne.
    pub rotor_phase: f32,
}

impl AerialFlight {
    pub fn new(spawn_pos: Vec2) -> Self {
        Self {
            altitude: 0.0,
            is_flying: false,
            home_pad: None,
            parked_on_pad: false,
            return_fallback: spawn_pos,
            rotor_phase: 0.0,
        }
    }

    /// True whenever the drone is off the ground (taking off, cruising, orbiting, or landing).
    #[inline]
    pub fn is_airborne(&self) -> bool {
        self.is_flying || self.altitude > 0.02
    }

    /// World-space Z coordinate interpolated from `AERIAL_GROUND_Z` to `AERIAL_CRUISE_Z`.
    #[inline]
    pub fn world_z(&self) -> f32 {
        AERIAL_GROUND_Z + (AERIAL_CRUISE_Z - AERIAL_GROUND_Z) * self.altitude.clamp(0.0, 1.0)
    }

    /// Visual scale multiplier (`1.0` landed -> `1.28` at cruise altitude) to convey height.
    #[inline]
    pub fn visual_scale_mult(&self) -> f32 {
        1.0 + 0.28 * self.altitude.clamp(0.0, 1.0)
    }

    /// Total flight distance for a Surveillance mission: fly from `from` to the orbit ring
    /// around `target`, complete one full 360° circle of radius `orbit_radius`, and return to `return_pos`.
    pub fn surveil_flight_distance(
        from: Vec2,
        target: Vec2,
        return_pos: Vec2,
        orbit_radius: f32,
    ) -> f32 {
        let r = orbit_radius.max(0.0);
        let d_out = (from.distance(target) - r).abs();
        let d_orbit = std::f32::consts::TAU * r;
        let d_back = (target.distance(return_pos) - r).abs();
        d_out + d_orbit + d_back
    }

    /// Battery power required to fly a complete Surveillance mission (takeoff + outbound +
    /// full orbit + return + landing), including a small safety margin so viable missions
    /// return cleanly without running dry.
    pub fn surveil_power_required(
        from: Vec2,
        target: Vec2,
        return_pos: Vec2,
        orbit_radius: f32,
        stats: &DroneStats,
    ) -> f32 {
        let dist = Self::surveil_flight_distance(from, target, return_pos, orbit_radius);
        let speed = stats.speed.max(1.0);
        // Include climb + descent hover time (2 * (1 / AERIAL_ALTITUDE_RATE) = 0.8s)
        let hover_secs = 2.0 / AERIAL_ALTITUDE_RATE;
        let total_secs = dist / speed + hover_secs;
        total_secs * stats.move_power_drain * 1.04
    }

    /// True if `current_power` is sufficient to fly from `from` to `target`, orbit, and return to `return_pos`.
    pub fn can_afford_surveil(
        from: Vec2,
        target: Vec2,
        return_pos: Vec2,
        orbit_radius: f32,
        stats: &DroneStats,
        current_power: f32,
    ) -> bool {
        if current_power <= 0.01 {
            return false;
        }
        Self::surveil_power_required(from, target, return_pos, orbit_radius, stats) <= current_power
    }

    /// Approximate maximum one-way straight-line radius from `home` (where `from == return_pos`)
    /// affordable with `current_power`.
    pub fn max_surveil_radius(stats: &DroneStats, current_power: f32) -> f32 {
        if current_power <= 0.01 || stats.move_power_drain <= 0.0001 {
            return 0.0;
        }
        let hover_secs = 2.0 / AERIAL_ALTITUDE_RATE;
        let max_secs = (current_power / (stats.move_power_drain * 1.04)) - hover_secs;
        if max_secs <= 0.0 {
            return 0.0;
        }
        let max_dist = max_secs * stats.speed.max(1.0);
        let r = stats.surveil_orbit_radius.max(0.0);
        let d_orbit = std::f32::consts::TAU * r;
        if max_dist <= d_orbit {
            return 0.0;
        }
        ((max_dist - d_orbit) * 0.5) + r
    }

    /// Outer fog-of-war radius revealed around `target` when orbiting at `surveil_orbit_radius`.
    #[inline]
    pub fn surveil_reveal_radius(stats: &DroneStats) -> f32 {
        stats.vision_radius + stats.surveil_orbit_radius
    }
}

/// Phase of an active Surveillance mission.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SurveilPhase {
    Outbound,
    Orbiting,
    Returning,
}

/// Shared high-level flight task state machine for aerial drones.
#[derive(Component, Clone, Debug, Default)]
pub struct AerialTask {
    pub state: AerialBehavior,
}

#[derive(Clone, Debug, Default)]
pub enum AerialBehavior {
    /// Landed on an assigned Launch Station pad (zero power drain) or idling on bare ground (small idle drain).
    #[default]
    IdleGround,
    /// Flying directly to its assigned Launch Station pad to land and dock.
    ReturningToPad,
    /// Surveillance mission: fly to `target`, orbit one full circle, then return home and land.
    Surveilling {
        target: Vec2,
        orbit_radius: f32,
        phase: SurveilPhase,
        orbit_start_angle: f32,
        orbit_progress: f32,
    },
}

impl AerialBehavior {
    pub fn label(&self) -> &'static str {
        match self {
            AerialBehavior::IdleGround => "Idle (Landed)",
            AerialBehavior::ReturningToPad => "Returning to Launch Pad",
            AerialBehavior::Surveilling { phase, .. } => match phase {
                SurveilPhase::Outbound => "Surveilling (En Route)",
                SurveilPhase::Orbiting => "Surveilling (Orbiting)",
                SurveilPhase::Returning => "Surveilling (Returning)",
            },
        }
    }
}
