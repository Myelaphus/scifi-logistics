use bevy::prelude::*;
use std::collections::HashMap;

use crate::buildings::production::pick_decommission_bay_target;
use crate::config::GameConfig;
use crate::core::SimSet;
use crate::map::clamp_to_map;
use crate::perf::{PerfCollector, PerfScope};
use crate::types::*;

pub struct FlightPlugin;

impl Plugin for FlightPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            FixedUpdate,
            maintain_launch_stations_and_assign_aerial_drones.in_set(SimSet::Logistics),
        )
        .add_systems(FixedUpdate, run_aerial_flight.in_set(SimSet::Combat));
    }
}

/// Resolves the return landing coordinates for an aerial drone: its assigned Launch Station pad
/// if still present, otherwise its `return_fallback` (or current position if idle on open ground).
pub fn resolve_aerial_return_pos(
    flight: &AerialFlight,
    current_pos: Vec2,
    cfg: &GameConfig,
    station_pos_lookup: impl Fn(Entity) -> Option<Vec2>,
) -> Vec2 {
    if let Some((ls_e, pad_idx)) = flight.home_pad
        && pad_idx < BuildingKind::LAUNCH_PAD_COUNT
        && let Some(ls_pos) = station_pos_lookup(ls_e)
    {
        return BuildingKind::launch_pad_slots(ls_pos, cfg)[pad_idx];
    }
    if flight.is_airborne() {
        flight.return_fallback
    } else {
        current_pos
    }
}

/// Effective battery charge used for calculating Surveillance mission traversable distance.
/// Drones with `UnlimitedSupplies` do not consume batteries, yet still calculate their allowable
/// flight distance as if operating on a full battery (`max_power`).
#[inline]
pub fn effective_surveil_power(
    stats: &crate::config::DroneStats,
    power: Option<&Power>,
    unlimited: bool,
) -> f32 {
    if unlimited {
        power.map(|p| p.max).unwrap_or(stats.max_power)
    } else {
        power.map(|p| p.current).unwrap_or(0.0)
    }
}

/// Returns `true` if a Surveillance drone can reach `target`, complete one orbit, and return to
/// `return_pos` within its battery range. Even when `unlimited == true` (no battery consumed),
/// traversable distance is still enforced as if powered by a single full battery.
#[allow(clippy::too_many_arguments)]
pub fn can_reach_surveil_target(
    current_pos: Vec2,
    target: Vec2,
    return_pos: Vec2,
    orbit_radius: f32,
    stats: &crate::config::DroneStats,
    power: Option<&Power>,
    unlimited: bool,
    is_airborne: bool,
) -> bool {
    let eff_power = effective_surveil_power(stats, power, unlimited);
    if !AerialFlight::can_afford_surveil(
        current_pos,
        target,
        return_pos,
        orbit_radius,
        stats,
        eff_power,
    ) {
        return false;
    }
    // Prevent an unlimited-battery drone from chaining mid-flight orders beyond one battery's
    // round-trip range from its home pad / return point.
    if unlimited && is_airborne {
        return AerialFlight::can_afford_surveil(
            return_pos,
            target,
            return_pos,
            orbit_radius,
            stats,
            eff_power,
        );
    }
    true
}

/// Validates battery power and dispatches a `Surveillance` mission to `target` if within range.
/// Returns `true` if the mission was accepted, `false` if out of battery range or disabled/offline.
#[allow(clippy::too_many_arguments)]
pub fn dispatch_surveillance_mission(
    drone_kind: DroneKind,
    current_pos: Vec2,
    return_pos: Vec2,
    target: Vec2,
    health: &Health,
    power: Option<&Power>,
    unlimited: bool,
    flight: &mut AerialFlight,
    task: &mut AerialTask,
    cfg: &GameConfig,
) -> bool {
    if !drone_kind.is_aerial() || health.is_destroyed() || health.is_disabled(&cfg.health) {
        return false;
    }
    let stats = drone_kind.stats(cfg);
    let orbit_radius = stats.surveil_orbit_radius.max(30.0);
    let clamped_target = clamp_to_map(target, cfg, orbit_radius.min(60.0) + 16.0);

    if !can_reach_surveil_target(
        current_pos,
        clamped_target,
        return_pos,
        orbit_radius,
        stats,
        power,
        unlimited,
        flight.is_airborne(),
    ) {
        return false;
    }

    if flight.home_pad.is_none() && !flight.is_airborne() {
        flight.return_fallback = current_pos;
    }
    flight.is_flying = true;
    flight.parked_on_pad = false;
    task.state = AerialBehavior::Surveilling {
        target: clamped_target,
        orbit_radius,
        phase: SurveilPhase::Outbound,
        orbit_start_angle: 0.0,
        orbit_progress: 0.0,
    };
    true
}

type LaunchStationQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static Health,
        &'static mut LaunchStationState,
    ),
>;

type AerialAssignQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static Health,
        Option<&'static Power>,
        Has<UnlimitedSupplies>,
        (Has<MarkedForDecommission>, Has<OverCapDisabled>),
        &'static mut AerialFlight,
        &'static mut AerialTask,
    ),
>;

/// Keeps `LaunchStationState::pads` consistent and automatically assigns unassigned aerial drones
/// to the nearest available open pad on a friendly Launch Station.
fn maintain_launch_stations_and_assign_aerial_drones(
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    mut stations_q: LaunchStationQuery,
    mut aerial_q: AerialAssignQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimFlight));
    // 1. Collect valid alive aerial drones and validate pad occupancy
    let mut alive_aerial: HashMap<Entity, (Faction, bool)> = HashMap::new();
    for (e, f, d, _, h, _, _, (marked_decomm, over_cap), _, _) in aerial_q.iter() {
        if d.kind.is_aerial() && !h.is_destroyed() {
            alive_aerial.insert(
                e,
                (*f, h.is_disabled(&cfg.health) || marked_decomm || over_cap),
            );
        }
    }

    // Map of active non-disabled Launch Stations: entity -> (faction, center_pos)
    let mut valid_stations: HashMap<Entity, (Faction, Vec2)> = HashMap::new();
    for (ls_e, f, b, tf, h, mut ls) in stations_q.iter_mut() {
        if b.kind != BuildingKind::LaunchStation {
            continue;
        }
        let usable = !h.is_destroyed() && !h.is_disabled(&cfg.health);
        for pad in &mut ls.pads {
            if let Some(de) = *pad {
                let keep = usable
                    && alive_aerial
                        .get(&de)
                        .is_some_and(|&(df, disabled)| df == *f && !disabled);
                if !keep {
                    *pad = None;
                }
            }
        }
        if usable {
            valid_stations.insert(ls_e, (*f, tf.translation.truncate()));
        }
    }

    // 2. Validate each aerial drone's `home_pad`, and collect unassigned idle drones needing a pad
    let mut unassigned: Vec<(Entity, Faction, Vec2)> = Vec::new();
    for (e, f, d, tf, h, power, unlimited, (marked_decomm, over_cap), mut flight, task) in
        aerial_q.iter_mut()
    {
        if !d.kind.is_aerial() || h.is_destroyed() {
            continue;
        }
        if marked_decomm {
            flight.home_pad = None;
            flight.parked_on_pad = false;
            continue;
        }
        if over_cap {
            continue;
        }
        if let Some((ls_e, pad_idx)) = flight.home_pad {
            let still_valid = valid_stations.contains_key(&ls_e)
                && pad_idx < BuildingKind::LAUNCH_PAD_COUNT
                && stations_q
                    .get(ls_e)
                    .is_ok_and(|(_, _, _, _, _, ls)| ls.pads[pad_idx] == Some(e));
            if !still_valid {
                flight.home_pad = None;
                flight.parked_on_pad = false;
            }
        }

        if flight.home_pad.is_none()
            && !h.is_disabled(&cfg.health)
            && matches!(task.state, AerialBehavior::IdleGround)
            && (unlimited || power.is_none_or(|p| p.current > 1.0))
        {
            unassigned.push((e, *f, tf.translation.truncate()));
        }
    }

    // Deterministic assignment order by entity index
    unassigned.sort_by_key(|(e, _, _)| e.index());

    // 3. Assign each unassigned aerial drone to the nearest friendly Launch Station with an open pad
    for (drone_e, faction, drone_pos) in unassigned {
        let best_station = stations_q
            .iter()
            .filter(|(ls_e, f, _, _, _, ls)| {
                **f == faction && valid_stations.contains_key(ls_e) && ls.first_free_pad().is_some()
            })
            .min_by(|(e_a, _, _, tf_a, _, _), (e_b, _, _, tf_b, _, _)| {
                let da = drone_pos.distance(tf_a.translation.truncate());
                let db = drone_pos.distance(tf_b.translation.truncate());
                da.total_cmp(&db)
                    .then_with(|| e_a.index().cmp(&e_b.index()))
            })
            .map(|(ls_e, _, _, tf, _, _)| (ls_e, tf.translation.truncate()));

        let Some((ls_e, ls_pos)) = best_station else {
            continue;
        };

        let claimed_pad = if let Ok((_, _, _, _, _, mut ls)) = stations_q.get_mut(ls_e) {
            if let Some(pad_idx) = ls.first_free_pad() {
                ls.pads[pad_idx] = Some(drone_e);
                Some(pad_idx)
            } else {
                None
            }
        } else {
            None
        };

        let Some(pad_idx) = claimed_pad else {
            continue;
        };

        let pad_pos = BuildingKind::launch_pad_slots(ls_pos, &cfg)[pad_idx];
        if let Ok((_, _, _, _, _, _, _, _, mut flight, mut task)) = aerial_q.get_mut(drone_e) {
            flight.home_pad = Some((ls_e, pad_idx));
            flight.return_fallback = pad_pos;
            if drone_pos.distance(pad_pos) <= 6.0 {
                flight.parked_on_pad = true;
                flight.is_flying = false;
                task.state = AerialBehavior::IdleGround;
            } else {
                flight.parked_on_pad = false;
                flight.is_flying = true;
                task.state = AerialBehavior::ReturningToPad;
            }
        }
    }
}

type AerialFlightQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static mut Transform,
        &'static Health,
        Option<&'static Power>,
        Has<UnlimitedSupplies>,
        (Has<MarkedForDecommission>, Has<OverCapDisabled>),
        &'static mut MovementFlag,
        &'static mut AerialFlight,
        &'static mut AerialTask,
    ),
>;

type FlightBuildingQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static Health,
        Option<&'static DemolitionOrder>,
        Option<&'static RecyclingPlantState>,
    ),
    Without<Drone>,
>;

/// Shared flight execution for all aerial drones: takeoff/landing altitude curves, obstacle-free
/// direct flight, circular surveillance orbits, and automatic return to assigned Launch Station pads.
fn run_aerial_flight(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    stations_q: FlightBuildingQuery,
    mut aerial_q: AerialFlightQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimFlight));
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }

    let station_pos = |ls_e: Entity| -> Option<Vec2> {
        stations_q
            .get(ls_e)
            .ok()
            .filter(|(_, _, b, _, h, _, _)| {
                b.kind == BuildingKind::LaunchStation
                    && !h.is_destroyed()
                    && !h.is_disabled(&cfg.health)
            })
            .map(|(_, _, _, tf, _, _, _)| tf.translation.truncate())
    };

    for (
        entity,
        faction,
        drone,
        mut tf,
        health,
        power,
        unlimited,
        (marked_decomm, over_cap),
        mut moved,
        mut flight,
        mut task,
    ) in aerial_q.iter_mut()
    {
        if !drone.kind.is_aerial() || health.is_destroyed() {
            continue;
        }
        let stats = drone.kind.stats(&cfg);
        let speed = stats.speed * health.mobility_multiplier(&cfg.health);
        let body_r = stats.body_radius;
        let out_of_power = !unlimited && power.is_some_and(|p| p.current <= 0.001);
        let disabled = health.is_disabled(&cfg.health) || over_cap;

        // If disabled or out of battery mid-flight, descend safely in place and go idle
        if disabled || out_of_power {
            task.state = AerialBehavior::IdleGround;
            flight.is_flying = false;
            flight.altitude = (flight.altitude - AERIAL_ALTITUDE_RATE * dt).max(0.0);
            tf.translation.z = flight.world_z();
            continue;
        }

        let pos = tf.translation.truncate();

        // Marked aerial drones fly directly to an open Recycling Plant decommissioning bay and land
        // (or hover/wait at the queue position outside if busy).
        if marked_decomm {
            let friendly_rps: Vec<(Entity, Vec2, bool)> = stations_q
                .iter()
                .filter(|(_, bf, b, _, bh, demo, _)| {
                    **bf == *faction
                        && !bh.is_destroyed()
                        && demo.is_none()
                        && b.kind == BuildingKind::RecyclingPlant
                })
                .map(|(be, _, _, btf, _, _, rp)| {
                    (
                        be,
                        btf.translation.truncate(),
                        rp.is_some_and(|st| st.decommission_busy()),
                    )
                })
                .collect();
            if let Some((target, bay_open)) =
                pick_decommission_bay_target(entity, pos, &friendly_rps, &cfg)
            {
                let stop_dist = if bay_open { 6.0 } else { 16.0 };
                if pos.distance(target) <= stop_dist {
                    flight.altitude = (flight.altitude - AERIAL_ALTITUDE_RATE * dt).max(0.0);
                    flight.is_flying = flight.altitude > 0.02;
                    flight.parked_on_pad = false;
                    moved.moved = flight.is_flying;
                    task.state = AerialBehavior::IdleGround;
                } else {
                    flight.is_flying = true;
                    flight.parked_on_pad = false;
                    flight.altitude = (flight.altitude + AERIAL_ALTITUDE_RATE * dt).min(1.0);
                    flight.rotor_phase = (flight.rotor_phase + 22.0 * dt) % std::f32::consts::TAU;
                    moved.moved = true;
                    if flight.altitude >= 0.40 {
                        let (next, dir) = step_aerial_direct(pos, target, speed, dt, &cfg, body_r);
                        tf.translation.x = next.x;
                        tf.translation.y = next.y;
                        if dir.length_squared() > 0.001 {
                            tf.rotation = Quat::from_rotation_z(dir.y.atan2(dir.x));
                        }
                    }
                }
            } else {
                flight.is_flying = false;
                flight.altitude = (flight.altitude - AERIAL_ALTITUDE_RATE * dt).max(0.0);
                task.state = AerialBehavior::IdleGround;
            }
            tf.translation.z = flight.world_z();
            continue;
        }
        let home_target = resolve_aerial_return_pos(&flight, pos, &cfg, station_pos);

        match &mut task.state {
            AerialBehavior::IdleGround => {
                flight.is_flying = false;
                if flight.altitude > 0.0 {
                    flight.altitude = (flight.altitude - AERIAL_ALTITUDE_RATE * dt).max(0.0);
                    flight.rotor_phase = (flight.rotor_phase + 14.0 * dt) % std::f32::consts::TAU;
                }
                if flight.altitude <= 0.001 {
                    flight.altitude = 0.0;
                    flight.parked_on_pad =
                        flight.home_pad.is_some() && pos.distance(home_target) <= 8.0;
                }
            }
            AerialBehavior::ReturningToPad => {
                let dist = pos.distance(home_target);
                if dist <= 4.0 {
                    // Arrived over pad: smoothly descend and park
                    tf.translation.x = home_target.x;
                    tf.translation.y = home_target.y;
                    flight.altitude = (flight.altitude - AERIAL_ALTITUDE_RATE * dt).max(0.0);
                    flight.rotor_phase = (flight.rotor_phase + 14.0 * dt) % std::f32::consts::TAU;
                    moved.moved = flight.altitude > 0.02;
                    if flight.altitude <= 0.001 {
                        flight.altitude = 0.0;
                        flight.is_flying = false;
                        flight.parked_on_pad = flight.home_pad.is_some();
                        task.state = AerialBehavior::IdleGround;
                    }
                } else {
                    flight.is_flying = true;
                    flight.parked_on_pad = false;
                    flight.altitude = (flight.altitude + AERIAL_ALTITUDE_RATE * dt).min(1.0);
                    flight.rotor_phase = (flight.rotor_phase + 22.0 * dt) % std::f32::consts::TAU;
                    moved.moved = true;
                    if flight.altitude >= 0.40 {
                        let (next, dir) =
                            step_aerial_direct(pos, home_target, speed, dt, &cfg, body_r);
                        tf.translation.x = next.x;
                        tf.translation.y = next.y;
                        if dir.length_squared() > 0.001 {
                            tf.rotation = Quat::from_rotation_z(dir.y.atan2(dir.x));
                        }
                    }
                }
            }
            AerialBehavior::Surveilling {
                target,
                orbit_radius,
                phase,
                orbit_start_angle,
                orbit_progress,
            } => {
                flight.is_flying = true;
                flight.parked_on_pad = false;
                flight.rotor_phase = (flight.rotor_phase + 24.0 * dt) % std::f32::consts::TAU;

                match *phase {
                    SurveilPhase::Outbound => {
                        flight.altitude = (flight.altitude + AERIAL_ALTITUDE_RATE * dt).min(1.0);
                        moved.moved = true;
                        let r = (*orbit_radius).max(20.0);
                        let from_target = pos - *target;
                        let entry_dir = if from_target.length_squared() > 1.0 {
                            from_target.normalize()
                        } else {
                            Vec2::X
                        };
                        let entry_pt = clamp_to_map(*target + entry_dir * r, &cfg, body_r + 8.0);
                        if pos.distance(entry_pt) <= 8.0 {
                            let rel = pos - *target;
                            *orbit_start_angle = rel.y.atan2(rel.x);
                            *orbit_progress = 0.0;
                            *phase = SurveilPhase::Orbiting;
                        } else if flight.altitude >= 0.40 {
                            let (next, dir) =
                                step_aerial_direct(pos, entry_pt, speed, dt, &cfg, body_r);
                            tf.translation.x = next.x;
                            tf.translation.y = next.y;
                            if dir.length_squared() > 0.001 {
                                tf.rotation = Quat::from_rotation_z(dir.y.atan2(dir.x));
                            }
                        }
                    }
                    SurveilPhase::Orbiting => {
                        flight.altitude = (flight.altitude + AERIAL_ALTITUDE_RATE * dt).min(1.0);
                        moved.moved = true;
                        let r = (*orbit_radius).max(20.0);
                        let omega = speed / r;
                        *orbit_progress += omega * dt;
                        let theta =
                            *orbit_start_angle + (*orbit_progress).min(std::f32::consts::TAU);
                        let next =
                            clamp_to_map(*target + Vec2::from_angle(theta) * r, &cfg, body_r + 8.0);
                        let tangent = Vec2::new(-theta.sin(), theta.cos());
                        tf.translation.x = next.x;
                        tf.translation.y = next.y;
                        tf.rotation = Quat::from_rotation_z(tangent.y.atan2(tangent.x));
                        if *orbit_progress >= std::f32::consts::TAU {
                            *phase = SurveilPhase::Returning;
                        }
                    }
                    SurveilPhase::Returning => {
                        let dist = pos.distance(home_target);
                        if dist <= 5.0 {
                            tf.translation.x = home_target.x;
                            tf.translation.y = home_target.y;
                            flight.altitude =
                                (flight.altitude - AERIAL_ALTITUDE_RATE * dt).max(0.0);
                            moved.moved = flight.altitude > 0.02;
                            if flight.altitude <= 0.001 {
                                flight.altitude = 0.0;
                                flight.is_flying = false;
                                flight.parked_on_pad = flight.home_pad.is_some();
                                task.state = AerialBehavior::IdleGround;
                            }
                        } else {
                            flight.altitude =
                                (flight.altitude + AERIAL_ALTITUDE_RATE * dt).min(1.0);
                            moved.moved = true;
                            let (next, dir) =
                                step_aerial_direct(pos, home_target, speed, dt, &cfg, body_r);
                            tf.translation.x = next.x;
                            tf.translation.y = next.y;
                            if dir.length_squared() > 0.001 {
                                tf.rotation = Quat::from_rotation_z(dir.y.atan2(dir.x));
                            }
                        }
                    }
                }
            }
        }

        tf.translation.z = flight.world_z();
    }
}

/// Obstacle-free direct flight step shared by all aerial drones.
fn step_aerial_direct(
    pos: Vec2,
    goal: Vec2,
    speed: f32,
    dt: f32,
    cfg: &GameConfig,
    body_radius: f32,
) -> (Vec2, Vec2) {
    let delta = goal - pos;
    let dist = delta.length();
    if dist <= 0.001 {
        return (pos, Vec2::ZERO);
    }
    let dir = delta / dist;
    let step = (speed * dt).min(dist);
    (clamp_to_map(pos + dir * step, cfg, body_radius + 8.0), dir)
}
