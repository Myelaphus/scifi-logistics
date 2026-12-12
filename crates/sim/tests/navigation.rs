mod common;

use bevy::prelude::*;
use sim::config::GameConfig;
use sim::types::{BuildingKind, DroneKind, Faction};

#[test]
fn ore_overlap_blocks_buildings_and_hub_deployment() {
    let cfg = GameConfig::load_from_disk();
    let ore_pos = Vec2::new(100.0, 100.0);
    let ore_r = cfg.map.ore_deposit_radius;
    let wh_r = cfg.buildings.warehouse.radius;
    let hub_r = cfg.drones.hub.body_radius;

    assert!(sim::map::overlaps_ore_deposit(
        ore_pos,
        wh_r,
        ore_r,
        [ore_pos],
    ));
    assert!(sim::map::overlaps_ore_deposit(
        ore_pos + Vec2::new(hub_r + ore_r, 0.0),
        hub_r,
        ore_r,
        [ore_pos],
    ));
    assert!(!sim::map::overlaps_ore_deposit(
        ore_pos + Vec2::new(hub_r + ore_r + 12.0, 0.0),
        hub_r,
        ore_r,
        [ore_pos],
    ));

    // Buildings cannot be placed on existing buildings
    assert!(sim::map::overlaps_any_obstacle(
        Vec2::new(10.0, 10.0),
        wh_r,
        [(Vec2::new(30.0, 10.0), wh_r)],
    ));
    assert!(!sim::map::overlaps_any_obstacle(
        Vec2::new(10.0, 10.0),
        wh_r,
        [(Vec2::new(10.0 + wh_r * 2.0 + 12.0, 10.0), wh_r)],
    ));
}

#[test]
fn astar_pathfinding_routes_around_building_wall() {
    let cfg = GameConfig::load_from_disk();
    let mut nav = sim::nav::NavGrid::new(&cfg);
    // Build a vertical wall of 3 buildings along x = 0 from y = -80 to y = 80
    let wall = vec![
        (Vec2::new(0.0, -70.0), 30.0),
        (Vec2::new(0.0, 0.0), 30.0),
        (Vec2::new(0.0, 70.0), 30.0),
    ];
    nav.rebuild_from_obstacles(&wall);

    let start = Vec2::new(-160.0, 0.0);
    let goal = Vec2::new(160.0, 0.0);
    let large_r = cfg.drones.recharge.body_radius;
    assert!(!nav.line_of_sight_clear(start, goal, large_r));

    let path = nav.find_path(start, goal, large_r);
    assert!(
        path.len() >= 2,
        "Expected multi-waypoint detour around wall"
    );
    // No waypoint may land inside a cell that lacks clearance for a large Recharge Drone
    for wp in &path {
        let (cx, cy) = nav.world_to_cell(*wp);
        assert!(
            nav.is_passable(cx, cy, large_r),
            "Waypoint {:?} lacked clearance for large drone",
            wp
        );
    }
    // Final waypoint reaches near goal
    assert!(path.back().unwrap().distance(goal) < 48.0);

    // An obstructed desired position inside a building resolves to the next best clear position
    let light_r = cfg.drones.light_combat.body_radius;
    let resolved = nav.nearest_clear_point(Vec2::ZERO, light_r, Some(Vec2::new(-100.0, 0.0)));
    let (rcx, rcy) = nav.world_to_cell(resolved);
    assert!(nav.is_passable(rcx, rcy, light_r));
    assert!(resolved.distance(Vec2::ZERO) > 30.0);
}

#[test]
fn collision_resolution_prevents_unit_and_building_overlap() {
    let mut app = common::build_sim_app();
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    // Spawn a solid Warehouse and two overlapping LightCombat drones right on top of it
    let center = Vec2::new(0.0, 0.0);
    let bldg_r = cfg.buildings.warehouse.radius;
    let drone_r = cfg.drones.light_combat.body_radius;
    let mut commands = app.world_mut().commands();
    sim::map::spawn_completed_building(
        &mut commands,
        &cfg,
        Faction::Blue,
        BuildingKind::Warehouse,
        center,
    );
    let d1 = sim::map::spawn_drone(
        &mut commands,
        &cfg,
        Faction::Blue,
        DroneKind::LightCombat,
        center + Vec2::new(5.0, 0.0),
    );
    let d2 = sim::map::spawn_drone(
        &mut commands,
        &cfg,
        Faction::Blue,
        DroneKind::LightCombat,
        center + Vec2::new(5.0, 0.0),
    );
    app.world_mut().flush();

    // Run a few updates to let resolve_collisions separate units & push out of building
    for _ in 0..4 {
        app.update();
    }

    let p1 = app
        .world()
        .get::<Transform>(d1)
        .unwrap()
        .translation
        .truncate();
    let p2 = app
        .world()
        .get::<Transform>(d2)
        .unwrap()
        .translation
        .truncate();
    assert!(
        p1.distance(center) >= bldg_r + drone_r,
        "Drone 1 should be pushed outside building: dist={}",
        p1.distance(center)
    );
    assert!(
        p2.distance(center) >= bldg_r + drone_r,
        "Drone 2 should be pushed outside building: dist={}",
        p2.distance(center)
    );
    assert!(
        p1.distance(p2) >= drone_r * 2.0 - 0.5,
        "Overlapping drones should be separated: dist={}",
        p1.distance(p2)
    );
}

#[test]
fn opposing_heavy_and_light_drones_pass_each_other_near_building() {
    let mut app = common::build_sim_app();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    // Place an Ammo Depot to the left and two drones moving in opposite directions beside it
    let mut commands = app.world_mut().commands();
    sim::map::spawn_completed_building(
        &mut commands,
        &cfg,
        Faction::Blue,
        BuildingKind::AmmoDepot,
        Vec2::new(-18.0, 20.0),
    );
    let heavy = sim::map::spawn_drone(
        &mut commands,
        &cfg,
        Faction::Blue,
        DroneKind::HeavyCombat,
        Vec2::new(30.0, -45.0),
    );
    let light = sim::map::spawn_drone(
        &mut commands,
        &cfg,
        Faction::Blue,
        DroneKind::LightCombat,
        Vec2::new(30.0, 25.0),
    );
    app.world_mut().flush();

    // Give them directly opposing targets (Heavy going +Y, Light going -Y).
    // Temporarily put Blue Hub in Vehicle mode so assign_combat_positions won't overwrite move_target.
    {
        let world = app.world_mut();
        let mut hq = world.query::<(&Faction, &mut sim::types::HubState)>();
        for (f, mut hs) in hq.iter_mut(world) {
            if *f == Faction::Blue {
                hs.mode = sim::types::HubMode::Vehicle;
            }
        }
        let mut hc = world.get_mut::<sim::types::CombatUnit>(heavy).unwrap();
        hc.ready_to_deploy = true;
        hc.ammo = 20.0;
        hc.move_target = Some(Vec2::new(30.0, 95.0));

        let mut lc = world.get_mut::<sim::types::CombatUnit>(light).unwrap();
        lc.ready_to_deploy = true;
        lc.ammo = 20.0;
        lc.move_target = Some(Vec2::new(30.0, -110.0));
    }

    // Simulate 5 seconds (100 steps * 50ms)
    for _ in 0..100 {
        app.update();
    }

    let hp = app
        .world()
        .get::<Transform>(heavy)
        .unwrap()
        .translation
        .truncate();
    let lp = app
        .world()
        .get::<Transform>(light)
        .unwrap()
        .translation
        .truncate();
    assert!(
        hp.y > 55.0,
        "Heavy drone should pass Light drone and advance north: pos={:?}",
        hp
    );
    assert!(
        lp.y < -65.0,
        "Light drone should pass Heavy drone and advance south: pos={:?}",
        lp
    );
}

#[test]
fn grid_matched_building_footprints_snap_scale_and_allow_flush_placement() {
    let mut app = common::build_sim_app();
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;

    // Every building's snapped edges align cleanly with multiples of build_grid_size
    for &kind in &BuildingKind::ALL {
        if kind == BuildingKind::Trench {
            continue;
        }
        let pos = sim::map::snap_building_to_grid(Vec2::new(17.3, -63.9), kind, &cfg);
        let half = kind.half_extents(&cfg);
        let min_edge = pos - half;
        let max_edge = pos + half;
        assert!(
            (min_edge.x / g - (min_edge.x / g).round()).abs() < 0.001
                && (min_edge.y / g - (min_edge.y / g).round()).abs() < 0.001,
            "{kind:?} min edge {:?} should lie on exact grid line (g={g})",
            min_edge
        );
        assert!(
            (max_edge.x / g - (max_edge.x / g).round()).abs() < 0.001
                && (max_edge.y / g - (max_edge.y / g).round()).abs() < 0.001,
            "{kind:?} max edge {:?} should lie on exact grid line (g={g})",
            max_edge
        );
    }

    // SupplyCache (1x1) is strictly smaller than Warehouse (2x2), and Factory (3x2) is larger still
    let sc_half = BuildingKind::SupplyCache.half_extents(&cfg);
    let wh_half = BuildingKind::Warehouse.half_extents(&cfg);
    let fa_half = BuildingKind::Factory.half_extents(&cfg);
    assert!(sc_half.x < wh_half.x && sc_half.y < wh_half.y);
    assert!(fa_half.x > wh_half.x);

    // Two adjacent 2x2 Warehouses sharing a grid border do NOT overlap, while shifting by 1 cell DOES
    let w1 = sim::map::snap_building_to_grid(Vec2::new(0.0, 0.0), BuildingKind::Warehouse, &cfg);
    let w_adj = w1 + Vec2::new(wh_half.x * 2.0, 0.0);
    let w_overlap = w1 + Vec2::new(g, 0.0);
    assert!(!sim::map::overlaps_box_footprint(
        w_adj,
        wh_half,
        [],
        [(w1, wh_half)]
    ));
    assert!(sim::map::overlaps_box_footprint(
        w_overlap,
        wh_half,
        [],
        [(w1, wh_half)]
    ));

    // Spawned Factory transform scale matches its 3x2 grid footprint (minus 2px seam)
    let fac = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            Vec2::new(-200.0, 200.0),
        )
    };
    app.world_mut().flush();
    let scale = app.world().entity(fac).get::<Transform>().unwrap().scale;
    assert!((scale.x - (fa_half.x - 2.0)).abs() < 0.01);
    assert!((scale.y - (fa_half.y - 2.0)).abs() < 0.01);

    // Starting Hubs spawn deployed in Building mode, grid-aligned, scaled to their 2x2 footprint,
    // and allow flush-adjacent buildings without overlap
    let hub_half = sim::types::hub_half_extents(&cfg);
    let mut hub_count = 0;
    let mut hq = app.world_mut().query::<(
        &Transform,
        &sim::types::HubState,
        &sim::types::BodyHalfExtents,
    )>();
    for (tf, hs, he) in hq.iter(app.world()) {
        hub_count += 1;
        assert_eq!(hs.mode, sim::types::HubMode::Building);
        assert_eq!(he.0, hub_half);
        let hpos = tf.translation.truncate();
        let min_edge = hpos - hub_half;
        let max_edge = hpos + hub_half;
        assert!(
            (min_edge.x / g - (min_edge.x / g).round()).abs() < 0.001
                && (min_edge.y / g - (min_edge.y / g).round()).abs() < 0.001
                && (max_edge.x / g - (max_edge.x / g).round()).abs() < 0.001
                && (max_edge.y / g - (max_edge.y / g).round()).abs() < 0.001,
            "Hub edges {:?}..{:?} must lie on exact build grid lines",
            min_edge,
            max_edge
        );
        assert!((tf.scale.x - (hub_half.x - 2.0)).abs() < 0.01);
        assert!((tf.scale.y - (hub_half.y - 2.0)).abs() < 0.01);
        let flush_wh = hpos + Vec2::new(hub_half.x + wh_half.x, 0.0);
        assert!(!sim::map::overlaps_box_footprint(
            flush_wh,
            wh_half,
            [],
            [(hpos, hub_half)]
        ));
    }
    assert_eq!(hub_count, 2);
}
