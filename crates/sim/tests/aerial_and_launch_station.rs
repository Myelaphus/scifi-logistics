mod common;

use bevy::prelude::*;
use sim::config::{EnemyAiMode, GameConfig};
use sim::flight::{dispatch_surveillance_mission, resolve_aerial_return_pos};
use sim::fog::FogOfWar;
use sim::map::{spawn_completed_building, spawn_drone};
use sim::nav::NavGrid;
use sim::types::*;

#[test]
fn launch_station_is_passive_with_six_pads_and_factory_builds_surveillance_drones() {
    let mut app = common::build_sim_app();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-cfg.map.start_x_offset + 420.0, 220.0);
    common::clear_procedural_terrain_near(&mut app, base + Vec2::new(200.0, 0.0), 650.0);

    // Power the Factory via a real power grid, while placing the Launch Station well outside
    // power-pole coverage (> 190u) to prove Launch Station needs zero power.
    common::spawn_supplied_power_grid(
        &mut app,
        Faction::Blue,
        base + Vec2::new(-120.0, 140.0),
        &[base + Vec2::new(-40.0, 80.0)],
    );

    // Build a Launch Station far outside power coverage: must stay at 1.0 efficiency
    let ls_pos = base + Vec2::new(360.0, 0.0);
    let ls_entity = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::LaunchStation,
            ls_pos,
        )
    };

    // Build a Factory set to Surveillance Drone under the AerialDrones section
    let fac_entity = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            base,
        )
    };
    app.update();

    let recipe = FactoryRecipe::Drone(DroneKind::Surveillance);
    assert_eq!(recipe.section(), FactorySection::AerialDrones);
    let pads = BuildingKind::launch_pad_slots(ls_pos, &cfg);
    assert_eq!(pads.len(), BuildingKind::LAUNCH_PAD_COUNT);
    assert_eq!(BuildingKind::LAUNCH_PAD_COUNT, 6);

    // Tick once more so NavGrid rebuilds with the completed LaunchStation, then verify
    // leftmost 1x2 structure is impassable while all 6 launch pads on the right 3x2 are passable.
    for _ in 0..10 {
        app.update();
    }
    {
        let nav = app.world().resource::<NavGrid>();
        let (solid_c, solid_h) = BuildingKind::launch_station_solid_box(ls_pos, &cfg);
        assert!(
            (solid_h.x - cfg.map.build_grid_size * 0.5).abs() < 0.1
                && (solid_h.y - cfg.map.build_grid_size).abs() < 0.1,
            "LaunchStation solid structure must be 1x2 tiles (got half={solid_h:?})"
        );
        let (scx, scy) = nav.world_to_cell(solid_c);
        assert!(
            !nav.is_passable(scx, scy, cfg.drones.worker.body_radius),
            "LaunchStation leftmost 1x2 structure must be impassable in NavGrid"
        );
        for (idx, &pad_pos) in pads.iter().enumerate() {
            let (pcx, pcy) = nav.world_to_cell(pad_pos);
            assert!(
                nav.is_passable(pcx, pcy, cfg.drones.worker.body_radius),
                "LaunchStation pad {idx} at {pad_pos:?} must remain passable in NavGrid"
            );
        }
    }

    // Feed Metal + 1 Battery Pack into the Factory
    {
        let mut fs = app.world_mut().get_mut::<FactoryState>(fac_entity).unwrap();
        fs.selected = Some(recipe);
        fs.active = Some(recipe);
        fs.switch_timer = 0.0;
        let mut inv = app.world_mut().get_mut::<Inventory>(fac_entity).unwrap();
        inv.add_unfiltered(ResourceKind::Metal, cfg.drones.surveillance.metal_cost);
        inv.add_unfiltered(
            ResourceKind::BatteryPack,
            cfg.drones.surveillance.battery_pack_cost,
        );
    }

    // Run until Factory finishes building the Surveillance Drone (~4.5s) and it flies to Pad #0
    let mut produced_drone = None;
    for _ in 0..180 {
        app.update();
        if produced_drone.is_none() {
            let world = app.world_mut();
            let mut q = world.query::<(Entity, &Faction, &Drone)>();
            produced_drone = q
                .iter(world)
                .find(|(_, f, d)| **f == Faction::Blue && d.kind == DroneKind::Surveillance)
                .map(|(e, _, _)| e);
        }
    }

    let drone_e = produced_drone.expect("Factory should produce a Surveillance Drone");
    let ls_eff = app
        .world()
        .entity(ls_entity)
        .get::<PowerStatus>()
        .unwrap()
        .efficiency;
    assert_eq!(
        ls_eff, 1.0,
        "Launch Station is passive and must maintain efficiency == 1.0 without power"
    );

    let af = app.world().entity(drone_e).get::<AerialFlight>().unwrap();
    assert_eq!(
        af.home_pad,
        Some((ls_entity, 0)),
        "Newly created Surveillance Drone should assign itself to the nearest open Launch Station pad"
    );
    assert!(
        af.parked_on_pad && !af.is_airborne(),
        "Surveillance Drone should fly over and land on its assigned pad"
    );

    // Raise aerial cap dynamically so all 7 drones are active while testing 6-pad overflow onto ground
    app.world_mut()
        .resource_mut::<DroneCapState>()
        .add_modifier(Faction::Blue, DroneCategory::Aerial, 2);
    // Spawn 6 more Surveillance Drones (total 7 > 6 pads): 6 fill all pads, 7th idles on ground
    let mut extra_drones = Vec::new();
    {
        let mut commands = app.world_mut().commands();
        for i in 0..6 {
            let p = base + Vec2::new(-80.0 - i as f32 * 24.0, -90.0);
            extra_drones.push(spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::Surveillance,
                p,
            ));
        }
    }
    for _ in 0..120 {
        app.update();
    }

    let ls_state = app
        .world()
        .entity(ls_entity)
        .get::<LaunchStationState>()
        .unwrap();
    assert_eq!(
        ls_state.occupied_count(),
        6,
        "All 6 Launch Station pads should be filled"
    );

    let unassigned_drone = extra_drones
        .iter()
        .copied()
        .find(|&e| {
            app.world()
                .entity(e)
                .get::<AerialFlight>()
                .unwrap()
                .home_pad
                .is_none()
        })
        .expect("7th Surveillance Drone should remain unassigned when all 6 pads are full");

    let p_docked_before = app.world().entity(drone_e).get::<Power>().unwrap().current;
    let p_ground_before = app
        .world()
        .entity(unassigned_drone)
        .get::<Power>()
        .unwrap()
        .current;

    // Tick 4 seconds: docked drone consumes zero power, while bare-ground idle drone drains slowly
    for _ in 0..80 {
        app.update();
    }
    let p_docked_after = app.world().entity(drone_e).get::<Power>().unwrap().current;
    let p_ground_after = app
        .world()
        .entity(unassigned_drone)
        .get::<Power>()
        .unwrap()
        .current;
    assert!(
        (p_docked_before - p_docked_after).abs() < 0.001,
        "Docked Surveillance Drone must consume zero power ({:.2} -> {:.2})",
        p_docked_before,
        p_docked_after
    );
    let ground_loss = p_ground_before - p_ground_after;
    assert!(
        ground_loss > 0.05 && ground_loss < 2.0,
        "Ground-idling Surveillance Drone should consume a small amount of power ({:.3} -> {:.3}, loss={:.3})",
        p_ground_before,
        p_ground_after,
        ground_loss
    );
}

#[test]
fn surveillance_drone_ignores_obstacles_orbits_target_reveals_fog_and_returns() {
    let mut app = common::build_sim_app();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let ls_pos = Vec2::new(-cfg.map.start_x_offset + 520.0, 0.0);
    let pad0 = BuildingKind::launch_pad_slots(ls_pos, &cfg)[0];

    let ls_entity = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::LaunchStation,
            ls_pos,
        )
    };
    // Place a solid building wall AND water directly between the Launch Station and the target
    {
        let mut commands = app.world_mut().commands();
        for wy in [-80.0, 0.0, 80.0] {
            spawn_completed_building(
                &mut commands,
                &cfg,
                Faction::Blue,
                BuildingKind::Warehouse,
                ls_pos + Vec2::new(360.0, wy),
            );
        }
        let g = cfg.map.build_grid_size;
        let gx = ((ls_pos.x + 620.0) / g).floor() as i32;
        for gy in -4..=4 {
            commands.spawn((
                WaterTile {
                    body_id: 777,
                    cell: (gx, gy),
                    remaining: 500.0,
                    max_water: 500.0,
                    bed_elevation: 0.2,
                    depth_fraction: 0.8,
                    is_shallow_crossing: false,
                },
                Transform::from_translation(Vec3::new(
                    (gx as f32 + 0.5) * g,
                    (gy as f32 + 0.5) * g,
                    0.0,
                )),
            ));
        }
    }
    let drone_e = {
        let mut commands = app.world_mut().commands();
        spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Surveillance,
            pad0,
        )
    };
    app.world_mut().resource_mut::<NavGrid>().refresh_timer = 999.0;
    app.update();
    app.update();

    // Verify far out-of-range target is rejected by battery calculation
    let far_target = pad0 + Vec2::new(8000.0, 0.0);
    let viable_target = pad0 + Vec2::new(1400.0, 0.0);
    assert!(
        !app.world()
            .resource::<FogOfWar>()
            .is_revealed(Faction::Blue, viable_target),
        "Target area should begin unexplored under Fog of War"
    );

    let rejected = {
        let world = app.world_mut();
        let health = world.entity(drone_e).get::<Health>().unwrap().clone();
        let power = world.entity(drone_e).get::<Power>().unwrap().clone();
        let mut flight = world.entity(drone_e).get::<AerialFlight>().unwrap().clone();
        let mut task = world.entity(drone_e).get::<AerialTask>().unwrap().clone();
        let ret =
            resolve_aerial_return_pos(&flight, pad0, &cfg, |e| (e == ls_entity).then_some(ls_pos));
        dispatch_surveillance_mission(
            DroneKind::Surveillance,
            pad0,
            ret,
            far_target,
            &health,
            Some(&power),
            false,
            &mut flight,
            &mut task,
            &cfg,
        )
    };
    assert!(
        !rejected,
        "Out-of-battery-range Surveil target must be rejected"
    );

    // Dispatch viable Surveil mission across the Warehouse wall & Water barrier
    let accepted = {
        let world = app.world_mut();
        let health = world.entity(drone_e).get::<Health>().unwrap().clone();
        let power = world.entity(drone_e).get::<Power>().unwrap().clone();
        let mut flight = world.entity(drone_e).get::<AerialFlight>().unwrap().clone();
        let mut task = world.entity(drone_e).get::<AerialTask>().unwrap().clone();
        let ret =
            resolve_aerial_return_pos(&flight, pad0, &cfg, |e| (e == ls_entity).then_some(ls_pos));
        let ok = dispatch_surveillance_mission(
            DroneKind::Surveillance,
            pad0,
            ret,
            viable_target,
            &health,
            Some(&power),
            false,
            &mut flight,
            &mut task,
            &cfg,
        );
        *world.get_mut::<AerialFlight>(drone_e).unwrap() = flight;
        *world.get_mut::<AerialTask>(drone_e).unwrap() = task;
        ok
    };
    assert!(accepted, "In-range Surveil target should be accepted");

    let mut saw_airborne_above_ground = false;
    let mut saw_orbiting = false;
    let mut saw_returning = false;
    let mut returned_home = false;

    for _ in 0..500 {
        app.update();
        let tf = *app.world().entity(drone_e).get::<Transform>().unwrap();
        let af = app.world().entity(drone_e).get::<AerialFlight>().unwrap();
        let at = app.world().entity(drone_e).get::<AerialTask>().unwrap();
        if af.is_airborne() && tf.translation.z >= AERIAL_CRUISE_Z - 0.5 {
            saw_airborne_above_ground = true;
        }
        if matches!(
            at.state,
            AerialBehavior::Surveilling {
                phase: SurveilPhase::Orbiting,
                ..
            }
        ) {
            saw_orbiting = true;
        }
        if matches!(
            at.state,
            AerialBehavior::Surveilling {
                phase: SurveilPhase::Returning,
                ..
            }
        ) {
            saw_returning = true;
        }
        if saw_returning && matches!(at.state, AerialBehavior::IdleGround) && af.parked_on_pad {
            returned_home = true;
            break;
        }
    }

    assert!(
        saw_airborne_above_ground,
        "Flying drone should climb above ground objects (z >= AERIAL_CRUISE_Z)"
    );
    assert!(
        saw_orbiting,
        "Surveillance drone should enter circular orbit"
    );
    assert!(
        saw_returning,
        "Surveillance drone should transition to Returning after completing orbit"
    );
    assert!(
        returned_home,
        "Surveillance drone should return and land on its assigned Launch Station pad"
    );
    assert!(
        app.world()
            .resource::<FogOfWar>()
            .is_revealed(Faction::Blue, viable_target),
        "Surveillance orbit must reveal the target area from Fog of War"
    );
    let final_pos = app
        .world()
        .entity(drone_e)
        .get::<Transform>()
        .unwrap()
        .translation
        .truncate();
    assert!(
        final_pos.distance(pad0) < 8.0,
        "Drone should land back on its assigned pad {:?}, got {:?}",
        pad0,
        final_pos
    );
    let remaining_power = app.world().entity(drone_e).get::<Power>().unwrap().current;
    assert!(
        remaining_power > 0.0 && remaining_power < cfg.drones.surveillance.max_power,
        "Mission should consume battery power during flight while returning with reserve ({:.1})",
        remaining_power
    );
}

#[test]
fn aerial_drones_are_only_targetable_by_anti_air_units() {
    use sim::combat::can_target_aerial_status;
    use sim::map::MatchEntity;

    assert!(!can_target_aerial_status(false, true));
    assert!(can_target_aerial_status(true, true));
    assert!(can_target_aerial_status(false, false));

    let mut app = common::build_sim_app();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let arena = Vec2::new(0.0, 200.0);
    common::clear_procedural_terrain_near(&mut app, arena, 400.0);

    // Put both Hubs in Vehicle mode so territory frontline reassignment leaves our test units in place
    {
        let world = app.world_mut();
        let mut hq = world.query::<&mut HubState>();
        for mut hs in hq.iter_mut(world) {
            hs.mode = HubMode::Vehicle;
        }
    }

    let (surv, red_light, red_heavy, red_arty) = {
        let mut commands = app.world_mut().commands();
        let surv = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Surveillance,
            arena,
        );
        let rl = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Red,
            DroneKind::LightCombat,
            arena + Vec2::new(90.0, 0.0),
        );
        let rh = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Red,
            DroneKind::HeavyCombat,
            arena + Vec2::new(0.0, 90.0),
        );
        let ra = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Red,
            DroneKind::Artillery,
            arena + Vec2::new(-180.0, 0.0),
        );
        commands.entity(rl).insert(UnlimitedSupplies);
        commands.entity(rh).insert(UnlimitedSupplies);
        commands.entity(ra).insert(UnlimitedSupplies);
        (surv, rl, rh, ra)
    };
    app.world_mut().flush();

    // Point Red Artillery's target sector straight onto the Blue Surveillance drone
    if let Some(mut cu) = app.world_mut().get_mut::<CombatUnit>(red_arty) {
        cu.artillery_sector_target = Some(arena);
    }

    // 1. Run 40 ticks (2s): LightCombat, HeavyCombat, and Artillery must NOT fire at the aerial drone
    let mut fired_without_aa = false;
    for _ in 0..40 {
        app.update();
        let proj_count = app
            .world_mut()
            .query::<&Projectile>()
            .iter(app.world())
            .count();
        if proj_count > 0 {
            fired_without_aa = true;
        }
    }
    assert!(
        !fired_without_aa,
        "Non-AA LightCombat, HeavyCombat, and Artillery must NOT fire at an aerial drone"
    );
    let surv_hp = app.world().entity(surv).get::<Health>().unwrap().clone();
    assert!(
        (surv_hp.current - surv_hp.max).abs() < 0.001,
        "Aerial drone must remain undamaged by non-AA units ({:.1}/{:.1})",
        surv_hp.current,
        surv_hp.max
    );

    // 2. Even a stray non-AA projectile passing straight across the aerial drone's 2D position must not hit it
    {
        let mut commands = app.world_mut().commands();
        commands.spawn((
            MatchEntity,
            Projectile {
                faction: Faction::Red,
                velocity: Vec2::new(-300.0, 0.0),
                damage: 50.0,
                explosion_radius: 0.0,
                target_pos: arena,
                remaining_life: 0.5,
                can_hit_structures: true,
                can_hit_air: false,
                is_indirect: false,
                size: 8.0,
            },
            Transform::from_xyz(arena.x + 20.0, arena.y, 8.0),
        ));
    }
    app.world_mut().flush();
    for _ in 0..15 {
        app.update();
    }
    let surv_hp_after_stray = app.world().entity(surv).get::<Health>().unwrap().clone();
    assert!(
        (surv_hp_after_stray.current - surv_hp_after_stray.max).abs() < 0.001,
        "Non-AA direct-fire projectile must NOT hit an aerial drone ({:.1}/{:.1})",
        surv_hp_after_stray.current,
        surv_hp_after_stray.max
    );

    // 3. Grant the `AntiAir` flag to Red LightCombat (leaving HeavyCombat without AntiAir):
    //    now the AntiAir-flagged drone MUST acquire, fire at, and damage the aerial drone!
    let _ = red_heavy;
    app.world_mut().entity_mut(red_light).insert(AntiAir);
    for _ in 0..60 {
        app.update();
    }
    let surv_alive_or_damaged = app
        .world()
        .get_entity(surv)
        .ok()
        .and_then(|e| e.get::<Health>())
        .map(|h| h.current < h.max - 0.1)
        .unwrap_or(true); // despawned = destroyed by AA fire
    assert!(
        surv_alive_or_damaged,
        "Unit with AntiAir flag should target and damage aerial drones"
    );
}

#[test]
fn spawner_grants_launch_station_and_six_surveillance_drones_with_battery_range_without_drain() {
    let mut app = common::build_sim_app_with_step(50);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Spawner;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    for _ in 0..3 {
        app.update();
    }

    let count_ls = |world: &mut World, faction: Faction| -> usize {
        world
            .query::<(&Faction, &Building)>()
            .iter(world)
            .filter(|(f, b)| **f == faction && b.kind == BuildingKind::LaunchStation)
            .count()
    };
    let count_surv = |world: &mut World, faction: Faction| -> (usize, usize) {
        let mut total = 0usize;
        let mut unlimited = 0usize;
        for (f, d, unlim) in world
            .query::<(&Faction, &Drone, Has<UnlimitedSupplies>)>()
            .iter(world)
        {
            if *f == faction && d.kind == DroneKind::Surveillance {
                total += 1;
                if unlim {
                    unlimited += 1;
                }
            }
        }
        (total, unlimited)
    };

    // 1. With Red Spawner ON and Blue Spawner OFF: Red gets 1 Launch Station + 6 UnlimitedSupplies
    //    Surveillance drones immediately; Blue gets 0.
    assert_eq!(
        count_ls(app.world_mut(), Faction::Red),
        1,
        "Red auto-spawner should grant 1 Launch Station"
    );
    assert_eq!(
        count_surv(app.world_mut(), Faction::Red),
        (6, 6),
        "Red auto-spawner should grant 6 UnlimitedSupplies Surveillance drones"
    );
    assert_eq!(
        count_ls(app.world_mut(), Faction::Blue),
        0,
        "Blue should not receive a spawner Launch Station while blue_spawner_enabled is false"
    );
    assert_eq!(count_surv(app.world_mut(), Faction::Blue), (0, 0));

    // 2. Enabling Blue Spawner mid-match grants Blue 1 Launch Station + 6 UnlimitedSupplies
    //    Surveillance drones (and does NOT duplicate Red's).
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = true;
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(count_ls(app.world_mut(), Faction::Red), 1);
    assert_eq!(count_ls(app.world_mut(), Faction::Blue), 1);
    assert_eq!(count_surv(app.world_mut(), Faction::Blue), (6, 6));

    // Verify all 6 Blue Surveillance drones are docked on the Launch Station's 6 pads
    let (blue_ls_e, blue_ls_pos, pads) = app
        .world_mut()
        .query::<(Entity, &Faction, &Building, &Transform, &LaunchStationState)>()
        .iter(app.world())
        .find(|(_, f, b, ..)| **f == Faction::Blue && b.kind == BuildingKind::LaunchStation)
        .map(|(e, _, _, tf, ls)| (e, tf.translation.truncate(), ls.pads))
        .expect("Blue spawner Launch Station must exist");
    assert_eq!(
        pads.iter().filter(|p| p.is_some()).count(),
        6,
        "All 6 Launch Station pads should hold the 6 granted Surveillance drones"
    );

    // 3. Battery-equivalent range check WITHOUT battery consumption:
    //    - Beyond one battery's round-trip range must be rejected even with UnlimitedSupplies.
    //    - Within range must succeed, fly full Outbound -> Orbit -> Return, and never lose battery.
    let cfg = app.world().resource::<GameConfig>().clone();
    let drone_e = pads[0].unwrap();
    let stats = DroneKind::Surveillance.stats(&cfg);
    let max_r = AerialFlight::max_surveil_radius(stats, stats.max_power);
    let pad0_pos = app
        .world()
        .entity(drone_e)
        .get::<Transform>()
        .unwrap()
        .translation
        .truncate();

    let too_far = pad0_pos + Vec2::new(max_r + 500.0, 0.0);
    let accepted_far = {
        let mut em = app.world_mut().entity_mut(drone_e);
        let health = em.get::<Health>().unwrap().clone();
        let power = em.get::<Power>().unwrap().clone();
        let mut flight = em.get::<AerialFlight>().unwrap().clone();
        let mut task = em.get::<AerialTask>().unwrap().clone();
        let ret = resolve_aerial_return_pos(&flight, pad0_pos, &cfg, |e| {
            (e == blue_ls_e).then_some(blue_ls_pos)
        });
        let ok = dispatch_surveillance_mission(
            DroneKind::Surveillance,
            pad0_pos,
            ret,
            too_far,
            &health,
            Some(&power),
            true,
            &mut flight,
            &mut task,
            &cfg,
        );
        em.insert((flight, task));
        ok
    };
    assert!(
        !accepted_far,
        "UnlimitedSupplies Surveillance drone must still reject targets outside battery range"
    );

    let in_range = pad0_pos + Vec2::new(max_r * 0.45, 0.0);
    let accepted_near = {
        let mut em = app.world_mut().entity_mut(drone_e);
        let health = em.get::<Health>().unwrap().clone();
        let power = em.get::<Power>().unwrap().clone();
        let mut flight = em.get::<AerialFlight>().unwrap().clone();
        let mut task = em.get::<AerialTask>().unwrap().clone();
        let ret = resolve_aerial_return_pos(&flight, pad0_pos, &cfg, |e| {
            (e == blue_ls_e).then_some(blue_ls_pos)
        });
        let ok = dispatch_surveillance_mission(
            DroneKind::Surveillance,
            pad0_pos,
            ret,
            in_range,
            &health,
            Some(&power),
            true,
            &mut flight,
            &mut task,
            &cfg,
        );
        em.insert((flight, task));
        ok
    };
    assert!(
        accepted_near,
        "UnlimitedSupplies Surveillance drone should accept targets inside battery range"
    );

    let mut saw_midflight_far_reject = false;
    let mut returned_home = false;
    for _ in 0..450 {
        app.update();
        let power = app.world().entity(drone_e).get::<Power>().unwrap();
        assert!(
            (power.current - power.max).abs() < 0.01,
            "Spawner Surveillance drone must not consume battery ({:.2}/{:.2})",
            power.current,
            power.max
        );
        let flight = app
            .world()
            .entity(drone_e)
            .get::<AerialFlight>()
            .unwrap()
            .clone();
        let task = app
            .world()
            .entity(drone_e)
            .get::<AerialTask>()
            .unwrap()
            .clone();
        let cur_pos = app
            .world()
            .entity(drone_e)
            .get::<Transform>()
            .unwrap()
            .translation
            .truncate();
        if !saw_midflight_far_reject && flight.is_airborne() && cur_pos.distance(pad0_pos) > 400.0 {
            let ret = resolve_aerial_return_pos(&flight, cur_pos, &cfg, |e| {
                (e == blue_ls_e).then_some(blue_ls_pos)
            });
            let can_chain_far = sim::flight::can_reach_surveil_target(
                cur_pos,
                pad0_pos + Vec2::new(max_r + 300.0, 0.0),
                ret,
                stats.surveil_orbit_radius,
                stats,
                Some(power),
                true,
                flight.is_airborne(),
            );
            assert!(
                !can_chain_far,
                "Mid-flight retargeting must not let UnlimitedSupplies drone leapfrog past battery radius"
            );
            saw_midflight_far_reject = true;
        }
        if matches!(task.state, AerialBehavior::IdleGround) && flight.parked_on_pad {
            returned_home = true;
            break;
        }
    }
    assert!(
        saw_midflight_far_reject,
        "Drone should fly far out during mission"
    );
    assert!(
        returned_home,
        "UnlimitedSupplies Surveillance drone should complete orbit and return to pad"
    );
}

#[test]
fn red_ai_uses_surveillance_drones_to_scout_oil_and_enemy_movements() {
    use sim::battle_groups::{sector_cell_center, sector_cell_for_pos};
    use sim::enemy_ai::EnemyAiState;
    use sim::fog::FogCellState;

    // 1. Spawner Mode: Red automatically receives Launch Station + 6 Surveillance drones and
    //    dispatches staggered sorties within range to scout shrouded enemy movement sectors,
    //    revealing Blue forces in Red's FogOfWar and populating SectorIntelGrid.
    {
        let mut app = common::build_sim_app_with_step(100);
        {
            let mut cfg = app.world_mut().resource_mut::<GameConfig>();
            cfg.enemy_ai.mode = EnemyAiMode::Spawner;
            cfg.enemy_ai.spawner.blue_spawner_enabled = false;
        }
        for _ in 0..3 {
            app.update();
        }

        let cfg = app.world().resource::<GameConfig>().clone();
        let red_ls_pos = app
            .world_mut()
            .query::<(&Faction, &Building, &Transform)>()
            .iter(app.world())
            .find(|(f, b, _)| **f == Faction::Red && b.kind == BuildingKind::LaunchStation)
            .map(|(_, _, tf)| tf.translation.truncate())
            .expect("Red should have spawner Launch Station");

        // Place a hidden Blue strike force inside a reachable sector west of Red's Launch Station
        // and seed a stale sighting in Red's intel so Red dispatches a Surveillance drone to check it.
        let target_sector = sector_cell_for_pos(red_ls_pos + Vec2::new(-1600.0, 400.0), &cfg);
        let scout_pos = sector_cell_center(target_sector, &cfg);
        {
            let mut commands = app.world_mut().commands();
            for i in 0..4 {
                let p = scout_pos + Vec2::new((i as f32 - 1.5) * 30.0, 0.0);
                spawn_drone(
                    &mut commands,
                    &cfg,
                    Faction::Blue,
                    DroneKind::HeavyCombat,
                    p,
                );
            }
        }
        app.world_mut().flush();
        {
            let mut ai = app.world_mut().resource_mut::<EnemyAiState>();
            ai.intel.ensure_dims(&cfg);
            let cols = ai.intel.cols;
            let idx = target_sector.1 * cols + target_sector.0;
            ai.intel.cells[idx].observed_blue_power = 12.0;
            ai.intel.cells[idx].staleness_secs = 25.0;
            ai.intel.cells[idx].attrition_heat = 6.0;
        }

        let stats = DroneKind::Surveillance.stats(&cfg);
        let max_r = AerialFlight::max_surveil_radius(stats, stats.max_power);
        let mut launched_targets: Vec<Vec2> = Vec::new();
        let mut spotted_blue_at_sector = false;

        for _ in 0..160 {
            app.update();
            for (f, d, task) in app
                .world_mut()
                .query::<(&Faction, &Drone, &AerialTask)>()
                .iter(app.world())
            {
                if *f == Faction::Red
                    && d.kind == DroneKind::Surveillance
                    && let AerialBehavior::Surveilling { target, .. } = task.state
                {
                    assert!(
                        target.distance(red_ls_pos) <= max_r + 120.0,
                        "Red AI must only dispatch Surveillance targets within battery range (d={:.0}, max_r={:.0})",
                        target.distance(red_ls_pos),
                        max_r
                    );
                    if !launched_targets.iter().any(|t| t.distance(target) < 5.0) {
                        launched_targets.push(target);
                    }
                }
            }
            if app
                .world()
                .resource::<FogOfWar>()
                .is_visible(Faction::Red, scout_pos)
            {
                spotted_blue_at_sector = true;
            }
        }

        assert!(
            launched_targets.len() >= 2,
            "Red AI should launch multiple staggered Surveillance sorties to cover distinct targets (got {})",
            launched_targets.len()
        );
        assert!(
            spotted_blue_at_sector,
            "Red AI Surveillance drone should fly out and reveal the contested enemy movement sector"
        );
    }

    // 2. FullEconomy Mode: When Red has not yet discovered any Oil Wells in its FogOfWar, Red AI
    //    dispatches Surveillance drones into unexplored terrain in the `oil_min_start_dist` ring.
    {
        let mut app = common::build_sim_app_with_step(100);
        {
            let mut cfg = app.world_mut().resource_mut::<GameConfig>();
            cfg.enemy_ai.mode = EnemyAiMode::FullEconomy;
            cfg.enemy_ai.spawner.blue_spawner_enabled = false;
        }
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let red_hub = app
            .world_mut()
            .query::<(&Faction, &Drone, &Transform)>()
            .iter(app.world())
            .find(|(f, d, _)| **f == Faction::Red && d.kind == DroneKind::Hub)
            .map(|(_, _, tf)| tf.translation.truncate())
            .expect("Red Hub must exist");

        let ls_pos = red_hub + Vec2::new(-180.0, 120.0);
        let pad0 = BuildingKind::launch_pad_slots(ls_pos, &cfg)[0];
        let drone_e = {
            let mut commands = app.world_mut().commands();
            let ls_e = spawn_completed_building(
                &mut commands,
                &cfg,
                Faction::Red,
                BuildingKind::LaunchStation,
                ls_pos,
            );
            let d_e = spawn_drone(
                &mut commands,
                &cfg,
                Faction::Red,
                DroneKind::Surveillance,
                pad0,
            );
            let mut fl = AerialFlight::new(pad0);
            fl.home_pad = Some((ls_e, 0));
            fl.parked_on_pad = true;
            commands.entity(d_e).insert(fl);
            let mut ls_state = LaunchStationState::default();
            ls_state.pads[0] = Some(d_e);
            commands.entity(ls_e).insert(ls_state);
            d_e
        };
        app.world_mut().flush();

        // Confirm Red's fog at the oil ring starts Unexplored
        let mut chosen_oil_search_target: Option<Vec2> = None;
        for _ in 0..35 {
            app.update();
            let task = app.world().entity(drone_e).get::<AerialTask>().unwrap();
            if let AerialBehavior::Surveilling { target, .. } = task.state {
                chosen_oil_search_target = Some(target);
                break;
            }
        }
        let target = chosen_oil_search_target.expect(
            "FullEconomy Red AI should launch Surveillance drone to scout unexplored oil ring",
        );
        let reveal_r = AerialFlight::surveil_reveal_radius(DroneKind::Surveillance.stats(&cfg));
        assert!(
            target.distance(red_hub) >= cfg.map.oil_min_start_dist - reveal_r * 0.5,
            "Without revealed Oil Wells, FullEconomy Red AI should prioritize scouting the oil_min_start_dist ring (dist={:.0}, min={:.0})",
            target.distance(red_hub),
            cfg.map.oil_min_start_dist
        );
        // Also verify target wasn't already visible before launch
        let fog_state = app
            .world()
            .resource::<FogOfWar>()
            .state_at(Faction::Red, target);
        assert_ne!(fog_state, FogCellState::Visible);
    }
}
