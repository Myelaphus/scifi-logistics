use bevy::prelude::*;
use rand::RngExt;

use crate::config::{EnemyAiMode, GameConfig};
use crate::core::SimRng;
use crate::enemy_ai::EnemyAiState;
use crate::map::{clamp_to_map, spawn_drone};
use crate::nav::NavGrid;
use crate::territory::TerritoryState;
use crate::types::*;

/// Temporary fake-economy Red AI that spawns combat drones directly around Red's Hub
/// at preset difficulty rates (`Easy` / `Medium` / `Hard`) without building an economy.
///
/// Spawned combat drones receive `UnlimitedSupplies` (unlimited ammo & power) when
/// `cfg.enemy_ai.spawner.unlimited_ammo_and_power` is enabled.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_spawner_enemy_ai(
    mut commands: Commands,
    time: Res<Time>,
    cfg: Res<GameConfig>,
    nav: Res<NavGrid>,
    mut sim_rng: ResMut<SimRng>,
    mut territory: ResMut<TerritoryState>,
    mut ai: ResMut<EnemyAiState>,
    drones_q: Query<(&Faction, &Drone, &Transform, &Health), With<Drone>>,
) {
    if cfg.enemy_ai.mode != EnemyAiMode::Spawner {
        return;
    }

    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    let preset = cfg.enemy_ai.spawner.preset(cfg.enemy_ai.difficulty);

    // Sync Red frontline stance with the active difficulty preset
    let red_front = territory.front_mut(Faction::Red);
    red_front.formation = PerimeterFormation::Arc;
    red_front.stance = preset.stance;

    // Locate Red's alive, non-disabled Hub and count live Red combat drones
    let mut red_hub_pos: Option<Vec2> = None;
    let mut live_red_combat = 0usize;
    for (faction, drone, tf, health) in drones_q.iter() {
        if *faction != Faction::Red || health.is_destroyed() {
            continue;
        }
        if drone.kind == DroneKind::Hub {
            if !health.is_disabled(&cfg.health) {
                red_hub_pos = Some(tf.translation.truncate());
            }
        } else if drone.kind.is_combat() {
            live_red_combat += 1;
        }
    }

    let Some(hub_pos) = red_hub_pos else {
        return;
    };

    ai.elapsed += dt;
    if ai.elapsed < preset.grace_period_secs {
        return;
    }

    let minutes_active = ((ai.elapsed - preset.grace_period_secs) / 60.0).max(0.0);
    let ramp =
        (1.0 + minutes_active * preset.ramp_per_minute).clamp(1.0, preset.max_ramp_mult.max(1.0));
    let unlimited = cfg.enemy_ai.spawner.unlimited_ammo_and_power;

    let spawn_red_combat =
        |commands: &mut Commands, sim_rng: &mut SimRng, kind: DroneKind, live_count: &mut usize| {
            if *live_count >= preset.max_combat_cap {
                return;
            }
            let body_r = kind.stats(&cfg).body_radius;
            let hub_r = cfg.drones.hub.body_radius.max(40.0);
            // Bias spawn angle toward the western (Blue-facing) semicircle around Red's Hub
            let angle = sim_rng.rng.random_range(0.0..std::f32::consts::TAU);
            let dist = hub_r + body_r + sim_rng.rng.random_range(26.0..58.0);
            let raw_pos = clamp_to_map(hub_pos + Vec2::from_angle(angle) * dist, &cfg, 40.0);
            let pos = nav.nearest_clear_point(raw_pos, body_r, Some(hub_pos));

            let entity = spawn_drone(commands, &cfg, Faction::Red, kind, pos);
            if unlimited {
                let mut cu = CombatUnit::new(kind, kind.stats(&cfg).storage_capacity);
                cu.ammo = cu.max_ammo;
                cu.ready_to_deploy = true;
                commands.entity(entity).try_insert((cu, UnlimitedSupplies));
            }
            *live_count += 1;
        };

    // If already at cap, hold timers capped at the interval so spawning resumes promptly on losses
    let at_cap = live_red_combat >= preset.max_combat_cap;

    let light_iv = preset.light_interval_secs.max(0.5);
    ai.light_spawn_timer =
        (ai.light_spawn_timer + dt * ramp).min(if at_cap { light_iv } else { f32::INFINITY });
    while ai.light_spawn_timer >= light_iv && live_red_combat < preset.max_combat_cap {
        ai.light_spawn_timer -= light_iv;
        spawn_red_combat(
            &mut commands,
            &mut sim_rng,
            DroneKind::LightCombat,
            &mut live_red_combat,
        );
    }

    if ai.elapsed >= preset.heavy_unlock_secs {
        let heavy_iv = preset.heavy_interval_secs.max(1.0);
        ai.heavy_spawn_timer =
            (ai.heavy_spawn_timer + dt * ramp).min(if at_cap { heavy_iv } else { f32::INFINITY });
        while ai.heavy_spawn_timer >= heavy_iv && live_red_combat < preset.max_combat_cap {
            ai.heavy_spawn_timer -= heavy_iv;
            spawn_red_combat(
                &mut commands,
                &mut sim_rng,
                DroneKind::HeavyCombat,
                &mut live_red_combat,
            );
        }
    }

    if ai.elapsed >= preset.artillery_unlock_secs {
        let arty_iv = preset.artillery_interval_secs.max(1.0);
        ai.artillery_spawn_timer = (ai.artillery_spawn_timer + dt * ramp).min(if at_cap {
            arty_iv
        } else {
            f32::INFINITY
        });
        while ai.artillery_spawn_timer >= arty_iv && live_red_combat < preset.max_combat_cap {
            ai.artillery_spawn_timer -= arty_iv;
            spawn_red_combat(
                &mut commands,
                &mut sim_rng,
                DroneKind::Artillery,
                &mut live_red_combat,
            );
        }
    }
}
