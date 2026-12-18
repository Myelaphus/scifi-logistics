use bevy::prelude::*;
use rand::RngExt;

use crate::battle_groups::{BattleGroupMember, BattleGroupsState, FactionHoldFront};
use crate::buildings::production::pick_decommission_bay_target;
use crate::config::GameConfig;
use crate::core::{MatchState, SimRng, SimSet};
use crate::fog::FogOfWar;
use crate::map::{MatchEntity, clamp_to_map, roll_drone_wreckage, spawn_wreckage_pile};
use crate::nav::{
    AvoidanceQuery, FactionNavGrids, HoldFrontMaskCache, NavGrid, NavPath, compute_unit_avoidance,
    steer_with_nav_budget, steer_with_nav_budgeted, step_ground_kinematics,
};
use crate::perf::{PerfCollector, PerfScope};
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
            sync_embarked_troops_positions
                .in_set(SimSet::Physics)
                .after(crate::nav::resolve_collisions),
        )
        .add_systems(
            FixedUpdate,
            (
                sync_embarked_troops_lifecycle,
                cleanup_destroyed_drones_and_check_victory,
                consolidate_wreckage_piles,
            )
                .chain()
                .in_set(SimSet::Cleanup),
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
        (Has<UnlimitedSupplies>, Has<UnlimitedPower>),
        (
            Has<MarkedForDecommission>,
            Has<OverCapDisabled>,
            Has<AntiAir>,
            Option<&'static BattleGroupMember>,
            Option<&'static mut UnitKinematics>,
        ),
    ),
    (Without<CarriedBy>, Without<EmbarkedIn>),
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
pub(crate) fn move_combat_units(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    fog: Res<FogOfWar>,
    nav: Res<NavGrid>,
    faction_nav: Option<Res<FactionNavGrids>>,
    mut mask_cache: Option<ResMut<HoldFrontMaskCache>>,
    mut last_enemy_terr_ver: Local<(u64, u64)>,
    territory: Option<Res<TerritoryState>>,
    battle_groups: Option<Res<BattleGroupsState>>,
    spatial: Option<Res<SpatialIndex>>,
    suppliers_q: ActiveSupplierQuery,
    other_drones_q: CombatOtherDroneQuery,
    depots_q: SupplyBuildingQuery,
    hubs_q: SupplyHubQuery,
    mut q: CombatMoveQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimCombatMove));
    let dt = time.delta_secs();

    // Snapshot active (non-disabled, non-structure) drones for Light Combat engagement halts,
    // and all non-destroyed combat drones for close-to-goal occupied-slot settling.
    let mut light_engage_targets: Vec<(Faction, Vec2, bool)> = Vec::new();
    let mut combat_positions: Vec<(Entity, Faction, Vec2, f32)> = Vec::new();
    for (e, f, d, tf, h, ..) in q.iter() {
        if !h.is_destroyed() {
            let p = tf.translation.truncate();
            combat_positions.push((e, *f, p, d.kind.stats(&cfg).body_radius));
            if !h.is_disabled(&cfg.health) {
                light_engage_targets.push((*f, p, d.kind.is_aerial()));
            }
        }
    }
    for (_, f, d, tf, h) in other_drones_q.iter() {
        if !h.is_destroyed() && !h.is_disabled(&cfg.health) {
            light_engage_targets.push((*f, tf.translation.truncate(), d.kind.is_aerial()));
        }
    }
    for (f, tf, h, hs, _) in hubs_q.iter() {
        if hs.mode == HubMode::Vehicle && !h.is_destroyed() && !h.is_disabled(&cfg.health) {
            light_engage_targets.push((*f, tf.translation.truncate(), false));
        }
    }

    let blue_nav: &NavGrid = faction_nav.as_deref().map_or(&*nav, |fnv| &fnv.blue);
    let red_nav: &NavGrid = faction_nav.as_deref().map_or(&*nav, |fnv| &fnv.red);

    // Build unified faction-wide Hold fronts once per tick so every unit whose battle group is
    // in Hold/Retreat stance respects ALL holding friendly battle groups' Hold lines (never
    // cutting across a neighboring group's line into enemy fire) and transits cleanly behind them.
    let build_front = |fac: Faction, fnav: &NavGrid| -> Option<(FactionHoldFront, u64)> {
        let terr = territory.as_deref()?;
        let bgs = battle_groups.as_deref()?;
        let front = terr.front(fac);
        let enemy_hub_pos = terr.front(fac.enemy()).hub_pos;
        let hold_front = bgs.build_faction_hold_front_with_nav(
            fac,
            enemy_hub_pos,
            front.normalized_front_dir(),
            Some(fnav),
            &cfg,
        )?;
        let c_hash = bgs.faction_hold_constraint_hash_with_terrain(
            fac,
            fnav.impassable_terrain_tile_count() as u64,
        );
        Some((hold_front, c_hash))
    };
    let blue_hold_front = build_front(Faction::Blue, blue_nav);
    let red_hold_front = build_front(Faction::Red, red_nav);
    let rear_clearance = cfg.territory.heavy_offset_behind + 48.0;

    if let Some(t) = territory.as_deref() {
        let cur_vers = (t.blue_enemy_known_version, t.red_enemy_known_version);
        if last_enemy_terr_ver.0 != cur_vers.0 {
            last_enemy_terr_ver.0 = cur_vers.0;
            blue_nav.clear_corridor_cache();
        }
        if last_enemy_terr_ver.1 != cur_vers.1 {
            last_enemy_terr_ver.1 = cur_vers.1;
            red_nav.clear_corridor_cache();
        }
    }
    // Sync O(1) pre-rasterized Hold-front cell masks once per layout change so A* inner loops
    // avoid per-node segment-distance math.
    if let Some(cache) = mask_cache.as_deref_mut() {
        if let Some((ref hf, hash)) = blue_hold_front {
            cache.blue.sync(blue_nav, hf, hash, rear_clearance);
        }
        if let Some((ref hf, hash)) = red_hold_front {
            cache.red.sync(red_nav, hf, hash, rear_clearance);
        }
    }
    // Deterministic per-tick total A* expansion budget prevents worst-case herd-repath frame
    // freezes while still letting dozens of short paths repath in a single tick.
    let mut astar_budget: usize = 6_000;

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
        (unlimited_supplies, unlimited_power),
        (marked_decomm, over_cap, has_anti_air, bg_member, mut kin_opt),
    ) in q.iter_mut()
    {
        moved.moved = false;
        let stats = drone.kind.stats(&cfg);
        let unlimited_ammo = unlimited_supplies;
        let unlimited_energy = unlimited_supplies || unlimited_power;
        if unlimited_ammo {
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
            if let Some(kin) = kin_opt.as_deref_mut() {
                kin.decelerate_to_stop(stats.speed, stats.accel_time, dt);
            }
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
                let bay_dist = pos.distance(target);
                if bay_dist > stop_dist {
                    let own_speed = stats.speed * health.mobility_multiplier(&cfg.health);
                    let base_speed = if let Some(g) = bg_member
                        .and_then(|m| battle_groups.as_deref()?.group(*faction, m.group_id))
                        && combat.ready_to_deploy
                        && !combat.resupplying
                    {
                        let use_group_speed = if drone.kind == DroneKind::Commander {
                            !g.awaiting_commander_arrival
                        } else {
                            combat.joined_bg_formation || !g.had_commander
                        };
                        if use_group_speed && g.group_move_speed.is_finite() {
                            let base = own_speed.min(g.group_move_speed);
                            if drone.kind == DroneKind::Commander {
                                base * g.commander_cohesion_mult
                            } else {
                                base
                            }
                        } else {
                            own_speed
                        }
                    } else {
                        own_speed
                    };
                    let speed = base_speed * nav.ground_speed_multiplier_at(pos, &cfg);
                    let fnav = match *faction {
                        Faction::Blue => blue_nav,
                        Faction::Red => red_nav,
                    };
                    let (raw_next, nav_dir) = steer_with_nav_budget(
                        fnav,
                        &mut nav_path,
                        pos,
                        target,
                        speed,
                        dt,
                        &cfg,
                        stats.body_radius,
                        Some(&mut astar_budget),
                    );
                    if let (Some(kin), Some(prop)) =
                        (kin_opt.as_deref_mut(), drone.kind.propulsion())
                    {
                        let (avoid_dir, avoid_scale) = if nav_dir.length_squared() > 0.001
                            && let Some(sp) = spatial.as_deref()
                        {
                            compute_unit_avoidance(
                                &AvoidanceQuery {
                                    self_entity: entity,
                                    pos,
                                    body_radius: stats.body_radius,
                                    mass: stats.mass,
                                    desired_dir: nav_dir,
                                    desired_speed: speed,
                                    goal: target,
                                    ignore_entity: None,
                                    nav: fnav,
                                    spatial: sp,
                                },
                                &|_| false,
                            )
                        } else {
                            (nav_dir, 1.0)
                        };
                        let dist_stop =
                            if nav_path.waypoints.len() <= 1 && nav_path.macro_portals.is_empty() {
                                bay_dist
                            } else {
                                9999.0
                            };
                        let (next, is_pivoting) = step_ground_kinematics(
                            prop,
                            kin,
                            pos,
                            avoid_dir,
                            speed * avoid_scale,
                            dist_stop,
                            stats,
                            dt,
                            fnav,
                            &|_| false,
                            &cfg,
                        );
                        if is_pivoting {
                            nav_path.stuck_timer = 0.0;
                        }
                        tf.translation.x = next.x;
                        tf.translation.y = next.y;
                        tf.rotation = Quat::from_rotation_z(kin.facing);
                        moved.moved = next.distance_squared(pos) > 0.0001 || is_pivoting;
                    } else {
                        tf.translation.x = raw_next.x;
                        tf.translation.y = raw_next.y;
                        if nav_dir.length_squared() > 0.001 {
                            tf.rotation = Quat::from_rotation_z(nav_dir.y.atan2(nav_dir.x));
                        }
                        moved.moved = true;
                    }
                } else {
                    nav_path.waypoints.clear();
                    nav_path.stuck_timer = 0.0;
                    if let Some(kin) = kin_opt.as_deref_mut() {
                        kin.decelerate_to_stop(stats.speed, stats.accel_time, dt);
                    }
                }
            } else if let Some(kin) = kin_opt.as_deref_mut() {
                kin.decelerate_to_stop(stats.speed, stats.accel_time, dt);
            }
            continue;
        }

        // Check if a Supply or Tanker Drone is actively servicing this unit within range
        let serviced_by_drone =
            active_supply_drones
                .iter()
                .any(|(sf, tgt, spos, rad, is_tanker, sinv)| {
                    if *sf != *faction || *tgt != entity || pos.distance(*spos) > *rad {
                        return false;
                    }
                    if *is_tanker {
                        !unlimited_energy && drone.kind.uses_diesel() && energy_frac < 0.96
                    } else {
                        let wants_bat = !unlimited_energy
                            && drone.kind.uses_battery_packs()
                            && energy_frac < 0.65
                            && sinv.amount(ResourceKind::BatteryPack) >= 1.0;
                        let wants_ammo = !unlimited_ammo
                            && combat.ammo_fraction() < 0.99
                            && sinv.amount(combat.ammo_kind) > 0.05;
                        wants_bat || wants_ammo
                    }
                });

        // Check if unit needs supplies from an in-range friendly Depot, Supply Cache, Hub (ammo only), or Fueling Station bay
        let wants_battery_now =
            !unlimited_energy && drone.kind.uses_battery_packs() && energy_frac <= 0.55;
        let wants_ammo_now = !unlimited_ammo
            && (!combat.ready_to_deploy
                || combat.ammo_fraction() < 0.35
                || (combat.resupplying && combat.ammo_fraction() < 0.99));
        let wants_diesel_now = !unlimited_energy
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
            if let Some(kin) = kin_opt.as_deref_mut() {
                kin.decelerate_to_stop(stats.speed, stats.accel_time, dt);
            }
            continue;
        }
        combat.resupplying = false;

        let Some(raw_target) = combat.move_target else {
            if let Some(kin) = kin_opt.as_deref_mut() {
                kin.decelerate_to_stop(stats.speed, stats.accel_time, dt);
            }
            continue;
        };

        let unit_stance = bg_member
            .and_then(|m| battle_groups.as_deref()?.group(*faction, m.group_id))
            .map(|g| g.stance)
            .unwrap_or(MovementStance::Hold);

        // Light Combat and Commander drones must stop to fire (same light_gun weapon). When not
        // retreating, halt to engage any active visible target within weapon range, then resume.
        if matches!(drone.kind, DroneKind::LightCombat | DroneKind::Commander)
            && combat.ready_to_deploy
            && combat.ammo >= 1.0
        {
            let is_retreating = unit_stance == MovementStance::Retreat;
            if !is_retreating
                && let Some(weapon) = drone.kind.weapon_stats(&cfg)
                && health.combat_multiplier(&cfg.health) > 0.0
            {
                let can_hit_air = has_anti_air || weapon.anti_air || drone.kind.is_anti_air(&cfg);
                let has_target_in_range =
                    light_engage_targets.iter().any(|&(tf_fac, tpos, is_air)| {
                        tf_fac != *faction
                            && can_target_aerial_status(can_hit_air, is_air)
                            && pos.distance(tpos) <= weapon.range
                            && fog.is_visible(*faction, tpos)
                    });
                if has_target_in_range {
                    nav_path.stuck_timer = 0.0;
                    nav_path.sidestep_timer = 0.0;
                    moved.moved = false;
                    if let Some(kin) = kin_opt.as_deref_mut() {
                        kin.decelerate_to_stop(stats.speed, stats.accel_time, dt);
                    }
                    continue;
                }
            }
        }

        // If this faction has any active Hold lines, everything beyond the unified faction Hold
        // front is hostile territory — units must NEVER cross their own or any neighboring
        // friendly group's Hold line, and should transit behind holding troops until approaching
        // their own assigned slot.
        let hold_constraint = match faction {
            Faction::Blue => blue_hold_front.as_ref(),
            Faction::Red => red_hold_front.as_ref(),
        };

        // If target is obstructed (e.g. a building or lake is there), settle at next best clear
        // point — strictly on the friendly side when constrained by a Hold front.
        let target = if combat.trench.is_some() {
            raw_target
        } else if let Some((hold_front, _)) = hold_constraint {
            let prefer_friendly = raw_target - hold_front.nearest_normal(raw_target) * 45.0;
            nav.nearest_clear_point_filtered(
                raw_target,
                stats.body_radius,
                Some(prefer_friendly),
                &|p| hold_front.is_beyond(p),
            )
        } else {
            nav.nearest_clear_point(raw_target, stats.body_radius, Some(pos))
        };
        let in_bg_transit = !combat.on_frontline
            && bg_member
                .and_then(|m| battle_groups.as_deref()?.group(*faction, m.group_id))
                .is_some_and(|g| {
                    g.commander_count > 0 && !g.awaiting_commander_arrival && combat.ready_to_deploy
                });
        let stop_dist = if in_bg_transit && drone.kind != DroneKind::Commander {
            0.5
        } else {
            10.0
        };
        let dist = pos.distance(target);
        if dist <= stop_dist {
            nav_path.waypoints.clear();
            nav_path.stuck_timer = 0.0;
            nav_path.sidestep_timer = 0.0;
            if let Some(kin) = kin_opt.as_deref_mut() {
                kin.decelerate_to_stop(stats.speed, stats.accel_time, dt);
            }
            continue;
        }
        // If we are already holding right beside our assigned slot and another friendly combat
        // drone sits closer on top of that spot (or ties symmetrically with a lower entity index),
        // settle calmly instead of shoving or spinning in a binary-star orbit.
        let in_bg_mounting = bg_member
            .and_then(|m| battle_groups.as_deref()?.group(*faction, m.group_id))
            .is_some_and(|g| g.mounting_for_column);
        let slot_occ_dist =
            if (in_bg_transit || in_bg_mounting) && drone.kind != DroneKind::Commander {
                10.0
            } else {
                stats.body_radius * 3.0
            };
        if dist <= slot_occ_dist {
            let slot_occupied = combat_positions.iter().any(|&(e2, f2, p2, r2)| {
                if e2 == entity || f2 != *faction {
                    return false;
                }
                let d2 = p2.distance(target);
                let closer_or_tie =
                    d2 + 2.0 < dist || ((d2 - dist).abs() <= 2.0 && e2.index() < entity.index());
                d2 < stats.body_radius + r2 + 2.0
                    && closer_or_tie
                    && pos.distance(p2) <= stats.body_radius + r2 + 8.0
            });
            if slot_occupied {
                nav_path.waypoints.clear();
                nav_path.stuck_timer = 0.0;
                nav_path.sidestep_timer = 0.0;
                if let Some(kin) = kin_opt.as_deref_mut() {
                    kin.decelerate_to_stop(stats.speed, stats.accel_time, dt);
                }
                continue;
            }
        }
        let own_speed = stats.speed * health.mobility_multiplier(&cfg.health);
        let base_speed = if let Some(g) =
            bg_member.and_then(|m| battle_groups.as_deref()?.group(*faction, m.group_id))
            && combat.ready_to_deploy
            && !combat.resupplying
        {
            let use_group_speed = if drone.kind == DroneKind::Commander {
                !g.awaiting_commander_arrival
            } else {
                combat.joined_bg_formation || !g.had_commander
            };
            if use_group_speed && g.group_move_speed.is_finite() {
                let base = own_speed.min(g.group_move_speed);
                if drone.kind == DroneKind::Commander {
                    base * g.commander_cohesion_mult.min(g.commander_formation_mult)
                } else {
                    base
                }
            } else {
                own_speed
            }
        } else {
            own_speed
        };
        if base_speed <= 0.05 {
            // Commander paused briefly while escorts pull into crisp transit/column formation
            nav_path.stuck_timer = 0.0;
            nav_path.sidestep_timer = 0.0;
            moved.moved = false;
            if let Some(kin) = kin_opt.as_deref_mut() {
                kin.decelerate_to_stop(stats.speed, stats.accel_time, dt);
            }
            continue;
        }
        let speed = base_speed * nav.ground_speed_multiplier_at(pos, &cfg);
        let enemy = faction.enemy();
        let target_in_enemy = territory
            .as_deref()
            .is_some_and(|t| t.known_owner_at(*faction, target) == Some(enemy));
        let enemy_territory_cost: u32 = if target_in_enemy { 25 } else { 90 };
        let target_unexplored =
            fog.state_at(*faction, target) == crate::fog::FogCellState::Unexplored;
        let start_unexplored = fog.state_at(*faction, pos) == crate::fog::FogCellState::Unexplored;
        let penalize_unexplored = !target_unexplored && !start_unexplored;
        let danger_cost = |p: Vec2| -> u32 {
            if let Some(t) = territory.as_deref()
                && t.known_owner_at(*faction, p) == Some(enemy)
            {
                return enemy_territory_cost;
            }
            if penalize_unexplored
                && fog.state_at(*faction, p) == crate::fog::FogCellState::Unexplored
            {
                return 20;
            }
            0
        };
        let fnav = match *faction {
            Faction::Blue => blue_nav,
            Faction::Red => red_nav,
        };
        let faction_mask = mask_cache.as_deref().map(|c| match *faction {
            Faction::Blue => &c.blue,
            Faction::Red => &c.red,
        });
        let is_forb = |p: Vec2| -> bool {
            if let Some((hold_front, _)) = hold_constraint {
                if let Some(m) = faction_mask {
                    m.is_forbidden_exact(p, hold_front)
                } else {
                    hold_front.is_beyond(p)
                }
            } else {
                false
            }
        };
        let cmdr_anchoring_column = drone.kind == DroneKind::Commander
            && bg_member.is_some_and(|m| {
                battle_groups
                    .as_deref()
                    .and_then(|bgs| bgs.group(*faction, m.group_id))
                    .is_some_and(|g| g.in_column_march)
            });
        // While a Commander is intentionally pacing slowly (`commander_formation_mult < 0.85`)
        // to let its escorts form up, suppress NavPath's low-speed stuck/sidestep detector so
        // it never falsely sidesteps sideways off its march corridor.
        let cmdr_pacing_formation = drone.kind == DroneKind::Commander
            && bg_member.is_some_and(|m| {
                battle_groups
                    .as_deref()
                    .and_then(|bgs| bgs.group(*faction, m.group_id))
                    .is_some_and(|g| g.commander_formation_mult < 0.85)
            });
        if cmdr_pacing_formation {
            nav_path.stuck_timer = 0.0;
            nav_path.sidestep_timer = 0.0;
            nav_path.last_check_pos = pos;
        }
        let (raw_next, nav_dir) = if let Some((hold_front, c_hash)) = hold_constraint {
            let approach_r = match drone.kind {
                DroneKind::LightCombat => rear_clearance + 18.0,
                DroneKind::Ifv => rear_clearance + 10.0,
                DroneKind::HeavyCombat => 65.0,
                _ => 40.0,
            };
            let approach_r_sq = approach_r * approach_r;
            steer_with_nav_budgeted(
                fnav,
                &mut nav_path,
                pos,
                target,
                speed,
                dt,
                &cfg,
                stats.body_radius,
                *c_hash,
                &is_forb,
                &|cur, nxt| hold_front.allows_retreat_step(cur, nxt, is_forb(cur)),
                &|p| {
                    if p.distance_squared(target) <= approach_r_sq {
                        return 0;
                    }
                    let mut cost = danger_cost(p);
                    if let Some(m) = faction_mask {
                        if m.is_transit_band(p) {
                            cost = cost.saturating_add(30);
                        }
                    } else if hold_front.is_in_frontline_transit_band(p, rear_clearance) {
                        cost = cost.saturating_add(30);
                    }
                    cost
                },
                Some(&mut astar_budget),
            )
        } else {
            steer_with_nav_budgeted(
                fnav,
                &mut nav_path,
                pos,
                target,
                speed,
                dt,
                &cfg,
                stats.body_radius,
                0,
                &|_| false,
                &|_, _| false,
                &|p| {
                    if p.distance_squared(target) <= 80.0 * 80.0 {
                        0
                    } else {
                        danger_cost(p)
                    }
                },
                Some(&mut astar_budget),
            )
        };
        if let (Some(kin), Some(prop)) = (kin_opt.as_deref_mut(), drone.kind.propulsion()) {
            // While a Commander is anchoring a column march, its own tethered Artillery/Heavy
            // ranks ride directly in front of its nose; keep its heading steady along `nav_dir`
            // (paced by `commander_formation_mult`) instead of swerving sideways to flank them.
            let (avoid_dir, avoid_scale) = if !cmdr_anchoring_column
                && nav_dir.length_squared() > 0.001
                && let Some(sp) = spatial.as_deref()
            {
                compute_unit_avoidance(
                    &AvoidanceQuery {
                        self_entity: entity,
                        pos,
                        body_radius: stats.body_radius,
                        mass: stats.mass,
                        desired_dir: nav_dir,
                        desired_speed: speed,
                        goal: target,
                        ignore_entity: None,
                        nav: fnav,
                        spatial: sp,
                    },
                    &is_forb,
                )
            } else {
                (nav_dir, 1.0)
            };
            let dist_stop = if (in_bg_transit && drone.kind != DroneKind::Commander)
                || nav_path.waypoints.len() > 1
                || !nav_path.macro_portals.is_empty()
            {
                9999.0
            } else {
                dist
            };
            let (next, is_pivoting) = step_ground_kinematics(
                prop,
                kin,
                pos,
                avoid_dir,
                speed * avoid_scale,
                dist_stop,
                stats,
                dt,
                fnav,
                &is_forb,
                &cfg,
            );
            if is_pivoting {
                nav_path.stuck_timer = 0.0;
            }
            tf.translation.x = next.x;
            tf.translation.y = next.y;
            tf.rotation = Quat::from_rotation_z(kin.facing);
            moved.moved = next.distance_squared(pos) > 0.0001 || is_pivoting;
        } else {
            tf.translation.x = raw_next.x;
            tf.translation.y = raw_next.y;
            if nav_dir.length_squared() > 0.001 {
                tf.rotation = Quat::from_rotation_z(nav_dir.y.atan2(nav_dir.x));
            }
            moved.moved = raw_next.distance_squared(pos) > 0.0001;
        }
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
    (Without<CombatUnit>, Without<MountedWeapon>),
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
    (With<Drone>, Without<CombatUnit>, Without<MountedWeapon>),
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
    (
        Without<HubState>,
        Without<CombatUnit>,
        Without<MountedWeapon>,
    ),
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
        Has<EmbarkedIn>,
        Has<UnlimitedSupplies>,
        Has<AntiAir>,
        Has<OverCapDisabled>,
        Option<&'static MovementFlag>,
    ),
>;

type MountedWeaponShooterQuery<'w, 's> = Query<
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
        &'static mut MountedWeapon,
        Option<&'static CarriedBy>,
        Has<UnlimitedSupplies>,
        Has<AntiAir>,
        Has<OverCapDisabled>,
        Option<&'static MovementFlag>,
    ),
    (Without<CombatUnit>, Without<Building>, Without<HubState>),
>;

#[allow(clippy::too_many_arguments)]
fn run_combat_firing(
    mut commands: Commands,
    time: Res<Time>,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    fog: Res<FogOfWar>,
    mut sim_rng: ResMut<SimRng>,
    bldg_targets_q: CombatBldgTargetQuery,
    hub_targets_q: CombatHubTargetQuery,
    other_drones_q: CombatOtherDroneQuery,
    mut shooters_q: CombatShooterQuery,
    mut mounted_q: MountedWeaponShooterQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimCombatFire));
    let dt = time.delta_secs();
    let rng = &mut sim_rng.rng;

    // Snapshot potential targets (units + buildings + hubs)
    let mut targets: Vec<TargetSnap> = Vec::new();
    for (_, f, b, tf, h) in bldg_targets_q.iter() {
        if !h.is_destroyed() && b.kind.has_health() {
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
    for (_, f, d, tf, h, _, _, _, _, _, _, _, _) in mounted_q.iter() {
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
    for (_, f, d, tf, h, _, _, _, _, embarked, _, _, _, _) in shooters_q.iter() {
        if !h.is_destroyed() && !embarked {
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
        embarked,
        unlimited,
        has_anti_air,
        over_cap,
        moved_opt,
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
            || embarked
            || over_cap
            || health.is_disabled(&cfg.health)
            || health.is_destroyed()
            || drone_is_offline(power, fuel)
            || combat.ammo < 1.0
            || combat.fire_cooldown > 0.0
            || (matches!(
                drone.kind,
                DroneKind::LightCombat | DroneKind::Commander | DroneKind::Artillery
            ) && moved_opt.is_some_and(|m| m.moved))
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
        let can_hit_structures =
            !matches!(drone.kind, DroneKind::LightCombat | DroneKind::Commander);
        let can_hit_air = has_anti_air || weapon.anti_air || drone.kind.is_anti_air(&cfg);

        let chosen_aim: Option<Vec2> = if drone.kind == DroneKind::Artillery {
            // Artillery engages any visible enemy within its weapon range (covering the entirety
            // of the next sector), prioritizing combat units near its designated sector; when
            // `continuous_fire` is enabled with no visible target, it barrages `sector_pos`.
            let best_target = targets
                .iter()
                .filter(|t| {
                    t.faction != my_faction
                        && !t.is_trench
                        && can_target_aerial_status(can_hit_air, t.is_aerial)
                        && my_pos.distance(t.pos) <= weapon.range
                        && fog.is_visible(my_faction, t.pos)
                })
                .min_by(|a, b| {
                    let prio = |t: &TargetSnap| -> u8 {
                        if !t.is_structure && !t.is_disabled {
                            0
                        } else if t.is_structure {
                            1
                        } else {
                            2
                        }
                    };
                    let dist_key = |t: &TargetSnap| -> f32 {
                        combat
                            .artillery_sector_target
                            .map(|sp| t.pos.distance(sp))
                            .unwrap_or_else(|| my_pos.distance(t.pos))
                    };
                    prio(a)
                        .cmp(&prio(b))
                        .then_with(|| dist_key(a).total_cmp(&dist_key(b)))
                });
            let base_aim = if let Some(t) = best_target {
                Some(t.pos)
            } else if combat.continuous_fire
                && let Some(sector_pos) = combat.artillery_sector_target
                && my_pos.distance(sector_pos) <= weapon.range + 40.0
            {
                Some(sector_pos)
            } else {
                None
            };
            base_aim.map(|aim| {
                let scatter = (1.0 - weapon.accuracy) * 110.0;
                let jitter = Vec2::new(
                    rng.random_range(-scatter..=scatter),
                    rng.random_range(-scatter..=scatter),
                );
                clamp_to_map(aim + jitter, &cfg, 16.0)
            })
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
        if !moved_opt.is_some_and(|m| m.moved) {
            tf.rotation = Quat::from_rotation_z(shot_dir.y.atan2(shot_dir.x));
        }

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

    // Armed Support drones (`DroneKind::Apc` with `MountedWeapon`) fire defensively on visible
    // enemies within range using their Light Cannon / Light Shell.
    for (
        _entity,
        faction,
        drone,
        mut tf,
        mut health,
        power,
        fuel,
        mut weapon_state,
        carried,
        unlimited,
        has_anti_air,
        over_cap,
        moved_opt,
    ) in mounted_q.iter_mut()
    {
        if unlimited {
            weapon_state.ammo = weapon_state.max_ammo;
        }
        if weapon_state.fire_cooldown > 0.0 {
            weapon_state.fire_cooldown = (weapon_state.fire_cooldown - dt).max(0.0);
        }
        if carried.is_some()
            || over_cap
            || health.is_disabled(&cfg.health)
            || health.is_destroyed()
            || drone_is_offline(power, fuel)
            || weapon_state.ammo < 1.0
            || weapon_state.fire_cooldown > 0.0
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
        let can_hit_air = has_anti_air || weapon.anti_air || drone.kind.is_anti_air(&cfg);
        let best = targets
            .iter()
            .filter(|t| {
                t.faction != my_faction
                    && !t.is_trench
                    && can_target_aerial_status(can_hit_air, t.is_aerial)
                    && my_pos.distance(t.pos) <= weapon.range
                    && fog.is_visible(my_faction, t.pos)
            })
            .min_by(|a, b| {
                let prio = |t: &TargetSnap| -> u8 {
                    if !t.is_structure && !t.is_disabled {
                        0
                    } else if t.is_structure {
                        1
                    } else {
                        2
                    }
                };
                prio(a)
                    .cmp(&prio(b))
                    .then_with(|| my_pos.distance(a.pos).total_cmp(&my_pos.distance(b.pos)))
            });
        let Some(aim_pos) = best.map(|t| t.pos) else {
            continue;
        };
        if !unlimited {
            weapon_state.ammo = (weapon_state.ammo - 1.0).max(0.0);
        }
        weapon_state.fire_cooldown = 1.0 / (weapon.fire_rate * eff_mult).max(0.05);
        let wear_floor = health.max * 0.05;
        if health.current > wear_floor {
            health.current = (health.current - weapon.combat_wear_per_shot).max(wear_floor);
        }
        let base_dir = (aim_pos - my_pos).normalize_or_zero();
        let spread_rad = (1.0 - weapon.accuracy) * 0.28;
        let angle_err = rng.random_range(-spread_rad..=spread_rad);
        let shot_dir = Vec2::from_angle(base_dir.y.atan2(base_dir.x) + angle_err);
        if !moved_opt.is_some_and(|m| m.moved) {
            tf.rotation = Quat::from_rotation_z(shot_dir.y.atan2(shot_dir.x));
        }
        let travel_dist = weapon.range * 1.15;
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
                can_hit_structures: true,
                can_hit_air,
                is_indirect: false,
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
    perf: Option<Res<PerfCollector>>,
    spatial: Res<SpatialIndex>,
    mut proj_q: Query<(Entity, &mut Transform, &mut Projectile)>,
    mut fx_q: Query<(Entity, &mut ExplosionFx)>,
    mut drones_q: Query<&mut Health, (With<Drone>, Without<Projectile>)>,
    mut bldgs_q: ProjBldgHealthQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimCombatFire));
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
                    if b.kind == BuildingKind::Trench || !b.kind.has_health() {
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
                if hit
                    || b.faction == proj.faction
                    || b.kind == BuildingKind::Trench
                    || !b.kind.has_health()
                {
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

type EmbarkedPassengerQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static EmbarkedIn,
        &'static mut Transform,
        &'static mut Health,
        Option<&'static mut CombatUnit>,
        Option<&'static mut NavPath>,
    ),
    Without<TroopCarrier>,
>;

type EmbarkedCarrierLifecycleQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Transform,
        &'static Health,
        Option<&'static Power>,
        Option<&'static Fuel>,
        Has<OverCapDisabled>,
        Has<CarriedBy>,
        Option<&'static mut TroopCarrier>,
    ),
    With<TroopCarrier>,
>;

/// Keeps every embarked Light Combat drone's world position synced to its carrying IFV or APC.
fn sync_embarked_troops_positions(
    carriers_q: Query<&Transform, With<TroopCarrier>>,
    mut passengers_q: Query<(&EmbarkedIn, &mut Transform), Without<TroopCarrier>>,
) {
    for (emb, mut tf) in passengers_q.iter_mut() {
        if let Ok(ctf) = carriers_q.get(emb.0) {
            tf.translation.x = ctf.translation.x;
            tf.translation.y = ctf.translation.y;
        }
    }
}

/// Enforces IFV/APC passenger survival rules before destroyed drones are cleaned up:
/// - If a carrier is destroyed (or despawned), all embarked Light Combat drones are destroyed too.
/// - If a carrier is disabled (heavy damage), offline, over-cap, or hauled, all embarked Light
///   Combat drones dismount safely around the carrier.
fn sync_embarked_troops_lifecycle(
    mut commands: Commands,
    cfg: Res<GameConfig>,
    nav: Option<Res<NavGrid>>,
    mut carriers_q: EmbarkedCarrierLifecycleQuery,
    mut passengers_q: EmbarkedPassengerQuery,
) {
    let light_r = cfg.drones.light_combat.body_radius;
    let mut dismount_idx: std::collections::HashMap<Entity, usize> =
        std::collections::HashMap::new();
    let mut clear_carrier_state: Vec<Entity> = Vec::new();

    for (pe, emb, mut ptf, mut phealth, mut combat_opt, mut nav_opt) in passengers_q.iter_mut() {
        let carrier_e = emb.0;
        let Ok((_, ctf, chealth, cpower, cfuel, cover_cap, ccarried, _)) =
            carriers_q.get(carrier_e)
        else {
            phealth.current = 0.0;
            commands.entity(pe).try_despawn();
            continue;
        };
        if chealth.is_destroyed() {
            phealth.current = 0.0;
            commands.entity(pe).try_remove::<EmbarkedIn>();
            commands.entity(pe).try_despawn();
            continue;
        }
        let carrier_disabled = chealth.is_disabled(&cfg.health)
            || drone_is_offline(cpower, cfuel)
            || cover_cap
            || ccarried;
        if carrier_disabled {
            let idx = {
                let entry = dismount_idx.entry(carrier_e).or_insert(0);
                let cur = *entry;
                *entry += 1;
                cur
            };
            let cpos = ctf.translation.truncate();
            let angle = (idx as f32 / 8.0) * std::f32::consts::TAU;
            let raw = clamp_to_map(cpos + Vec2::from_angle(angle) * 32.0, &cfg, light_r + 8.0);
            let drop_pos = nav
                .as_deref()
                .map_or(raw, |n| n.nearest_clear_point(raw, light_r, Some(cpos)));
            ptf.translation.x = drop_pos.x;
            ptf.translation.y = drop_pos.y;
            commands.entity(pe).try_remove::<EmbarkedIn>();
            if let Some(ref mut c) = combat_opt {
                c.awaiting_apc_pickup = false;
                c.move_target = None;
            }
            if let Some(ref mut np) = nav_opt {
                np.waypoints.clear();
                np.macro_portals.clear();
                np.goal = None;
            }
            clear_carrier_state.push(carrier_e);
        }
    }

    for ce in clear_carrier_state {
        if let Ok((_, _, _, _, _, _, _, Some(mut tc))) = carriers_q.get_mut(ce) {
            tc.assigned_squad = None;
            tc.ferry_bg = None;
            tc.load_wait_timer = 0.0;
            tc.total_wait_timer = 0.0;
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
    perf: Option<Res<PerfCollector>>,
    mut sim_rng: ResMut<SimRng>,
    mut outcome: ResMut<MatchOutcome>,
    mut next_state: ResMut<NextState<MatchState>>,
    drones_q: CleanupDroneQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimCleanup));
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

/// Consolidates clustered wreckage `ResourcePile`s within `wreckage_merge_radius` into a single
/// pile (merging inventories) once a local cluster reaches `wreckage_merge_threshold`, saving
/// entity/render overhead and reducing visual clutter along contested battle lines.
fn consolidate_wreckage_piles(
    mut commands: Commands,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    mut recheck_after_merge: Local<bool>,
    mut piles_q: Query<(Entity, &mut Transform, &mut BodyRadius, &mut ResourcePile)>,
    mut workers_q: Query<&mut WorkerTask>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimCleanup));
    let has_new_wreckage = piles_q
        .iter_mut()
        .any(|(_, _, _, pile)| pile.is_added() && pile.is_wreckage);
    if !has_new_wreckage && !*recheck_after_merge {
        return;
    }
    *recheck_after_merge = false;

    let merge_r = cfg.health.wreckage_merge_radius.max(1.0);
    let merge_r_sq = merge_r * merge_r;
    let threshold = cfg.health.wreckage_merge_threshold.max(2) as u32;

    let mut items: Vec<(Entity, Vec2, u32)> = Vec::new();
    let mut total_weight = 0u32;
    for (e, tf, _, pile) in piles_q.iter() {
        if pile.is_wreckage && pile.amount > 0.05 {
            let w = pile.merged_count.max(1);
            total_weight = total_weight.saturating_add(w);
            items.push((e, tf.translation.truncate(), w));
        }
    }
    if items.len() < 2 || total_weight < threshold {
        return;
    }

    // Deterministic anchor ordering (oldest / lowest entity index survives)
    items.sort_by_key(|(e, _, _)| e.index());

    let mut grid: std::collections::HashMap<(i32, i32), Vec<usize>> =
        std::collections::HashMap::with_capacity(items.len());
    for (idx, &(_, pos, _)) in items.iter().enumerate() {
        let cx = (pos.x / merge_r).floor() as i32;
        let cy = (pos.y / merge_r).floor() as i32;
        grid.entry((cx, cy)).or_default().push(idx);
    }

    let mut absorbed = vec![false; items.len()];
    let mut merges: Vec<(Entity, Vec<Entity>)> = Vec::new();
    let mut redirect: std::collections::HashMap<Entity, Entity> = std::collections::HashMap::new();

    for i in 0..items.len() {
        if absorbed[i] {
            continue;
        }
        let (anchor_e, anchor_pos, anchor_w) = items[i];
        let cx = (anchor_pos.x / merge_r).floor() as i32;
        let cy = (anchor_pos.y / merge_r).floor() as i32;

        let mut nearby: Vec<usize> = Vec::new();
        let mut cluster_weight = anchor_w;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let Some(bucket) = grid.get(&(cx + dx, cy + dy)) else {
                    continue;
                };
                for &j in bucket {
                    if j <= i || absorbed[j] {
                        continue;
                    }
                    if items[j].1.distance_squared(anchor_pos) <= merge_r_sq {
                        nearby.push(j);
                        cluster_weight = cluster_weight.saturating_add(items[j].2);
                    }
                }
            }
        }

        if !nearby.is_empty() && cluster_weight >= threshold {
            nearby.sort_unstable();
            let mut victims = Vec::with_capacity(nearby.len());
            for j in nearby {
                absorbed[j] = true;
                let victim_e = items[j].0;
                redirect.insert(victim_e, anchor_e);
                victims.push(victim_e);
            }
            merges.push((anchor_e, victims));
        }
    }

    if merges.is_empty() {
        return;
    }
    *recheck_after_merge = true;

    let base_r = cfg.map.build_grid_size * 0.36;
    for (anchor_e, victims) in merges {
        let victim_piles: Vec<ResourcePile> = victims
            .iter()
            .filter_map(|&ve| piles_q.get(ve).ok().map(|(_, _, _, p)| *p))
            .collect();
        if let Ok((_, mut tf, mut br, mut anchor_pile)) = piles_q.get_mut(anchor_e) {
            for vp in &victim_piles {
                anchor_pile.merge_from(vp);
            }
            let scale_mult = (1.0
                + 0.14 * (anchor_pile.merged_count.saturating_sub(1) as f32).ln_1p())
            .min(1.45);
            let new_r = base_r * scale_mult;
            br.0 = new_r;
            tf.scale = Vec3::splat(new_r);
        }
        for victim_e in victims {
            commands.entity(victim_e).try_despawn();
        }
    }

    // Seamlessly redirect any in-flight workers/harvesters targeting an absorbed pile
    for mut task in workers_q.iter_mut() {
        match &mut task.state {
            WorkerBehavior::TransportPickup { source, .. }
            | WorkerBehavior::FetchingMetalForBuild { source, .. }
            | WorkerBehavior::FetchingCopperWireForBuild { source, .. }
            | WorkerBehavior::FetchingBatteryForWorker { source, .. } => {
                if let Some(&survivor) = redirect.get(source) {
                    *source = survivor;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle_groups::{BattleGroup, BattleGroupsState};
    use crate::core::DEFAULT_SIM_SEED;

    #[test]
    fn light_combat_must_stop_to_fire_and_cannot_fire_while_moving() {
        let cfg = GameConfig::load_from_disk();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(cfg.clone());
        let mut fog = FogOfWar::new(&cfg);
        fog.debug_reveal_all = true;
        app.insert_resource(fog);
        app.insert_resource(NavGrid::new(&cfg));
        app.insert_resource(SimRng::from_seed(DEFAULT_SIM_SEED));
        let terr = TerritoryState::new(&cfg);
        app.insert_resource(terr);
        let mut bgs = BattleGroupsState::new();
        let mut bg1 = BattleGroup::new(1, Faction::Blue);
        bg1.stance = MovementStance::Retreat;
        bgs.blue_groups.push(bg1);
        app.insert_resource(bgs);
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ));
        app.add_systems(Update, (move_combat_units, run_combat_firing).chain());
        app.update(); // prime Time::delta_secs() so the next tick advances by 100ms

        let light_range = cfg.weapons.light_gun.range;
        let start_pos = Vec2::new(0.0, 0.0);
        let enemy_pos = Vec2::new(light_range * 0.5, 0.0);

        let mut light_cu = CombatUnit::new(
            DroneKind::LightCombat,
            cfg.drones.light_combat.storage_capacity,
        );
        light_cu.ammo = light_cu.max_ammo;
        light_cu.ready_to_deploy = true;
        light_cu.move_target = Some(Vec2::new(-500.0, 0.0));
        let light_e = app
            .world_mut()
            .spawn((
                Faction::Blue,
                Drone {
                    kind: DroneKind::LightCombat,
                },
                Transform::from_translation(start_pos.extend(1.0)),
                Health::new(cfg.drones.light_combat.max_health),
                Power::new(cfg.drones.light_combat.max_power),
                light_cu,
                MovementFlag::default(),
                NavPath::default(),
                BattleGroupMember { group_id: 1 },
            ))
            .id();

        let mut heavy_cu = CombatUnit::new(
            DroneKind::HeavyCombat,
            cfg.drones.heavy_combat.storage_capacity,
        );
        heavy_cu.ammo = heavy_cu.max_ammo;
        heavy_cu.ready_to_deploy = true;
        heavy_cu.move_target = Some(Vec2::new(-500.0, 40.0));
        let heavy_e = app
            .world_mut()
            .spawn((
                Faction::Blue,
                Drone {
                    kind: DroneKind::HeavyCombat,
                },
                Transform::from_translation(Vec2::new(0.0, 40.0).extend(1.0)),
                Health::new(cfg.drones.heavy_combat.max_health),
                Fuel::new(cfg.drones.heavy_combat.max_power),
                heavy_cu,
                MovementFlag::default(),
                NavPath::default(),
                BattleGroupMember { group_id: 1 },
            ))
            .id();

        let enemy_e = app
            .world_mut()
            .spawn((
                Faction::Red,
                Drone {
                    kind: DroneKind::Worker,
                },
                Transform::from_translation(enemy_pos.extend(1.0)),
                Health::new(cfg.drones.worker.max_health),
            ))
            .id();

        // 1. Retreating Light Combat drone keeps moving and MUST NOT fire while moving;
        //    Heavy Combat drone moving simultaneously CAN still fire.
        app.update();
        let light_pos_after_retreat = app
            .world()
            .entity(light_e)
            .get::<Transform>()
            .unwrap()
            .translation
            .truncate();
        let light_ammo_after_retreat = app
            .world()
            .entity(light_e)
            .get::<CombatUnit>()
            .unwrap()
            .ammo;
        let light_max_ammo = app
            .world()
            .entity(light_e)
            .get::<CombatUnit>()
            .unwrap()
            .max_ammo;
        assert!(
            light_pos_after_retreat.x < start_pos.x - 1.0,
            "Retreating Light Combat drone should move toward retreat target"
        );
        assert!(
            (light_ammo_after_retreat - light_max_ammo).abs() < 0.001,
            "Moving Light Combat drone must NOT fire while moving (ammo={light_ammo_after_retreat}/{light_max_ammo})"
        );
        let heavy_ammo_after_retreat = app
            .world()
            .entity(heavy_e)
            .get::<CombatUnit>()
            .unwrap()
            .ammo;
        let heavy_max_ammo = app
            .world()
            .entity(heavy_e)
            .get::<CombatUnit>()
            .unwrap()
            .max_ammo;
        assert!(
            heavy_ammo_after_retreat < heavy_max_ammo - 0.5,
            "Heavy Combat drone should still be able to fire while moving"
        );

        // 2. Switching BG 1 to Hold with move_target still far away: Light Combat stops to fire!
        app.world_mut()
            .resource_mut::<BattleGroupsState>()
            .set_group_stance(Faction::Blue, 1, MovementStance::Hold);
        let pos_before_halt = app
            .world()
            .entity(light_e)
            .get::<Transform>()
            .unwrap()
            .translation
            .truncate();
        app.update();
        let pos_after_halt = app
            .world()
            .entity(light_e)
            .get::<Transform>()
            .unwrap()
            .translation
            .truncate();
        let light_moved = app
            .world()
            .entity(light_e)
            .get::<MovementFlag>()
            .unwrap()
            .moved;
        let light_ammo_after_halt = app
            .world()
            .entity(light_e)
            .get::<CombatUnit>()
            .unwrap()
            .ammo;
        assert!(
            !light_moved && pos_after_halt.distance(pos_before_halt) < 0.01,
            "Light Combat drone must halt when engaging an enemy in weapon range"
        );
        assert!(
            light_ammo_after_halt < light_max_ammo - 0.5,
            "Halted Light Combat drone must fire at enemy in range"
        );

        // 3. Once the enemy is destroyed, Light Combat drone resumes moving toward move_target
        app.world_mut()
            .entity_mut(enemy_e)
            .get_mut::<Health>()
            .unwrap()
            .current = 0.0;
        app.update();
        let pos_after_clear = app
            .world()
            .entity(light_e)
            .get::<Transform>()
            .unwrap()
            .translation
            .truncate();
        assert!(
            pos_after_clear.x < pos_after_halt.x - 1.0,
            "Light Combat drone should resume moving once enemies in range are cleared"
        );
    }

    #[test]
    fn artillery_must_stop_to_fire_and_cannot_fire_while_moving() {
        let cfg = GameConfig::load_from_disk();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(cfg.clone());
        let mut fog = FogOfWar::new(&cfg);
        fog.debug_reveal_all = true;
        app.insert_resource(fog);
        app.insert_resource(NavGrid::new(&cfg));
        app.insert_resource(SimRng::from_seed(DEFAULT_SIM_SEED));
        app.insert_resource(TerritoryState::new(&cfg));
        let mut bgs = BattleGroupsState::new();
        bgs.blue_groups.push(BattleGroup::new(1, Faction::Blue));
        app.insert_resource(bgs);
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ));
        app.add_systems(Update, (move_combat_units, run_combat_firing).chain());
        app.update();

        let arty_range = cfg.weapons.heavy_cannon.range;
        let start_pos = Vec2::new(0.0, 0.0);
        let sector_target = Vec2::new(arty_range * 0.5, 0.0);

        let mut arty_cu =
            CombatUnit::new(DroneKind::Artillery, cfg.drones.artillery.storage_capacity);
        arty_cu.ammo = arty_cu.max_ammo;
        arty_cu.ready_to_deploy = true;
        arty_cu.move_target = Some(Vec2::new(-400.0, 0.0));
        arty_cu.artillery_sector_target = Some(sector_target);
        arty_cu.continuous_fire = true;
        let arty_e = app
            .world_mut()
            .spawn((
                Faction::Blue,
                Drone {
                    kind: DroneKind::Artillery,
                },
                Transform::from_translation(start_pos.extend(1.0)),
                Health::new(cfg.drones.artillery.max_health),
                Fuel::new(cfg.drones.artillery.max_power),
                arty_cu,
                MovementFlag::default(),
                NavPath::default(),
                BattleGroupMember { group_id: 1 },
            ))
            .id();

        app.world_mut().spawn((
            Faction::Red,
            Drone {
                kind: DroneKind::Worker,
            },
            Transform::from_translation(sector_target.extend(1.0)),
            Health::new(cfg.drones.worker.max_health),
        ));

        // 1. While moving toward move_target, Artillery MUST NOT fire (even with enemy detected
        //    and continuous_fire enabled).
        app.update();
        let pos_after_move = app
            .world()
            .entity(arty_e)
            .get::<Transform>()
            .unwrap()
            .translation
            .truncate();
        let moved_flag = app
            .world()
            .entity(arty_e)
            .get::<MovementFlag>()
            .unwrap()
            .moved;
        let cu_after_move = app.world().entity(arty_e).get::<CombatUnit>().unwrap();
        assert!(
            moved_flag && pos_after_move.x < start_pos.x - 1.0,
            "Artillery should be moving toward its move_target"
        );
        assert!(
            (cu_after_move.ammo - cu_after_move.max_ammo).abs() < 0.001,
            "Moving Artillery must NOT fire while moving (ammo={}/{})",
            cu_after_move.ammo,
            cu_after_move.max_ammo
        );

        // 2. Once stopped at its position (`move_target` at current position), Artillery fires!
        app.world_mut()
            .entity_mut(arty_e)
            .get_mut::<CombatUnit>()
            .unwrap()
            .move_target = Some(pos_after_move);
        app.update();
        let moved_when_stopped = app
            .world()
            .entity(arty_e)
            .get::<MovementFlag>()
            .unwrap()
            .moved;
        let cu_after_stop = app.world().entity(arty_e).get::<CombatUnit>().unwrap();
        assert!(
            !moved_when_stopped,
            "Artillery at its move_target should be stationary"
        );
        assert!(
            cu_after_stop.ammo < cu_after_stop.max_ammo - 0.5,
            "Stationary Artillery must fire at its target sector (ammo={}/{})",
            cu_after_stop.ammo,
            cu_after_stop.max_ammo
        );
    }
}
