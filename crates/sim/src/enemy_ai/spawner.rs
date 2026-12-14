use bevy::prelude::*;
use rand::RngExt;

use crate::config::{EnemyAiMode, GameConfig, SpawnerPresetConfig};
use crate::core::SimRng;
use crate::enemy_ai::EnemyAiState;
use crate::map::{clamp_to_map, spawn_drone};
use crate::nav::NavGrid;
use crate::territory::TerritoryState;
use crate::types::*;

/// Temporary fake-economy combat wave spawner for Red (when `cfg.enemy_ai.mode == Spawner`)
/// and optionally for Blue (when `cfg.enemy_ai.spawner.blue_spawner_enabled == true`, for testing).
///
/// Both factions share the active difficulty preset (`Easy` / `Medium` / `Hard`) and
/// `unlimited_ammo_and_power` setting. Red automatically uses `Arc` + `preset.stance`; Blue keeps
/// whatever formation and stance the player selects.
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
    let mut live_red_combat = 0usize;
    let mut live_blue_combat = 0usize;
    for (faction, drone, tf, health) in drones_q.iter() {
        if health.is_destroyed() {
            continue;
        }
        match *faction {
            Faction::Red => {
                if drone.kind == DroneKind::Hub {
                    if !health.is_disabled(&cfg.health) {
                        red_hub_pos = Some(tf.translation.truncate());
                    }
                } else if drone.kind.is_combat() {
                    live_red_combat += 1;
                }
            }
            Faction::Blue => {
                if drone.kind == DroneKind::Hub {
                    if !health.is_disabled(&cfg.health) {
                        blue_hub_pos = Some(tf.translation.truncate());
                    }
                } else if drone.kind.is_combat() {
                    live_blue_combat += 1;
                }
            }
        }
    }

    if run_red {
        // Sync Red frontline stance with the active difficulty preset
        let red_front = territory.front_mut(Faction::Red);
        red_front.formation = PerimeterFormation::Arc;
        red_front.stance = preset.stance;

        if let Some(hub_pos) = red_hub_pos {
            step_faction_spawner(
                &mut commands,
                Faction::Red,
                hub_pos,
                &mut live_red_combat,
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
    }

    if run_blue && let Some(hub_pos) = blue_hub_pos {
        step_faction_spawner(
            &mut commands,
            Faction::Blue,
            hub_pos,
            &mut live_blue_combat,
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
    live_combat: &mut usize,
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

    let spawn_unit =
        |commands: &mut Commands, sim_rng: &mut SimRng, kind: DroneKind, live_count: &mut usize| {
            if *live_count >= preset.max_combat_cap {
                return;
            }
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
            *live_count += 1;
        };

    let at_cap = *live_combat >= preset.max_combat_cap;

    let light_iv = preset.light_interval_secs.max(0.5);
    *light_timer = (*light_timer + dt * ramp).min(if at_cap { light_iv } else { f32::INFINITY });
    while *light_timer >= light_iv && *live_combat < preset.max_combat_cap {
        *light_timer -= light_iv;
        spawn_unit(commands, sim_rng, DroneKind::LightCombat, live_combat);
    }

    if *elapsed >= preset.heavy_unlock_secs {
        let heavy_iv = preset.heavy_interval_secs.max(1.0);
        *heavy_timer =
            (*heavy_timer + dt * ramp).min(if at_cap { heavy_iv } else { f32::INFINITY });
        while *heavy_timer >= heavy_iv && *live_combat < preset.max_combat_cap {
            *heavy_timer -= heavy_iv;
            spawn_unit(commands, sim_rng, DroneKind::HeavyCombat, live_combat);
        }
    }

    if *elapsed >= preset.artillery_unlock_secs {
        let arty_iv = preset.artillery_interval_secs.max(1.0);
        *artillery_timer =
            (*artillery_timer + dt * ramp).min(if at_cap { arty_iv } else { f32::INFINITY });
        while *artillery_timer >= arty_iv && *live_combat < preset.max_combat_cap {
            *artillery_timer -= arty_iv;
            spawn_unit(commands, sim_rng, DroneKind::Artillery, live_combat);
        }
    }
}
