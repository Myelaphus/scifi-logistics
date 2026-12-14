use bevy::prelude::*;
use rand::RngExt;

use crate::battle_groups::{BattleGroupMember, BattleGroupsState, is_beyond_hold_line};
use crate::buildings::production::pick_decommission_bay_target;
use crate::config::GameConfig;
use crate::core::{MatchState, SimRng, SimSet};
use crate::fog::FogOfWar;
use crate::map::{MatchEntity, clamp_to_map, roll_drone_wreckage, spawn_wreckage_pile};
use crate::nav::{NavGrid, NavPath, steer_with_nav, steer_with_nav_filtered};
use crate::spatial::SpatialIndex;
use crate::territory::TerritoryState;
use crate::types::*;

pub struct CombatPlugin;

impl Plugin for CombatPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            FixedUpdate,
            (
                move_combat_units,
                run_combat_firing,
                update_projectiles_and_explosions,
            )
                .chain()
                .in_set(SimSet::Combat),
        )
        .add_systems(
            FixedUpdate,
            cleanup_destroyed_drones_and_check_victory.in_set(SimSet::Cleanup),
        );
    }
}

type CombatMoveQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static mut Transform,
        &'static Health,
        Option<&'static Power>,
        Option<&'static Fuel>,
        &'static mut CombatUnit,
        &'static mut MovementFlag,
        &'static mut NavPath,
        Has<UnlimitedSupplies>,
        (
            Has<MarkedForDecommission>,
            Has<OverCapDisabled>,
            Option<&'static BattleGroupMember>,
        ),
    ),
    Without<CarriedBy>,
>;

type ActiveSupplierQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static Health,
        &'static Fuel,
        &'static Inventory,
        &'static WorkerTask,
        Option<&'static FluidStorage>,
        Has<OverCapDisabled>,
    ),
    (Without<CombatUnit>, Without<CarriedBy>),
>;

type SupplyBuildingQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static Health,
        &'static PowerStatus,
        &'static Inventory,
        Option<&'static FluidStorage>,
        Option<&'static DemolitionOrder>,
        Option<&'static RecyclingPlantState>,
    ),
    Without<CombatUnit>,
>;

type SupplyHubQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Transform,
        &'static Health,
        &'static HubState,
        &'static Inventory,
    ),
    (With<Drone>, Without<CombatUnit>, Without<Building>),
>;

#[allow(clippy::too_many_arguments)]
fn move_combat_units(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    nav: Res<NavGrid>,
    territory: Option<Res<TerritoryState>>,
    battle_groups: Option<Res<BattleGroupsState>>,
    suppliers_q: ActiveSupplierQuery,
    depots_q: SupplyBuildingQuery,
    hubs_q: SupplyHubQuery,
    mut q: CombatMoveQuery,
) {
    let dt = time.delta_secs();

    // Collect Supply & Tanker drones currently servicing a target unit in range so that
    // combat units halt cleanly to receive ammo or Diesel fuel.
    let mut active_supply_drones: Vec<(Faction, Entity, Vec2, f32, bool, Inventory)> = Vec::new();
    for (sf, sd, stf, sh, sp, sinv, swt, sfluid, sover_cap) in suppliers_q.iter() {
        if sh.is_disabled(&cfg.health) || sh.is_destroyed() || sp.is_offline() || sover_cap {
            continue;
        }
        match swt.state {
            WorkerBehavior::ResupplyingUnit(target) if sd.kind == DroneKind::Supply => {
                let rad = sd.kind.stats(&cfg).service_radius * 0.95;
                active_supply_drones.push((
                    *sf,
                    target,
                    stf.translation.truncate(),
                    rad,
                    false,
                    *sinv,
                ));
            }
            WorkerBehavior::RefuelingUnit(target)
                if sd.kind == DroneKind::Tanker
                    && sfluid.is_some_and(|fl| fl.amount_of(FluidKind::Diesel) > 0.05) =>
            {
                let rad = sd.kind.stats(&cfg).service_radius * 0.95;
                active_supply_drones.push((
                    *sf,
                    target,
                    stf.translation.truncate(),
                    rad,
                    true,
                    *sinv,
                ));
            }
            _ => {}
        }
    }

    for (
        entity,
        faction,
        drone,
        mut tf,
        health,
        power,
        fuel,
        mut combat,
        mut moved,
        mut nav_path,
        unlimited,
        (marked_decomm, over_cap, bg_member),
    ) in q.iter_mut()
    {
        if unlimited {
            combat.ammo = combat.max_ammo;
            combat.ready_to_deploy = true;
            combat.resupplying = false;
        }
        if health.is_disabled(&cfg.health)
            || health.is_destroyed()
            || drone_is_offline(power, fuel)
            || over_cap
        {
            combat.resupplying = false;
            continue;
        }
        let energy_frac = drone_energy_fraction(power, fuel);
        let pos = tf.translation.truncate();

        // Marked combat units drive directly to a friendly Recycling Plant's decommissioning bay
        // (queuing outside if busy), skipping frontline/resupply logic.
        if marked_decomm {
            combat.resupplying = false;
            combat.trench = None;
            let friendly_rps: Vec<(Entity, Vec2, bool)> = depots_q
                .iter()
                .filter(|(_, df, db, _, dh, _, _, _, demo, _)| {
                    **df == *faction
                        && !dh.is_destroyed()
                        && demo.is_none()
                        && db.kind == BuildingKind::RecyclingPlant
                })
                .map(|(de, _, _, dtf, _, _, _, _, _, rp)| {
                    (
                        de,
                        dtf.translation.truncate(),
                        rp.is_some_and(|st| st.decommission_busy()),
                    )
                })
                .collect();
            if let Some((target, bay_open)) =
                pick_decommission_bay_target(entity, pos, &friendly_rps, &cfg)
            {
                let stop_dist = if bay_open { 8.0 } else { 18.0 };
                if pos.distance(target) > stop_dist {
                    let stats = drone.kind.stats(&cfg);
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
                } else {
                    nav_path.waypoints.clear();
                    nav_path.stuck_timer = 0.0;
                }
            }
            continue;
        }

        // Check if a Supply or Tanker Drone is actively servicing this unit within range
        let serviced_by_drone = !unlimited
            && active_supply_drones
                .iter()
                .any(|(sf, tgt, spos, rad, is_tanker, sinv)| {
                    if *sf != *faction || *tgt != entity || pos.distance(*spos) > *rad {
                        return false;
                    }
                    if *is_tanker {
                        drone.kind.uses_diesel() && energy_frac < 0.96
                    } else {
                        let wants_bat = drone.kind.uses_battery_packs()
                            && energy_frac < 0.65
                            && sinv.amount(ResourceKind::BatteryPack) >= 1.0;
                        let wants_ammo =
                            combat.ammo_fraction() < 0.96 && sinv.amount(combat.ammo_kind) > 0.05;
                        wants_bat || wants_ammo
                    }
                });

        // Check if unit needs supplies from an in-range friendly Depot, Supply Cache, Hub (ammo only), or Fueling Station bay
        let wants_battery_now =
            !unlimited && drone.kind.uses_battery_packs() && energy_frac <= 0.55;
        let wants_ammo_now = !unlimited
            && (!combat.ready_to_deploy
                || combat.ammo_fraction() < 0.35
                || (combat.resupplying && combat.ammo_fraction() < 0.95));
        let wants_diesel_now = !unlimited
            && drone.kind.uses_diesel()
            && (energy_frac <= 0.40 || (combat.resupplying && energy_frac < 0.95));

        let mut serviced_by_structure = false;
        if wants_battery_now || wants_ammo_now || wants_diesel_now {
            let bay_r = cfg.map.build_grid_size * 0.55;
            for (_, df, db, dtf, dh, _dps, dinv, dfluid, _, _) in depots_q.iter() {
                if *df != *faction || dh.is_destroyed() {
                    continue;
                }
                let dpos = dtf.translation.truncate();
                match db.kind {
                    BuildingKind::AmmoDepot | BuildingKind::SupplyCache => {
                        let rad = db.kind.stats(&cfg).service_radius;
                        if pos.distance(dpos) <= rad
                            && ((wants_battery_now
                                && dinv.amount(ResourceKind::BatteryPack) >= 1.0)
                                || (wants_ammo_now && dinv.amount(combat.ammo_kind) >= 0.2))
                        {
                            serviced_by_structure = true;
                            break;
                        }
                    }
                    BuildingKind::FuelingStation
                        if wants_diesel_now
                            && dfluid.is_some_and(|fl| fl.amount_of(FluidKind::Diesel) >= 0.1)
                            && BuildingKind::fueling_bay_slots(dpos, &cfg)
                                .iter()
                                .any(|&bp| pos.distance(bp) <= bay_r) =>
                    {
                        serviced_by_structure = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
        if !serviced_by_structure && wants_ammo_now {
            for (hf, htf, hh, hs, hinv) in hubs_q.iter() {
                if *hf != *faction || hh.is_destroyed() || hs.mode != HubMode::Building {
                    continue;
                }
                if pos.distance(htf.translation.truncate()) <= cfg.power.hub_service_radius
                    && hinv.amount(combat.ammo_kind) >= 0.2
                {
                    serviced_by_structure = true;
                    break;
                }
            }
        }

        if serviced_by_drone || serviced_by_structure {
            combat.resupplying = true;
            nav_path.waypoints.clear();
            nav_path.stuck_timer = 0.0;
            nav_path.sidestep_timer = 0.0;
            continue;
        }
        combat.resupplying = false;

        let Some(raw_target) = combat.move_target else {
            continue;
        };
        let stats = drone.kind.stats(&cfg);

        // If this unit's battle group has a Hold line and the army is in Hold or Retreat stance,
        // everything beyond that Hold line is treated as hostile territory — units must NEVER
        // cross past the Hold line to get to another part of the line.
        let hold_constraint = if let (Some(terr), Some(bgs), Some(member)) =
            (territory.as_deref(), battle_groups.as_deref(), bg_member)
        {
            let front = terr.front(*faction);
            if matches!(front.stance, MovementStance::Hold | MovementStance::Retreat)
                && let Some(group) = bgs.group(*faction, member.group_id)
                && !group.hold_sector_line.is_empty()
            {
                Some((
                    front.normalized_front_dir(),
                    group.hold_sector_line.as_slice(),
                    group.hold_constraint_hash(front.stance),
                ))
            } else {
                None
            }
        } else {
            None
        };

        // If target is obstructed (e.g. a building or lake is there), settle at next best clear
        // point — strictly on the friendly side when constrained by a Hold line.
        let target = if combat.trench.is_some() {
            raw_target
        } else if let Some((fwd, hold_line, _)) = hold_constraint {
            let prefer_friendly = raw_target - fwd * 45.0;
            nav.nearest_clear_point_filtered(
                raw_target,
                stats.body_radius,
                Some(prefer_friendly),
                &|p| is_beyond_hold_line(p, fwd, hold_line, &cfg),
            )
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
        let (next, dir) = if let Some((fwd, hold_line, c_hash)) = hold_constraint {
            steer_with_nav_filtered(
                &nav,
                &mut nav_path,
                pos,
                target,
                speed,
                dt,
                &cfg,
                stats.body_radius,
                c_hash,
                &|p| is_beyond_hold_line(p, fwd, hold_line, &cfg),
                &|cur, nxt| (nxt - cur).dot(fwd) <= 0.1,
            )
        } else {
            steer_with_nav(
                &nav,
                &mut nav_path,
                pos,
                target,
                speed,
                dt,
                &cfg,
                stats.body_radius,
            )
        };
        tf.translation.x = next.x;
        tf.translation.y = next.y;
        if dir.length_squared() > 0.001 {
            tf.rotation = Quat::from_rotation_z(dir.y.atan2(dir.x));
        }
        moved.moved = true;
    }
}

/// Shared targeting gate for drones and turrets: aerial drones may only be targeted
/// by attackers with the `AntiAir` flag (`anti_air = true`).
#[inline]
pub fn can_target_aerial_status(attacker_anti_air: bool, target_is_aerial: bool) -> bool {
    !target_is_aerial || attacker_anti_air
}

#[derive(Clone)]
struct TargetSnap {
    faction: Faction,
    pos: Vec2,
    is_structure: bool,
    is_disabled: bool,
    is_trench: bool,
    is_aerial: bool,
}

type CombatBldgTargetQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static Health,
    ),
    Without<CombatUnit>,
>;
type CombatHubTargetQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Transform,
        &'static Health,
        &'static HubState,
    ),
    (With<Drone>, Without<CombatUnit>),
>;
type CombatOtherDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static Health,
    ),
    (Without<HubState>, Without<CombatUnit>),
>;
type CombatShooterQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static mut Transform,
        &'static mut Health,
        Option<&'static Power>,
        Option<&'static Fuel>,
        &'static mut CombatUnit,
        Option<&'static CarriedBy>,
        Has<UnlimitedSupplies>,
        Has<AntiAir>,
        Has<OverCapDisabled>,
    ),
>;

#[allow(clippy::too_many_arguments)]
fn run_combat_firing(
    mut commands: Commands,
    time: Res<Time>,
    cfg: Res<GameConfig>,
    fog: Res<FogOfWar>,
    mut sim_rng: ResMut<SimRng>,
    bldg_targets_q: CombatBldgTargetQuery,
    hub_targets_q: CombatHubTargetQuery,
    other_drones_q: CombatOtherDroneQuery,
    mut shooters_q: CombatShooterQuery,
) {
    let dt = time.delta_secs();
    let rng = &mut sim_rng.rng;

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
                is_aerial: false,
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
                is_aerial: false,
            });
        }
    }
    for (_, f, d, tf, h) in other_drones_q.iter() {
        if !h.is_destroyed() {
            targets.push(TargetSnap {
                faction: *f,
                pos: tf.translation.truncate(),
                is_structure: false,
                is_disabled: h.is_disabled(&cfg.health),
                is_trench: false,
                is_aerial: d.kind.is_aerial(),
            });
        }
    }
    for (_, f, d, tf, h, _, _, _, _, _, _, _) in shooters_q.iter() {
        if !h.is_destroyed() {
            targets.push(TargetSnap {
                faction: *f,
                pos: tf.translation.truncate(),
                is_structure: false,
                is_disabled: h.is_disabled(&cfg.health),
                is_trench: false,
                is_aerial: d.kind.is_aerial(),
            });
        }
    }

    for (
        _entity,
        faction,
        drone,
        mut tf,
        mut health,
        power,
        fuel,
        mut combat,
        carried,
        unlimited,
        has_anti_air,
        over_cap,
    ) in shooters_q.iter_mut()
    {
        if unlimited {
            combat.ammo = combat.max_ammo;
            combat.ready_to_deploy = true;
        }
        if combat.fire_cooldown > 0.0 {
            combat.fire_cooldown = (combat.fire_cooldown - dt).max(0.0);
        }
        if carried.is_some()
            || over_cap
            || health.is_disabled(&cfg.health)
            || health.is_destroyed()
            || drone_is_offline(power, fuel)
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
        let can_hit_air = has_anti_air || weapon.anti_air || drone.kind.is_anti_air(&cfg);

        let chosen_aim: Option<Vec2> = if drone.kind == DroneKind::Artillery {
            // Artillery fires at its designated sector when enemies are detected there OR continuous_fire is toggled (L122)
            if let Some(sector_pos) = combat.artillery_sector_target {
                let sector_radius = 160.0;
                let enemy_detected = targets.iter().any(|t| {
                    t.faction != my_faction
                        && !t.is_trench
                        && can_target_aerial_status(can_hit_air, t.is_aerial)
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
                        && can_target_aerial_status(can_hit_air, t.is_aerial)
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
        if !unlimited {
            combat.ammo = (combat.ammo - 1.0).max(0.0);
        }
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
                can_hit_air,
                is_indirect: weapon.explosion_radius > 0.0,
                size: weapon.projectile_size,
            },
            Transform::from_xyz(my_pos.x, my_pos.y, 8.0),
        ));
    }
}

type ProjBldgHealthQuery<'w, 's> =
    Query<'w, 's, &'static mut Health, (With<Building>, Without<Drone>, Without<Projectile>)>;

#[allow(clippy::too_many_arguments)]
fn update_projectiles_and_explosions(
    mut commands: Commands,
    time: Res<Time>,
    cfg: Res<GameConfig>,
    spatial: Res<SpatialIndex>,
    mut proj_q: Query<(Entity, &mut Transform, &mut Projectile)>,
    mut fx_q: Query<(Entity, &mut ExplosionFx)>,
    mut drones_q: Query<&mut Health, (With<Drone>, Without<Projectile>)>,
    mut bldgs_q: ProjBldgHealthQuery,
) {
    let dt = time.delta_secs();

    // Update explosion visual timers
    for (e, mut fx) in fx_q.iter_mut() {
        fx.timer -= dt;
        if fx.timer <= 0.0 {
            commands.entity(e).try_despawn();
        }
    }

    let direct_cover = cfg.buildings.trench.direct_cover_reduction;
    let indirect_cover = cfg.buildings.trench.indirect_cover_reduction;
    let max_drone_r = cfg.drones.hub.body_radius;

    for (pe, mut ptf, mut proj) in proj_q.iter_mut() {
        let step = proj.velocity * dt;
        ptf.translation.x += step.x;
        ptf.translation.y += step.y;
        proj.remaining_life -= dt;
        let ppos = ptf.translation.truncate();

        if proj.is_indirect {
            // Artillery shell detonates at target or end of flight (damages friendly & enemy units)
            if proj.remaining_life <= 0.0 || ppos.distance(proj.target_pos) <= 12.0 {
                let rad = proj.explosion_radius;
                spatial.for_each_drone_near(ppos, rad + max_drone_r + 8.0, |d| {
                    if d.is_aerial && !proj.can_hit_air {
                        return;
                    }
                    let dist = d.pos.distance(ppos);
                    if dist <= rad + d.radius
                        && let Ok(mut dh) = drones_q.get_mut(d.entity)
                    {
                        let falloff =
                            (1.0 - (dist / (rad + d.radius + 1.0)) * 0.5).clamp(0.35, 1.0);
                        let cover = if d.is_trenched {
                            1.0 - indirect_cover
                        } else {
                            1.0
                        };
                        dh.current -= proj.damage * falloff * cover;
                    }
                });
                spatial.for_each_building_near(ppos, rad + 8.0, |b| {
                    if b.kind == BuildingKind::Trench {
                        return;
                    }
                    let edge_dist = box_signed_distance(ppos, b.pos, b.half_extents).max(0.0);
                    if edge_dist <= rad
                        && let Ok(mut bh) = bldgs_q.get_mut(b.entity)
                    {
                        let falloff = (1.0 - (edge_dist / (rad + 1.0)) * 0.5).clamp(0.35, 1.0);
                        bh.current -= proj.damage * falloff;
                    }
                });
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

        // Direct-fire hit detection using spatial hash lookup
        let mut hit = false;
        spatial.for_each_drone_near(ppos, proj.size + max_drone_r + 4.0, |d| {
            if hit || d.faction == proj.faction {
                return;
            }
            if d.is_hub_building && !proj.can_hit_structures {
                return;
            }
            if d.is_aerial && !proj.can_hit_air {
                return;
            }
            if d.pos.distance(ppos) <= d.radius + proj.size
                && let Ok(mut dh) = drones_q.get_mut(d.entity)
                && !dh.is_destroyed()
            {
                let cover = if d.is_trenched {
                    1.0 - direct_cover
                } else {
                    1.0
                };
                dh.current -= proj.damage * cover;
                hit = true;
            }
        });

        if !hit && proj.can_hit_structures {
            spatial.for_each_building_near(ppos, proj.size + 4.0, |b| {
                if hit || b.faction == proj.faction || b.kind == BuildingKind::Trench {
                    return;
                }
                if box_signed_distance(ppos, b.pos, b.half_extents) <= proj.size
                    && let Ok(mut bh) = bldgs_q.get_mut(b.entity)
                    && !bh.is_destroyed()
                {
                    bh.current -= proj.damage;
                    hit = true;
                }
            });
        }

        if hit || proj.remaining_life <= 0.0 {
            commands.entity(pe).try_despawn();
        }
    }
}

type CleanupDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static Health,
        Option<&'static Inventory>,
        Option<&'static CombatUnit>,
    ),
>;

fn cleanup_destroyed_drones_and_check_victory(
    mut commands: Commands,
    cfg: Res<GameConfig>,
    mut sim_rng: ResMut<SimRng>,
    mut outcome: ResMut<MatchOutcome>,
    mut next_state: ResMut<NextState<MatchState>>,
    drones_q: CleanupDroneQuery,
) {
    if *outcome != MatchOutcome::Playing {
        return;
    }

    let mut blue_hub_alive = false;
    let mut red_hub_alive = false;

    for (entity, faction, drone, tf, health, inv_opt, combat_opt) in drones_q.iter() {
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
            let pos = tf.translation.truncate();
            let contents =
                roll_drone_wreckage(drone.kind, inv_opt, combat_opt, &cfg, &mut sim_rng.rng);
            spawn_wreckage_pile(&mut commands, &cfg, pos, contents);
            commands.entity(entity).try_despawn();
        }
    }

    if !red_hub_alive {
        *outcome = MatchOutcome::Victory(Faction::Blue);
        next_state.set(MatchState::Victory(Faction::Blue));
    } else if !blue_hub_alive {
        *outcome = MatchOutcome::Victory(Faction::Red);
        next_state.set(MatchState::Victory(Faction::Red));
    }
}
