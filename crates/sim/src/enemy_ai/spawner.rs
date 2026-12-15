use bevy::prelude::*;
use rand::RngExt;

use crate::config::{EnemyAiMode, GameConfig, SpawnerPresetConfig};
use crate::core::SimRng;
use crate::enemy_ai::EnemyAiState;
use crate::map::{clamp_to_map, spawn_drone};
use crate::nav::NavGrid;
use crate::types::*;

/// Temporary fake-economy combat wave spawner for Red (when `cfg.enemy_ai.mode == Spawner`)
/// and optionally for Blue (when `cfg.enemy_ai.spawner.blue_spawner_enabled == true`, for testing).
///
/// Both factions share the active difficulty preset (`Easy` / `Medium` / `Hard`) and
/// `unlimited_ammo_and_power` setting. Red battle groups are directed by `run_red_battle_group_ai`;
/// Blue battle groups keep whatever Hold/Retreat lines and stances the player selects.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_spawner_enemy_ai(
    mut commands: Commands,
    time: Res<Time>,
    cfg: Res<GameConfig>,
    nav: Res<NavGrid>,
    mut sim_rng: ResMut<SimRng>,
    mut ai: ResMut<EnemyAiState>,
    drones_q: Query<(&Faction, &Drone, &Transform, &Health), With<Drone>>,
) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    let run_red = cfg.enemy_ai.mode == EnemyAiMode::Spawner;
    let run_blue = cfg.enemy_ai.spawner.blue_spawner_enabled;
    if !run_red && !run_blue {
        return;
    }

    let ai = &mut *ai;
    let preset = cfg.enemy_ai.spawner.preset(cfg.enemy_ai.difficulty);

    let mut red_hub_pos: Option<Vec2> = None;
    let mut blue_hub_pos: Option<Vec2> = None;
    for (faction, drone, tf, health) in drones_q.iter() {
        if health.is_destroyed() || drone.kind != DroneKind::Hub || health.is_disabled(&cfg.health)
        {
            continue;
        }
        match *faction {
            Faction::Red => red_hub_pos = Some(tf.translation.truncate()),
            Faction::Blue => blue_hub_pos = Some(tf.translation.truncate()),
        }
    }

    if run_red && let Some(hub_pos) = red_hub_pos {
        step_faction_spawner(
            &mut commands,
            Faction::Red,
            hub_pos,
            dt,
            preset,
            &cfg,
            &nav,
            &mut sim_rng,
            &mut ai.elapsed,
            &mut ai.light_spawn_timer,
            &mut ai.heavy_spawn_timer,
            &mut ai.artillery_spawn_timer,
        );
    }

    if run_blue && let Some(hub_pos) = blue_hub_pos {
        step_faction_spawner(
            &mut commands,
            Faction::Blue,
            hub_pos,
            dt,
            preset,
            &cfg,
            &nav,
            &mut sim_rng,
            &mut ai.blue_elapsed,
            &mut ai.blue_light_spawn_timer,
            &mut ai.blue_heavy_spawn_timer,
            &mut ai.blue_artillery_spawn_timer,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn step_faction_spawner(
    commands: &mut Commands,
    faction: Faction,
    hub_pos: Vec2,
    dt: f32,
    preset: &SpawnerPresetConfig,
    cfg: &GameConfig,
    nav: &NavGrid,
    sim_rng: &mut SimRng,
    elapsed: &mut f32,
    light_timer: &mut f32,
    heavy_timer: &mut f32,
    artillery_timer: &mut f32,
) {
    *elapsed += dt;
    if *elapsed < preset.grace_period_secs {
        return;
    }

    let minutes_active = ((*elapsed - preset.grace_period_secs) / 60.0).max(0.0);
    let ramp =
        (1.0 + minutes_active * preset.ramp_per_minute).clamp(1.0, preset.max_ramp_mult.max(1.0));
    let unlimited = cfg.enemy_ai.spawner.unlimited_ammo_and_power;

    let spawn_unit = |commands: &mut Commands, sim_rng: &mut SimRng, kind: DroneKind| {
        let body_r = kind.stats(cfg).body_radius;
        let hub_r = cfg.drones.hub.body_radius.max(40.0);
        let angle = sim_rng.rng.random_range(0.0..std::f32::consts::TAU);
        let dist = hub_r + body_r + sim_rng.rng.random_range(26.0..58.0);
        let raw_pos = clamp_to_map(hub_pos + Vec2::from_angle(angle) * dist, cfg, 40.0);
        let pos = nav.nearest_clear_point(raw_pos, body_r, Some(hub_pos));

        let entity = spawn_drone(commands, cfg, faction, kind, pos);
        if unlimited {
            let mut cu = CombatUnit::new(kind, kind.stats(cfg).storage_capacity);
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            commands.entity(entity).try_insert((cu, UnlimitedSupplies));
        }
    };

    let light_iv = preset.light_interval_secs.max(0.5);
    *light_timer += dt * ramp;
    while *light_timer >= light_iv {
        *light_timer -= light_iv;
        spawn_unit(commands, sim_rng, DroneKind::LightCombat);
    }

    if *elapsed >= preset.heavy_unlock_secs {
        let heavy_iv = preset.heavy_interval_secs.max(1.0);
        *heavy_timer += dt * ramp;
        while *heavy_timer >= heavy_iv {
            *heavy_timer -= heavy_iv;
            spawn_unit(commands, sim_rng, DroneKind::HeavyCombat);
        }
    }

    if *elapsed >= preset.artillery_unlock_secs {
        let arty_iv = preset.artillery_interval_secs.max(1.0);
        *artillery_timer += dt * ramp;
        while *artillery_timer >= arty_iv {
            *artillery_timer -= arty_iv;
            spawn_unit(commands, sim_rng, DroneKind::Artillery);
        }
    }
}
