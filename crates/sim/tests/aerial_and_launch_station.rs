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
