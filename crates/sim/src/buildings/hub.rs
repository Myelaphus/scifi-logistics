use bevy::prelude::*;
use rand::RngExt;

use crate::config::GameConfig;
use crate::core::SimRng;
use crate::map::{clamp_to_map, spawn_drone};
use crate::nav::{NavGrid, NavPath, steer_with_nav};
use crate::perf::{PerfCollector, PerfScope};
use crate::types::*;

type HubQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static mut Transform,
        &'static Health,
        &'static Power,
        &'static mut Inventory,
        &'static mut HubState,
        &'static ProductionPaused,
        &'static mut MovementFlag,
        &'static mut NavPath,
    ),
>;

#[allow(clippy::too_many_arguments)]
pub fn update_hub_vehicle_and_production(
    mut commands: Commands,
    time: Res<Time>,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    nav: Res<NavGrid>,
    mut caps: ResMut<DroneCapState>,
    mut sim_rng: ResMut<SimRng>,
    mut hub_q: HubQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimBuildings));
    let dt = time.delta_secs();
    let hub_stats = &cfg.drones.hub;
    let rng = &mut sim_rng.rng;

    for (faction, mut tf, health, power, mut inv, mut hub, paused, mut moved, mut nav_path) in
        hub_q.iter_mut()
    {
        if health.is_disabled(&cfg.health) || health.is_destroyed() {
            continue;
        }

        match hub.mode {
            HubMode::Vehicle => {
                if power.is_offline() {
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
                    } else {
                        let speed = hub_stats.speed
                            * health.mobility_multiplier(&cfg.health)
                            * nav.ground_speed_multiplier_at(pos, &cfg);
                        let (next, _) = steer_with_nav(
                            &nav,
                            &mut nav_path,
                            pos,
                            target,
                            speed,
                            dt,
                            &cfg,
                            hub_stats.body_radius,
                        );
                        tf.translation.x = next.x;
                        tf.translation.y = next.y;
                        moved.moved = true;
                    }
                }
            }
            HubMode::Building => {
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
