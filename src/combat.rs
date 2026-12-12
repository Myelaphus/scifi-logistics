use bevy::prelude::*;
use rand::RngExt;

use crate::config::GameConfig;
use crate::fog::FogOfWar;
use crate::map::{clamp_to_map, MatchEntity};
use crate::nav::{steer_with_nav, NavGrid, NavPath};
use crate::types::*;

pub struct CombatPlugin;

impl Plugin for CombatPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (
                move_combat_units,
                run_combat_firing,
                update_projectiles_and_explosions,
                cleanup_destroyed_drones_and_check_victory,
            )
                .chain(),
        );
    }
}

fn move_combat_units(
    time: Res<Time>,
    sim: Res<SimSpeed>,
    outcome: Res<MatchOutcome>,
    cfg: Res<GameConfig>,
    nav: Res<NavGrid>,
    mut q: Query<
        (
            &Drone,
            &mut Transform,
            &Health,
            &Power,
            &CombatUnit,
            &mut MovementFlag,
            &mut NavPath,
        ),
        Without<CarriedBy>,
    >,
) {
    if sim.paused || *outcome != MatchOutcome::Playing {
        return;
    }
    let dt = time.delta_secs() * sim.multiplier;

    for (drone, mut tf, health, power, combat, mut moved, mut nav_path) in q.iter_mut() {
        if health.is_disabled(&cfg.health) || health.is_destroyed() || power.is_offline() {
            continue;
        }
        let Some(raw_target) = combat.move_target else {
            continue;
        };
        let pos = tf.translation.truncate();
        let stats = drone.kind.stats(&cfg);
        // If target is obstructed (e.g. a building was just placed there), settle at next best clear point
        let target = if combat.trench.is_some() {
            raw_target
        } else {
            nav.nearest_clear_point(raw_target, stats.body_radius, Some(pos))
        };
        let dist = pos.distance(target);
        if dist <= 10.0 {
            nav_path.waypoints.clear();
            nav_path.stuck_timer = 0.0;
            nav_path.sidestep_timer = 0.0;
            continue;
        }
        let speed = stats.speed * health.mobility_multiplier(&cfg.health);
        let (next, dir) = steer_with_nav(
            &nav,
            &mut nav_path,
            pos,
            target,
            speed,
            dt,
            &cfg,
            stats.body_radius,
        );
        tf.translation.x = next.x;
        tf.translation.y = next.y;
        if dir.length_squared() > 0.001 {
            tf.rotation = Quat::from_rotation_z(dir.y.atan2(dir.x));
        }
        moved.moved = true;
    }
}

#[derive(Clone)]
struct TargetSnap {
    faction: Faction,
    pos: Vec2,
    is_structure: bool,
    is_disabled: bool,
    is_trench: bool,
}

fn run_combat_firing(
    mut commands: Commands,
    time: Res<Time>,
    sim: Res<SimSpeed>,
    outcome: Res<MatchOutcome>,
    cfg: Res<GameConfig>,
    fog: Res<FogOfWar>,
    bldg_targets_q: Query<
        (Entity, &Faction, &Building, &Transform, &Health),
        Without<CombatUnit>,
    >,
    hub_targets_q: Query<
        (Entity, &Faction, &Transform, &Health, &HubState),
        (With<Drone>, Without<CombatUnit>),
    >,
    other_drones_q: Query<
        (Entity, &Faction, &Drone, &Transform, &Health),
        (Without<HubState>, Without<CombatUnit>),
    >,
    mut shooters_q: Query<(
        Entity,
        &Faction,
        &Drone,
        &mut Transform,
        &mut Health,
        &Power,
        &mut CombatUnit,
        Option<&CarriedBy>,
    )>,
) {
    if sim.paused || *outcome != MatchOutcome::Playing {
        return;
    }
    let dt = time.delta_secs() * sim.multiplier;
    let mut rng = rand::rng();

    // Snapshot potential targets (units + buildings + hubs)
    let mut targets: Vec<TargetSnap> = Vec::new();
    for (_, f, b, tf, h) in bldg_targets_q.iter() {
        if !h.is_destroyed() {
            targets.push(TargetSnap {
                faction: *f,
                pos: tf.translation.truncate(),
                is_structure: true,
                is_disabled: false,
                is_trench: b.kind == BuildingKind::Trench,
            });
        }
    }
    for (_, f, tf, h, hs) in hub_targets_q.iter() {
        if !h.is_destroyed() {
            targets.push(TargetSnap {
                faction: *f,
                pos: tf.translation.truncate(),
                // Deployed Hub counts as a structure (design.txt L54)
                is_structure: hs.mode == HubMode::Building,
                is_disabled: h.is_disabled(&cfg.health),
                is_trench: false,
            });
        }
    }
    for (_, f, _d, tf, h) in other_drones_q.iter() {
        if !h.is_destroyed() {
            targets.push(TargetSnap {
                faction: *f,
                pos: tf.translation.truncate(),
                is_structure: false,
                is_disabled: h.is_disabled(&cfg.health),
                is_trench: false,
            });
        }
    }
    for (_, f, _d, tf, h, _, _, _) in shooters_q.iter() {
        if !h.is_destroyed() {
            targets.push(TargetSnap {
                faction: *f,
                pos: tf.translation.truncate(),
                is_structure: false,
                is_disabled: h.is_disabled(&cfg.health),
                is_trench: false,
            });
        }
    }

    for (_entity, faction, drone, mut tf, mut health, power, mut combat, carried) in
        shooters_q.iter_mut()
    {
        if combat.fire_cooldown > 0.0 {
            combat.fire_cooldown = (combat.fire_cooldown - dt).max(0.0);
        }
        if carried.is_some()
            || health.is_disabled(&cfg.health)
            || health.is_destroyed()
            || power.is_offline()
            || combat.ammo < 1.0
            || combat.fire_cooldown > 0.0
        {
            continue;
        }

        let Some(weapon) = drone.kind.weapon_stats(&cfg) else {
            continue;
        };
        let eff_mult = health.combat_multiplier(&cfg.health);
        if eff_mult <= 0.0 {
            continue;
        }

        let my_pos = tf.translation.truncate();
        let my_faction = *faction;
        let can_hit_structures = drone.kind != DroneKind::LightCombat;

        let chosen_aim: Option<Vec2> = if drone.kind == DroneKind::Artillery {
            // Artillery fires at its designated sector when enemies are detected there OR continuous_fire is toggled (L122)
            if let Some(sector_pos) = combat.artillery_sector_target {
                let sector_radius = 160.0;
                let enemy_detected = targets.iter().any(|t| {
                    t.faction != my_faction
                        && !t.is_trench
                        && t.pos.distance(sector_pos) <= sector_radius
                        && fog.is_visible(my_faction, t.pos)
                });
                if (enemy_detected || combat.continuous_fire)
                    && my_pos.distance(sector_pos) <= weapon.range + 40.0
                {
                    let scatter = (1.0 - weapon.accuracy) * 110.0;
                    let jitter = Vec2::new(
                        rng.random_range(-scatter..=scatter),
                        rng.random_range(-scatter..=scatter),
                    );
                    Some(clamp_to_map(sector_pos + jitter, &cfg, 16.0))
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            // Light & Heavy combat drones: prioritize combat-effective enemies, then structures (Heavy only), then disabled enemies (L76, L123)
            let best = targets
                .iter()
                .filter(|t| {
                    t.faction != my_faction
                        && !t.is_trench
                        && (can_hit_structures || !t.is_structure)
                        && my_pos.distance(t.pos) <= weapon.range
                        && fog.is_visible(my_faction, t.pos)
                })
                .min_by(|a, b| {
                    let prio = |t: &TargetSnap| -> u8 {
                        if !t.is_structure && !t.is_disabled {
                            0 // combat-effective unit
                        } else if t.is_structure {
                            1 // enemy structure (Heavy only)
                        } else {
                            2 // disabled unit (only when no other target)
                        }
                    };
                    prio(a)
                        .cmp(&prio(b))
                        .then_with(|| my_pos.distance(a.pos).total_cmp(&my_pos.distance(b.pos)))
                });
            best.map(|t| t.pos)
        };

        let Some(aim_pos) = chosen_aim else {
            continue;
        };

        // Fire weapon!
        combat.ammo = (combat.ammo - 1.0).max(0.0);
        combat.fire_cooldown = 1.0 / (weapon.fire_rate * eff_mult).max(0.05);

        // Sustained combat wear (can escalate Nominal -> Minor -> Moderate -> Heavy disabled, L93)
        let wear_floor = health.max * 0.05;
        if health.current > wear_floor {
            health.current = (health.current - weapon.combat_wear_per_shot).max(wear_floor);
        }

        let base_dir = (aim_pos - my_pos).normalize_or_zero();
        let spread_rad = (1.0 - weapon.accuracy) * 0.28;
        let angle_err = if drone.kind == DroneKind::Artillery {
            0.0 // already scattered onto sector
        } else {
            rng.random_range(-spread_rad..=spread_rad)
        };
        let shot_dir = Vec2::from_angle(base_dir.y.atan2(base_dir.x) + angle_err);
        tf.rotation = Quat::from_rotation_z(shot_dir.y.atan2(shot_dir.x));

        let travel_dist = if weapon.explosion_radius > 0.0 {
            my_pos.distance(aim_pos).min(weapon.range + 45.0)
        } else {
            weapon.range * 1.15
        };
        let life = (travel_dist / weapon.projectile_speed.max(10.0)).max(0.08);

        commands.spawn((
            MatchEntity,
            Projectile {
                faction: my_faction,
                velocity: shot_dir * weapon.projectile_speed,
                damage: weapon.damage,
                explosion_radius: weapon.explosion_radius,
                target_pos: aim_pos,
                remaining_life: life,
                can_hit_structures,
                is_indirect: weapon.explosion_radius > 0.0,
                size: weapon.projectile_size,
            },
            Transform::from_xyz(my_pos.x, my_pos.y, 8.0),
        ));
    }
}

fn update_projectiles_and_explosions(
    mut commands: Commands,
    time: Res<Time>,
    sim: Res<SimSpeed>,
    outcome: Res<MatchOutcome>,
    cfg: Res<GameConfig>,
    mut proj_q: Query<(Entity, &mut Transform, &mut Projectile)>,
    mut fx_q: Query<(Entity, &mut ExplosionFx)>,
    mut drones_q: Query<
        (
            Entity,
            &Faction,
            &Transform,
            &BodyRadius,
            &mut Health,
            Option<&HubState>,
            Option<&CombatUnit>,
        ),
        (With<Drone>, Without<Projectile>),
    >,
    mut bldgs_q: Query<
        (
            Entity,
            &Faction,
            &Building,
            &Transform,
            &BodyRadius,
            Option<&BodyHalfExtents>,
            &mut Health,
        ),
        (Without<Drone>, Without<Projectile>),
    >,
) {
    if sim.paused || *outcome != MatchOutcome::Playing {
        return;
    }
    let dt = time.delta_secs() * sim.multiplier;

    // Update explosion visual timers
    for (e, mut fx) in fx_q.iter_mut() {
        fx.timer -= dt;
        if fx.timer <= 0.0 {
            commands.entity(e).try_despawn();
        }
    }

    let direct_cover = cfg.buildings.trench.direct_cover_reduction;
    let indirect_cover = cfg.buildings.trench.indirect_cover_reduction;

    for (pe, mut ptf, mut proj) in proj_q.iter_mut() {
        let step = proj.velocity * dt;
        ptf.translation.x += step.x;
        ptf.translation.y += step.y;
        proj.remaining_life -= dt;
        let ppos = ptf.translation.truncate();

        if proj.is_indirect {
            // Artillery shell detonates at target or end of flight (damages friendly & enemy units, L66)
            if proj.remaining_life <= 0.0 || ppos.distance(proj.target_pos) <= 12.0 {
                let rad = proj.explosion_radius;
                for (_, _, dtf, dbr, mut dh, _, combat) in drones_q.iter_mut() {
                    let dist = dtf.translation.truncate().distance(ppos);
                    if dist <= rad + dbr.0 {
                        let falloff = (1.0 - (dist / (rad + dbr.0 + 1.0)) * 0.5).clamp(0.35, 1.0);
                        let cover = if combat.is_some_and(|c| c.trench.is_some()) {
                            1.0 - indirect_cover
                        } else {
                            1.0
                        };
                        dh.current -= proj.damage * falloff * cover;
                    }
                }
                for (_, _, bldg, btf, bbr, bhalf, mut bh) in bldgs_q.iter_mut() {
                    if bldg.kind == BuildingKind::Trench {
                        continue; // Trenches cannot be destroyed by pass-1 combat drones (L114)
                    }
                    let edge_dist = if let Some(h) = bhalf {
                        box_signed_distance(ppos, btf.translation.truncate(), h.0).max(0.0)
                    } else {
                        (btf.translation.truncate().distance(ppos) - bbr.0).max(0.0)
                    };
                    if edge_dist <= rad {
                        let falloff = (1.0 - (edge_dist / (rad + 1.0)) * 0.5).clamp(0.35, 1.0);
                        bh.current -= proj.damage * falloff;
                    }
                }
                commands.spawn((
                    MatchEntity,
                    ExplosionFx {
                        radius: rad,
                        timer: 0.35,
                        max_time: 0.35,
                    },
                    Transform::from_xyz(ppos.x, ppos.y, 9.0),
                ));
                commands.entity(pe).try_despawn();
            }
            continue;
        }

        // Direct-fire hit detection against enemy units & structures
        let mut hit = false;
        for (_, dfaction, dtf, dbr, mut dh, hub_state, combat) in drones_q.iter_mut() {
            if *dfaction == proj.faction || dh.is_destroyed() {
                continue;
            }
            let is_hub_structure = hub_state.is_some_and(|h| h.mode == HubMode::Building);
            if is_hub_structure && !proj.can_hit_structures {
                continue;
            }
            if dtf.translation.truncate().distance(ppos) <= dbr.0 + proj.size {
                let cover = if combat.is_some_and(|c| c.trench.is_some()) {
                    1.0 - direct_cover
                } else {
                    1.0
                };
                dh.current -= proj.damage * cover;
                hit = true;
                break;
            }
        }

        if !hit && proj.can_hit_structures {
            for (_, bfaction, bldg, btf, bbr, bhalf, mut bh) in bldgs_q.iter_mut() {
                if *bfaction == proj.faction || bldg.kind == BuildingKind::Trench || bh.is_destroyed()
                {
                    continue;
                }
                let hit_bldg = if let Some(h) = bhalf {
                    box_signed_distance(ppos, btf.translation.truncate(), h.0) <= proj.size
                } else {
                    btf.translation.truncate().distance(ppos) <= bbr.0 + proj.size
                };
                if hit_bldg {
                    bh.current -= proj.damage;
                    hit = true;
                    break;
                }
            }
        }

        if hit || proj.remaining_life <= 0.0 {
            commands.entity(pe).try_despawn();
        }
    }
}

fn cleanup_destroyed_drones_and_check_victory(
    mut commands: Commands,
    cfg: Res<GameConfig>,
    mut outcome: ResMut<MatchOutcome>,
    mut control: ResMut<PlayerControl>,
    drones_q: Query<(Entity, &Faction, &Drone, &Health)>,
) {
    if *outcome != MatchOutcome::Playing {
        return;
    }

    let mut blue_hub_alive = false;
    let mut red_hub_alive = false;

    for (entity, faction, drone, health) in drones_q.iter() {
        if drone.kind == DroneKind::Hub {
            // Victory when opponent's Hub reaches Heavy damage or greater (design.txt L126)
            let defeated = health.is_disabled(&cfg.health) || health.is_destroyed();
            match faction {
                Faction::Blue => {
                    if !defeated {
                        blue_hub_alive = true;
                    }
                }
                Faction::Red => {
                    if !defeated {
                        red_hub_alive = true;
                    }
                }
            }
        }

        if health.is_destroyed() {
            if control.selected == Some(entity) {
                control.selected = None;
            }
            if control.assigning_transport == Some(entity) {
                control.assigning_transport = None;
            }
            if control.assigning_miner == Some(entity) {
                control.assigning_miner = None;
            }
            commands.entity(entity).try_despawn();
        }
    }

    if !red_hub_alive {
        *outcome = MatchOutcome::Victory(Faction::Blue);
    } else if !blue_hub_alive {
        *outcome = MatchOutcome::Victory(Faction::Red);
    }
}
