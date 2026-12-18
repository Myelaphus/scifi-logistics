use bevy::prelude::*;
use rand::RngExt;

use crate::config::GameConfig;
use crate::core::SimRng;
use crate::map::{clamp_to_map, spawn_drone};
use crate::nav::{
    AvoidanceQuery, NavGrid, NavPath, compute_unit_avoidance, steer_with_nav,
    step_ground_kinematics,
};
use crate::perf::{PerfCollector, PerfScope};
use crate::spatial::SpatialIndex;
use crate::types::*;

type HubQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static mut Transform,
        &'static Health,
        &'static Power,
        &'static mut Inventory,
        &'static mut HubState,
        &'static ProductionPaused,
        &'static mut MovementFlag,
        &'static mut NavPath,
        Option<&'static mut UnitKinematics>,
    ),
>;

#[allow(clippy::too_many_arguments)]
pub fn update_hub_vehicle_and_production(
    mut commands: Commands,
    time: Res<Time>,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    nav: Res<NavGrid>,
    spatial: Option<Res<SpatialIndex>>,
    mut caps: ResMut<DroneCapState>,
    mut sim_rng: ResMut<SimRng>,
    mut hub_q: HubQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimBuildings));
    let dt = time.delta_secs();
    let hub_stats = &cfg.drones.hub;
    let rng = &mut sim_rng.rng;

    for (
        entity,
        faction,
        mut tf,
        health,
        power,
        mut inv,
        mut hub,
        paused,
        mut moved,
        mut nav_path,
        mut kin_opt,
    ) in hub_q.iter_mut()
    {
        if health.is_disabled(&cfg.health) || health.is_destroyed() {
            if let Some(ref mut kin) = kin_opt {
                kin.decelerate_to_stop(hub_stats.speed, hub_stats.accel_time, dt);
            }
            continue;
        }

        match hub.mode {
            HubMode::Vehicle => {
                if power.is_offline() {
                    if let Some(ref mut kin) = kin_opt {
                        kin.decelerate_to_stop(hub_stats.speed, hub_stats.accel_time, dt);
                    }
                    continue;
                }
                if let Some(raw_target) = hub.move_target {
                    let pos = tf.translation.truncate();
                    let target =
                        nav.nearest_clear_point(raw_target, hub_stats.body_radius, Some(pos));
                    let dist = pos.distance(target);
                    if dist <= 10.0 {
                        hub.move_target = None;
                        nav_path.waypoints.clear();
                        if let Some(ref mut kin) = kin_opt {
                            kin.decelerate_to_stop(hub_stats.speed, hub_stats.accel_time, dt);
                        }
                    } else {
                        let speed = hub_stats.speed
                            * health.mobility_multiplier(&cfg.health)
                            * nav.ground_speed_multiplier_at(pos, &cfg);
                        let (raw_next, nav_dir) = steer_with_nav(
                            &nav,
                            &mut nav_path,
                            pos,
                            target,
                            speed,
                            dt,
                            &cfg,
                            hub_stats.body_radius,
                        );
                        if nav_dir.length_squared() > 0.001 {
                            let (avoid_dir, avoid_scale) = if let Some(sp) = spatial.as_deref() {
                                compute_unit_avoidance(
                                    &AvoidanceQuery {
                                        self_entity: entity,
                                        pos,
                                        body_radius: hub_stats.body_radius,
                                        mass: hub_stats.mass.max(0.1),
                                        desired_dir: nav_dir,
                                        desired_speed: speed,
                                        goal: target,
                                        ignore_entity: None,
                                        ignore_same_bg: None,
                                        nav: &nav,
                                        spatial: sp,
                                    },
                                    &|_| false,
                                )
                            } else {
                                (nav_dir, 1.0)
                            };
                            let (next, is_pivoting) = if let Some(ref mut kin) = kin_opt {
                                let dist_stop = if nav_path.waypoints.len() <= 1
                                    && nav_path.macro_portals.is_empty()
                                {
                                    dist
                                } else {
                                    9999.0
                                };
                                let (p, piv) = step_ground_kinematics(
                                    PropulsionKind::Tracked,
                                    kin,
                                    pos,
                                    avoid_dir,
                                    speed * avoid_scale,
                                    dist_stop,
                                    hub_stats,
                                    dt,
                                    &nav,
                                    &|_| false,
                                    &cfg,
                                );
                                tf.rotation = Quat::from_rotation_z(kin.facing);
                                (p, piv)
                            } else {
                                (raw_next, false)
                            };
                            if is_pivoting {
                                nav_path.stuck_timer = 0.0;
                            }
                            tf.translation.x = next.x;
                            tf.translation.y = next.y;
                            moved.moved = next.distance_squared(pos) > 0.0001 || is_pivoting;
                        }
                    }
                } else if let Some(ref mut kin) = kin_opt {
                    kin.decelerate_to_stop(hub_stats.speed, hub_stats.accel_time, dt);
                }
            }
            HubMode::Building => {
                if tf.rotation != Quat::IDENTITY {
                    tf.rotation = Quat::IDENTITY;
                }
                if let Some(ref mut kin) = kin_opt {
                    kin.velocity = Vec2::ZERO;
                    kin.forward_speed = 0.0;
                }
                if paused.0 {
                    continue;
                }
                let Some(&kind) = hub.build_queue.front() else {
                    hub.production_progress = 0.0;
                    continue;
                };
                if !DroneKind::HUB_BUILDABLE.contains(&kind) {
                    hub.build_queue.pop_front();
                    hub.production_progress = 0.0;
                    continue;
                }
                let dstats = kind.stats(&cfg);
                let build_time = dstats.build_time * hub_stats.hub_build_time_mult;
                let has_inputs = inv.amount(ResourceKind::Metal) >= dstats.metal_cost
                    && inv.amount(ResourceKind::BatteryPack) >= dstats.battery_pack_cost;
                if !has_inputs && hub.production_progress <= 0.0 {
                    continue;
                }
                hub.production_progress += dt;
                if hub.production_progress >= build_time {
                    if caps.has_room_for_kind(*faction, kind)
                        && inv.amount(ResourceKind::Metal) >= dstats.metal_cost
                        && inv.amount(ResourceKind::BatteryPack) >= dstats.battery_pack_cost
                    {
                        inv.take(ResourceKind::Metal, dstats.metal_cost);
                        if dstats.battery_pack_cost > 0.0 {
                            inv.take(ResourceKind::BatteryPack, dstats.battery_pack_cost);
                        }
                        hub.build_queue.pop_front();
                        hub.production_progress = 0.0;
                        let angle = rng.random_range(0.0..std::f32::consts::TAU);
                        let offset = Vec2::from_angle(angle)
                            * (hub_stats.body_radius + dstats.body_radius + 10.0);
                        let hpos = tf.translation.truncate();
                        let raw_spawn = clamp_to_map(hpos + offset, &cfg, 20.0);
                        let spawn_pos =
                            nav.nearest_clear_point(raw_spawn, dstats.body_radius, Some(hpos));
                        spawn_drone(&mut commands, &cfg, *faction, kind, spawn_pos);
                        caps.reserve_spawn(*faction, kind);
                    } else {
                        hub.production_progress = build_time;
                    }
                }
            }
        }
    }
}
