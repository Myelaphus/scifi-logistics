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
    let large_r = cfg.drones.tanker.body_radius;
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
    let bldg_half = BuildingKind::Warehouse.half_extents(&cfg);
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
        sim::types::box_signed_distance(p1, center, bldg_half) >= drone_r - 0.5,
        "Drone 1 should be pushed outside building box: pos={p1:?}, signed_dist={}",
        sim::types::box_signed_distance(p1, center, bldg_half)
    );
    assert!(
        sim::types::box_signed_distance(p2, center, bldg_half) >= drone_r - 0.5,
        "Drone 2 should be pushed outside building box: pos={p2:?}, signed_dist={}",
        sim::types::box_signed_distance(p2, center, bldg_half)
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
    // Isolate lake-count verification from optional procedural rivers (which can merge lakes or add bodies)
    app.world_mut()
        .resource_mut::<GameConfig>()
        .map
        .rivers_enabled = false;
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

    // SupplyCache (1x1) < Smelter (2x2) < Warehouse (3x2) == PowerPlant (3x2) == Factory (3x2) < LaunchStation (4x2)
    let sc_half = BuildingKind::SupplyCache.half_extents(&cfg);
    let sm_half = BuildingKind::Smelter.half_extents(&cfg);
    let wh_half = BuildingKind::Warehouse.half_extents(&cfg);
    let pp_half = BuildingKind::PowerPlant.half_extents(&cfg);
    let fa_half = BuildingKind::Factory.half_extents(&cfg);
    let ls_half = BuildingKind::LaunchStation.half_extents(&cfg);
    assert!(sc_half.x < sm_half.x && sc_half.y < sm_half.y);
    assert!(sm_half.x < wh_half.x && sm_half.y == wh_half.y);
    assert_eq!(wh_half, fa_half);
    assert_eq!(pp_half, fa_half);
    assert!(ls_half.x > fa_half.x && ls_half.y == fa_half.y);

    // Two adjacent 3x2 Warehouses sharing a grid border do NOT overlap, while shifting by 1 cell DOES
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

    // A Pipe (1x1) placed flush-adjacent to an Oil Well + Pumpjack (1x1) MUST be allowed,
    // while placing directly on top of the Oil Well is still blocked.
    let well_pos = sim::map::build_grid_to_world(5, 5, &cfg);
    let pipe_half = BuildingKind::Pipe.half_extents(&cfg);
    let pj_half = BuildingKind::Pumpjack.half_extents(&cfg);
    let adj_pipe_pos = sim::map::build_grid_to_world(6, 5, &cfg);
    assert!(
        !sim::map::overlaps_box_footprint(
            adj_pipe_pos,
            pipe_half,
            [(well_pos, cfg.map.oil_well_radius)],
            [(well_pos, pj_half)],
        ),
        "Pipe flush-adjacent to an Oil Well / Pumpjack must NOT be blocked"
    );
    assert!(
        sim::map::overlaps_box_footprint(
            well_pos,
            pipe_half,
            [(well_pos, cfg.map.oil_well_radius)],
            [],
        ),
        "Pipe directly overlapping an Oil Well tile must still be blocked"
    );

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

#[test]
fn procedural_water_bodies_block_ground_units_and_recede_toward_center_when_drained() {
    use sim::nav::NavGrid;
    use sim::types::{
        ForestTile, HubState, OreDeposit, ScrapHeap, WATER_DRY_EPS, WaterBodies, WaterTile,
    };

    let mut app = common::build_sim_app();
    // Isolate lake-count verification from optional procedural rivers (which can merge lakes or add bodies)
    app.world_mut()
        .resource_mut::<GameConfig>()
        .map
        .rivers_enabled = false;
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;

    // 1. Procedural water bodies spawn (2 guaranteed starting small lakes + mirrored scattered lakes),
    //    track exact volumes, and avoid Hubs/nodes
    let body_count = app.world().resource::<WaterBodies>().bodies.len();
    assert_eq!(
        body_count,
        2 + cfg.map.water_bodies * 2,
        "Expected 2 starting lakes + {} mirrored scattered water bodies, got {}",
        cfg.map.water_bodies * 2,
        body_count
    );

    let mut tiles_by_body: std::collections::HashMap<u32, (usize, f32)> =
        std::collections::HashMap::new();
    let mut water_positions: Vec<Vec2> = Vec::new();
    {
        let mut wq = app.world_mut().query::<(&Transform, &WaterTile)>();
        for (tf, w) in wq.iter(app.world()) {
            assert!(w.remaining > WATER_DRY_EPS);
            let entry = tiles_by_body.entry(w.body_id).or_insert((0, 0.0));
            entry.0 += 1;
            entry.1 += w.remaining;
            water_positions.push(tf.translation.truncate());
        }
    }
    for (id, body) in &app.world().resource::<WaterBodies>().bodies {
        let &(cnt, sum_rem) = tiles_by_body
            .get(id)
            .expect("Every registered WaterBody should have spawned WaterTiles");
        assert_eq!(cnt, body.active_tiles);
        assert_eq!(cnt, body.initial_tiles);
        assert!(
            (sum_rem - body.remaining).abs() < 1.0,
            "Water volume conservation failed for body #{id}: tiles={sum_rem}, body={}",
            body.remaining
        );
        assert!(
            (body.remaining - body.max_water).abs() < 0.01,
            "Freshly spawned body #{id} should start full"
        );
    }

    // Water must not overlap Hubs, Ore Deposits, Scrap Heaps, or Forests
    let hub_positions: Vec<Vec2> = app
        .world_mut()
        .query_filtered::<&Transform, With<HubState>>()
        .iter(app.world())
        .map(|tf| tf.translation.truncate())
        .collect();
    let mut node_positions: Vec<Vec2> = app
        .world_mut()
        .query_filtered::<&Transform, With<OreDeposit>>()
        .iter(app.world())
        .map(|tf| tf.translation.truncate())
        .collect();
    node_positions.extend(
        app.world_mut()
            .query_filtered::<&Transform, With<ScrapHeap>>()
            .iter(app.world())
            .map(|tf| tf.translation.truncate()),
    );
    node_positions.extend(
        app.world_mut()
            .query_filtered::<&Transform, With<ForestTile>>()
            .iter(app.world())
            .map(|tf| tf.translation.truncate()),
    );
    // Each player's Hub has a comparatively small starting lake close by (within initial vision),
    // and no water tile ever overlaps a Hub, Ore Deposit, Scrap Heap, or Forest.
    let mut water_tiles_with_body: Vec<(u32, Vec2)> = Vec::new();
    {
        let mut wq = app.world_mut().query::<(&Transform, &WaterTile)>();
        for (tf, w) in wq.iter(app.world()) {
            water_tiles_with_body.push((w.body_id, tf.translation.truncate()));
        }
    }
    for hp in &hub_positions {
        let near_bodies: Vec<&sim::types::WaterBody> = app
            .world()
            .resource::<WaterBodies>()
            .bodies
            .values()
            .filter(|b| {
                water_tiles_with_body.iter().any(|&(bid, wp)| {
                    bid == b.id && wp.distance(*hp) <= cfg.drones.hub.vision_radius
                })
            })
            .collect();
        assert_eq!(
            near_bodies.len(),
            1,
            "Expected exactly 1 starting small lake within Hub vision of {hp:?}, found {}",
            near_bodies.len()
        );
        let starting_lake = near_bodies[0];
        assert!(
            starting_lake.initial_tiles >= cfg.map.starting_water_tiles_min
                && starting_lake.initial_tiles < cfg.map.water_tiles_min,
            "Starting lake ({} tiles) should be small compared to scattered lakes (>= {} tiles)",
            starting_lake.initial_tiles,
            cfg.map.water_tiles_min
        );
    }

    for wp in &water_positions {
        for hp in &hub_positions {
            assert!(
                wp.distance(*hp) > cfg.drones.hub.body_radius + g * 1.5,
                "Water tile {wp:?} spawned too close to Hub {hp:?}"
            );
        }
        for np in &node_positions {
            assert!(
                wp.distance(*np) > g * 0.9,
                "Water tile {wp:?} overlapped resource/forest node {np:?}"
            );
        }
    }

    // 2. Spawn a clean 5x5 square lake centered at grid cell (0, 0) to verify pathfinding,
    //    ground-unit blocking, and center-ward recession when drained.
    let mut lake_cells = Vec::new();
    for gx in -2..=2 {
        for gy in -2..=2 {
            lake_cells.push((gx, gy));
        }
    }
    let lake_id = {
        let mut wb = app.world_mut().resource_mut::<WaterBodies>().clone();
        let mut commands = app.world_mut().commands();
        let id = sim::water::spawn_water_body(&mut commands, &cfg, &mut wb, &lake_cells, 400.0);
        *app.world_mut().resource_mut::<WaterBodies>() = wb;
        id
    };
    let center_pos = sim::map::build_grid_to_world(0, 0, &cfg);
    let drone_e = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            center_pos,
        )
    };
    app.world_mut().flush();
    app.update();
    app.update();

    let west = sim::map::build_grid_to_world(-4, 0, &cfg);
    let east = sim::map::build_grid_to_world(4, 0, &cfg);
    let light_r = cfg.drones.light_combat.body_radius;

    // Ground units cannot cross the active lake: LOS is blocked, A* detours around water,
    // and collision resolution ejects any ground unit placed inside water onto dry land.
    {
        let nav = app.world().resource::<NavGrid>();
        assert!(nav.is_water_cell(0, 0));
        assert!(nav.is_water_cell(-2, -2));
        assert!(
            !nav.line_of_sight_clear(west, east, light_r),
            "Active lake must block straight-line ground movement across it"
        );
        let path = nav.find_path(west, east, light_r);
        assert!(
            path.len() >= 2,
            "Ground A* path must detour around the 5x5 lake, got {path:?}"
        );
        for wp in &path {
            assert!(
                !nav.is_water_at(*wp),
                "Ground path waypoint {wp:?} must not land on water"
            );
        }
    }
    let ejected_pos = app
        .world()
        .entity(drone_e)
        .get::<Transform>()
        .unwrap()
        .translation
        .truncate();
    assert!(
        !app.world().resource::<NavGrid>().is_water_at(ejected_pos),
        "Collision resolution must eject ground unit out of water: pos={ejected_pos:?}"
    );

    // 3. Drain 55% of the lake -> outer rim tiles dry up & despawn while center (0, 0) stays wet
    let max_vol = app
        .world()
        .resource::<WaterBodies>()
        .get(lake_id)
        .unwrap()
        .max_water;
    let drained_1 = app
        .world_mut()
        .resource_mut::<WaterBodies>()
        .drain(lake_id, max_vol * 0.55);
    assert!((drained_1 - max_vol * 0.55).abs() < 0.01);
    app.update();

    let mut remaining_cells_mid: Vec<(i32, i32)> = Vec::new();
    let mut sum_mid = 0.0_f32;
    {
        let mut wq = app.world_mut().query::<&WaterTile>();
        for w in wq.iter(app.world()) {
            if w.body_id == lake_id {
                remaining_cells_mid.push(w.cell);
                sum_mid += w.remaining;
            }
        }
    }
    let body_mid = app
        .world()
        .resource::<WaterBodies>()
        .get(lake_id)
        .unwrap()
        .clone();
    assert!(
        remaining_cells_mid.len() < 25 && remaining_cells_mid.len() >= 5,
        "Draining 55% should recede outer rim while preserving core, remaining={}",
        remaining_cells_mid.len()
    );
    assert_eq!(remaining_cells_mid.len(), body_mid.active_tiles);
    assert!(
        (sum_mid - body_mid.remaining).abs() < 1.0,
        "Total tile water ({sum_mid}) must match tracked WaterBody.remaining ({})",
        body_mid.remaining
    );
    // Outermost corners must be dry while the deepest center (0, 0) remains wet!
    assert!(!remaining_cells_mid.contains(&(-2, -2)));
    assert!(!remaining_cells_mid.contains(&(2, 2)));
    assert!(remaining_cells_mid.contains(&(0, 0)));
    // Average distance to center must strictly shrink as water recedes inward
    let avg_dist = |cells: &[(i32, i32)]| -> f32 {
        cells
            .iter()
            .map(|&(gx, gy)| ((gx * gx + gy * gy) as f32).sqrt())
            .sum::<f32>()
            / cells.len().max(1) as f32
    };
    assert!(
        avg_dist(&remaining_cells_mid) < avg_dist(&lake_cells),
        "Water must recede strictly toward its center"
    );
    // Dried corner cell (-2, -2) is immediately passable in NavGrid again
    assert!(
        !app.world().resource::<NavGrid>().is_water_cell(-2, -2),
        "Dried rim tile must immediately become passable in NavGrid"
    );

    // 4. Drain down to 4% -> only the deepest center tile (0, 0) remains
    let drain_to_core = (body_mid.remaining - max_vol * 0.04).max(0.0);
    app.world_mut()
        .resource_mut::<WaterBodies>()
        .drain(lake_id, drain_to_core);
    app.update();

    let remaining_core: Vec<(i32, i32)> = app
        .world_mut()
        .query::<&WaterTile>()
        .iter(app.world())
        .filter(|w| w.body_id == lake_id)
        .map(|w| w.cell)
        .collect();
    assert!(
        remaining_core.contains(&(0, 0)) && remaining_core.len() < remaining_cells_mid.len(),
        "Near-empty lake should contract tightly around center (0, 0), got {remaining_core:?}"
    );

    // 5. Drain the rest -> lake completely dries up, all tiles despawn, ground LOS opens cleanly!
    app.world_mut()
        .resource_mut::<WaterBodies>()
        .drain(lake_id, max_vol);
    app.update();

    let body_dry = app.world().resource::<WaterBodies>().get(lake_id).unwrap();
    assert!(body_dry.is_dry());
    assert_eq!(body_dry.active_tiles, 0);
    assert_eq!(body_dry.remaining, 0.0);
    let leftover = app
        .world_mut()
        .query::<&WaterTile>()
        .iter(app.world())
        .filter(|w| w.body_id == lake_id)
        .count();
    assert_eq!(leftover, 0);
    assert!(
        app.world()
            .resource::<NavGrid>()
            .line_of_sight_clear(west, east, light_r),
        "Once completely drained, ground units must be able to move straight across the dried lakebed"
    );
}

#[test]
fn hpa_optimal_corridor_and_enemy_territory_avoidance_route_via_friendly_south_corridor() {
    use sim::battle_groups::{BattleGroup, BattleGroupsState, SectorLineOrientation};
    use sim::core::SimRng;
    use sim::nav::{HoldFrontMask, NavGrid};

    let mut app = common::build_sim_app_with_step(50);
    app.world_mut()
        .resource_mut::<GameConfig>()
        .map
        .cliffs_enabled = false;
    app.insert_resource(SimRng::from_seed(1909439474));
    app.update();
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
    let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);

    // Exact Seed 1909439474 screenshot layout: BG 1 at (6, 4) E/W facing South, BG 2 at (8, 3) N/S
    let mut bgs = BattleGroupsState::new();
    bgs.blue_groups.push(BattleGroup::new(1, Faction::Blue));
    bgs.blue_groups.push(BattleGroup::new(2, Faction::Blue));
    assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![(6, 4)], Some(blue_hub), &cfg));
    bgs.set_group_hold_orientation(Faction::Blue, 1, SectorLineOrientation::EastWest);
    if let Some(res) = bgs.resolve_group_line(Faction::Blue, 1, false, Some(red_hub), Vec2::X, &cfg)
        && res.ew_normal.y > 0.0
    {
        bgs.flip_group_hold_facing(Faction::Blue, 1);
    }
    assert!(bgs.set_group_hold_line(Faction::Blue, 2, vec![(8, 3)], Some(blue_hub), &cfg));
    let hf = bgs
        .build_faction_hold_front(Faction::Blue, Some(red_hub), Vec2::X, &cfg)
        .expect("Blue hold front should build");

    let nav = app.world().resource::<NavGrid>();
    let mut mask = HoldFrontMask::default();
    mask.sync(nav, &hf, 1, 80.0);

    let r = cfg.drones.light_combat.body_radius;
    let goal = Vec2::new(-1750.0, -180.0);

    // 1. Pure HPA* (no enemy territory penalty): from (-3650, -50) (slightly south of the lake
    //    midpoint), optimal bidirectional termination must pick the shorter southern corridor.
    let start_south_bias = Vec2::new(-3650.0, -50.0);
    let path_pure = nav.find_path_weighted(
        start_south_bias,
        goal,
        r,
        &|p| mask.is_forbidden_exact(p, &hf),
        &|cur, nxt| hf.allows_retreat_step(cur, nxt, mask.is_forbidden_exact(cur, &hf)),
        &|p| {
            if p.distance(goal) <= 100.0 {
                0
            } else if mask.is_transit_band(p) {
                30
            } else {
                0
            }
        },
    );
    let pure_max_y = path_pure
        .iter()
        .map(|p| p.y)
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        pure_max_y < 300.0,
        "Optimal bidirectional HPA* must pick the shorter southern corridor (got max_y={pure_max_y:.0}, wps={path_pure:?})"
    );

    // 2. With known Red territory north of the western lake (matching the screenshot: y > 350
    //    around x in [-3400..-2700]), even replacement drones spawning north of Blue's Hub must
    //    reject the enemy-held northern pass and route cleanly through the broad friendly
    //    southern corridor east to BG 1!
    for start in [
        Vec2::new(-4000.0, 120.0),
        Vec2::new(-3800.0, 150.0),
        Vec2::new(-3650.0, 50.0),
    ] {
        nav.clear_corridor_cache();
        let path_safe = nav.find_path_weighted(
            start,
            goal,
            r,
            &|p| mask.is_forbidden_exact(p, &hf),
            &|cur, nxt| hf.allows_retreat_step(cur, nxt, mask.is_forbidden_exact(cur, &hf)),
            &|p| {
                if p.distance(goal) <= 100.0 {
                    return 0;
                }
                let in_red_north_tip = p.y > 350.0 && (-3400.0..=-2600.0).contains(&p.x);
                let mut c = if in_red_north_tip { 90 } else { 0 };
                if mask.is_transit_band(p) {
                    c += 30;
                }
                c
            },
        );
        let max_y = path_safe
            .iter()
            .map(|p| p.y)
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            max_y < 300.0,
            "Replacement drone from {start:?} must avoid known enemy territory north of the lake and take the southern corridor (got max_y={max_y:.0}, wps={path_safe:?})"
        );
    }
}

#[test]
fn procedural_rivers_snake_vary_width_connect_to_lakes_and_allow_shallow_crossings() {
    use rand::SeedableRng;
    use rand::rngs::StdRng;
    use sim::core::SimRng;
    use sim::map::{build_grid_to_world, world_to_build_grid};
    use sim::nav::NavGrid;
    use sim::river::{generate_procedural_rivers, merge_lakes_and_rivers};
    use sim::types::{WaterBodies, WaterTile};
    use sim::water::spawn_water_body_with_crossings;
    use std::collections::HashSet;

    let mut cfg = GameConfig::load_from_disk();
    let sx = sim::map::effective_start_x_offset(&cfg);
    let keep_clear = [(Vec2::new(-sx, 0.0), 520.0), (Vec2::new(sx, 0.0), 520.0)];

    // 1. Optional toggle: `rivers_enabled = false` generates zero rivers
    cfg.map.rivers_enabled = false;
    let mut rng_off = StdRng::seed_from_u64(42);
    assert!(
        generate_procedural_rivers(&[], &HashSet::new(), &keep_clear, &cfg, &mut rng_off)
            .is_empty(),
        "rivers_enabled = false must not generate any rivers"
    );

    // 2. Across 30 seeds with default `river_spawn_chance` (0.75) and 2 scattered lakes:
    //    - Some seeds spawn rivers and some skip them (optional feature)
    //    - Some rivers connect seamlessly to lakes AND some flow independently
    //    - Rivers snake (significant perpendicular bend) and vary in width
    //    - Dividing N-S rivers always have 1..=2 shallow crossings
    cfg.map.rivers_enabled = true;
    let lake_a: Vec<(i32, i32)> = (-20..=-12)
        .flat_map(|gx| (-4..=4).map(move |gy| (gx, gy)))
        .collect();
    let lake_b: Vec<(i32, i32)> = (14..=22)
        .flat_map(|gx| (10..=18).map(move |gy| (gx, gy)))
        .collect();
    let sample_lakes = vec![lake_a.clone(), lake_b.clone()];

    let mut seeds_with_rivers = 0usize;
    let mut seeds_without_rivers = 0usize;
    let mut saw_lake_connected = false;
    let mut saw_standalone = false;
    let mut saw_crossings = false;
    let mut saw_snaking_and_var_width = false;

    for seed in 1u64..=30 {
        let mut rng = StdRng::seed_from_u64(seed * 7919);
        let rivers =
            generate_procedural_rivers(&sample_lakes, &HashSet::new(), &keep_clear, &cfg, &mut rng);
        if rivers.is_empty() {
            seeds_without_rivers += 1;
            continue;
        }
        seeds_with_rivers += 1;
        for r in &rivers {
            assert!(r.cells.len() >= 16);
            if r.connected_lakes.is_empty() {
                saw_standalone = true;
            } else {
                saw_lake_connected = true;
            }
            if r.divides_map_ns {
                assert!(
                    !r.shallow_crossings.is_empty(),
                    "N-S dividing river on seed {seed} must have at least one shallow crossing"
                );
            }
            if !r.shallow_crossings.is_empty() {
                saw_crossings = true;
            }
            // Check snaking (bbox orthogonal to chord) and variable row width
            let mut row_counts: std::collections::HashMap<i32, usize> =
                std::collections::HashMap::new();
            let mut min_x = i32::MAX;
            let mut max_x = i32::MIN;
            for &(gx, gy) in &r.cells {
                *row_counts.entry(gy).or_insert(0) += 1;
                min_x = min_x.min(gx);
                max_x = max_x.max(gx);
            }
            let min_w = row_counts.values().copied().min().unwrap_or(0);
            let max_w = row_counts.values().copied().max().unwrap_or(0);
            if (max_x - min_x) >= 12 && max_w >= min_w + 2 {
                saw_snaking_and_var_width = true;
            }
        }

        // Seamless lake+river merging preserves every cell without duplicates
        let merged = merge_lakes_and_rivers(sample_lakes.clone(), rivers, &cfg);
        let mut seen = HashSet::new();
        for f in &merged {
            for &c in &f.cells {
                assert!(
                    seen.insert(c),
                    "Merged water features must not duplicate cell {c:?}"
                );
            }
        }
    }

    assert!(
        seeds_with_rivers > 0 && seeds_without_rivers > 0,
        "Rivers should be optional across seeds (with={seeds_with_rivers}, without={seeds_without_rivers})"
    );
    assert!(
        saw_lake_connected && saw_standalone,
        "Rivers should both connect seamlessly to lakes ({saw_lake_connected}) and flow independently ({saw_standalone})"
    );
    assert!(
        saw_crossings,
        "Rivers should spawn optional shallow crossings"
    );
    assert!(
        saw_snaking_and_var_width,
        "Rivers should snake laterally and exhibit variable channel widths"
    );

    // 3. NavGrid integration: deep river channel blocks ground units, shallow crossing is passable!
    let mut app = common::build_sim_app_with_step(50);
    app.insert_resource(SimRng::from_seed(12345));
    app.update();
    common::clear_procedural_terrain_near(&mut app, Vec2::ZERO, 1000.0);

    let g = cfg.map.build_grid_size;
    let river_cells: Vec<(i32, i32)> = (-1..=1)
        .flat_map(|gx| (-20..=20).map(move |gy| (gx, gy)))
        .collect();
    let crossing_cells: HashSet<(i32, i32)> = (-1..=1)
        .flat_map(|gx| (-1..=1).map(move |gy| (gx, gy)))
        .collect();
    {
        let mut wb = app.world().resource::<WaterBodies>().clone();
        {
            let mut commands = app.world_mut().commands();
            spawn_water_body_with_crossings(
                &mut commands,
                &cfg,
                &mut wb,
                &river_cells,
                &crossing_cells,
                500.0,
            );
        }
        *app.world_mut().resource_mut::<WaterBodies>() = wb;
    }
    // Mark the dividing river as already scouted/explored by Red so Red's fog-aware NavGrid
    // knows the river seals the map from North to South.
    {
        let mut fog = app.world_mut().resource_mut::<sim::fog::FogOfWar>();
        fog.red.fill(sim::fog::FogCellState::Shrouded);
        fog.red_explored_version = fog.red_explored_version.wrapping_add(1);
    }
    app.world_mut().resource_mut::<NavGrid>().refresh_timer = 999.0;
    app.update();
    app.update();

    let nav = app.world().resource::<NavGrid>();
    let deep_pos = build_grid_to_world(0, 8, &cfg);
    let ford_pos = build_grid_to_world(0, 0, &cfg);
    assert!(
        nav.is_water_at(deep_pos),
        "Deep river tile at {deep_pos:?} must block ground units in NavGrid"
    );
    assert!(
        !nav.is_water_at(ford_pos),
        "Shallow crossing tile at {ford_pos:?} must be passable in NavGrid"
    );

    // A ground unit on the West bank north of the ford must pathfind DOWN through the shallow
    // crossing and back UP to the East bank without crossing deep water!
    let start_w = build_grid_to_world(-4, 4, &cfg);
    let goal_e = build_grid_to_world(4, 4, &cfg);
    let path = nav.find_path(start_w, goal_e, cfg.drones.light_combat.body_radius);
    assert!(
        !path.is_empty() && path.back().unwrap().distance(goal_e) <= g * 1.5,
        "Ground unit must find a path across the shallow river crossing (wps={path:?})"
    );
    let mut prev = start_w;
    let mut crossed_ford = false;
    for &wp in &path {
        for s in 1..=16 {
            let p = prev.lerp(wp, s as f32 / 16.0);
            assert!(
                !nav.is_water_at(p),
                "Path across river must never step onto deep impassable water (hit {p:?})"
            );
            let cell = world_to_build_grid(p, &cfg);
            if crossing_cells.contains(&cell) {
                crossed_ford = true;
            }
        }
        prev = wp;
    }
    assert!(
        crossed_ford,
        "Ground unit path from West bank to East bank should traverse the shallow crossing"
    );

    // Verify full map generation keeps Blue Hub -> Red Hub navigable AND every river crossing
    // is flanked exclusively by the shallowest water tiles (`depth_fraction < WATER_SHALLOW_DEPTH_MAX`).
    let mut checked_flank_tiles = 0usize;
    for seed in [7u64, 19, 42, 101, 2025] {
        let mut map_app = common::build_sim_app_with_step(50);
        {
            let mut c = map_app.world_mut().resource_mut::<GameConfig>();
            c.map.rivers_enabled = true;
            c.map.river_spawn_chance = 1.0;
        }
        map_app.insert_resource(SimRng::from_seed(seed));
        map_app.update();
        map_app.update();
        let m_cfg = map_app.world().resource::<GameConfig>().clone();
        let m_nav = map_app.world().resource::<NavGrid>();
        let m_sx = sim::map::effective_start_x_offset(&m_cfg);
        let b_start = Vec2::new(-m_sx + 160.0, 0.0);
        let r_goal = Vec2::new(m_sx - 160.0, 0.0);
        let route = m_nav.find_path(b_start, r_goal, m_cfg.drones.heavy_combat.body_radius);
        assert!(
            !route.is_empty() && route.back().unwrap().distance(r_goal) <= 120.0,
            "Seed {seed}: Blue and Red Hubs must remain ground-navigable when procedural rivers spawn (end={:?})",
            route.back()
        );

        let all_tiles: std::collections::HashMap<(i32, i32), WaterTile> = map_app
            .world_mut()
            .query::<&WaterTile>()
            .iter(map_app.world())
            .map(|w| (w.cell, *w))
            .collect();
        let mut flank_cells: HashSet<(i32, i32)> = HashSet::new();
        for (&(gx, gy), tile) in &all_tiles {
            if !tile.is_shallow_crossing {
                continue;
            }
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let nb = (gx + dx, gy + dy);
                    if let Some(nt) = all_tiles.get(&nb)
                        && !nt.is_shallow_crossing
                    {
                        assert!(
                            nt.depth_fraction < sim::types::WATER_SHALLOW_DEPTH_MAX
                                && nt.remaining > sim::types::WATER_DRY_EPS,
                            "Seed {seed}: River crossing at ({gx},{gy}) must be flanked by shallowest tiles (< {:.2}), got depth_fraction={:.3} at {nb:?}",
                            sim::types::WATER_SHALLOW_DEPTH_MAX,
                            nt.depth_fraction
                        );
                        flank_cells.insert(nb);
                        checked_flank_tiles += 1;
                    }
                }
            }
        }
        // Rings 2..=3 outside the shallow flanking band must transition gradually (never deep blue),
        // and shoreline bank tiles in ring 2 must remain in the shallowest tier for a V-shaped taper.
        let mut ring2_cells: HashSet<(i32, i32)> = HashSet::new();
        for &(gx, gy) in &flank_cells {
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = (gx + dx, gy + dy);
                if let Some(nt) = all_tiles.get(&nb)
                    && !nt.is_shallow_crossing
                    && !flank_cells.contains(&nb)
                {
                    assert!(
                        nt.depth_fraction < sim::types::WATER_DEEP_DEPTH_MIN,
                        "Seed {seed}: Ring-2 transition tile {nb:?} outside crossing flank must not jump directly to deep water (>= {:.2}), got {:.3}",
                        sim::types::WATER_DEEP_DEPTH_MIN,
                        nt.depth_fraction
                    );
                    let touches_land = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                        .iter()
                        .any(|&(ox, oy)| !all_tiles.contains_key(&(nb.0 + ox, nb.1 + oy)));
                    if touches_land {
                        assert!(
                            nt.depth_fraction < sim::types::WATER_SHALLOW_DEPTH_MAX,
                            "Seed {seed}: Ring-2 shoreline bank tile {nb:?} should stay shallow (< {:.2}) for gradual taper, got {:.3}",
                            sim::types::WATER_SHALLOW_DEPTH_MAX,
                            nt.depth_fraction
                        );
                    }
                    ring2_cells.insert(nb);
                }
            }
        }
        for &(gx, gy) in &ring2_cells {
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = (gx + dx, gy + dy);
                if let Some(nt) = all_tiles.get(&nb)
                    && !nt.is_shallow_crossing
                    && !flank_cells.contains(&nb)
                    && !ring2_cells.contains(&nb)
                {
                    assert!(
                        nt.depth_fraction < sim::types::WATER_DEEP_DEPTH_MIN,
                        "Seed {seed}: Ring-3 transition tile {nb:?} must continue gradual taper before deep water (< {:.2}), got {:.3}",
                        sim::types::WATER_DEEP_DEPTH_MIN,
                        nt.depth_fraction
                    );
                }
            }
        }
    }
    assert!(
        checked_flank_tiles > 0,
        "Expected procedural river seeds to exercise crossing flanking depth checks"
    );
}

#[test]
fn long_river_distant_crossing_routes_all_nearby_units_and_handles_dynamic_bridge_toggle() {
    use sim::map::build_grid_to_world;
    use sim::nav::{NavGrid, NavPath, steer_with_nav};

    let cfg = GameConfig::load_from_disk();
    let g = cfg.map.build_grid_size;
    let light_r = cfg.drones.light_combat.body_radius;
    let heavy_r = cfg.drones.heavy_combat.body_radius;
    let speed = cfg.drones.light_combat.speed;
    let max_gy = ((cfg.map.height * 0.5) / g).ceil() as i32 + 2;

    // 1. Full-height N-S river at gx in -1..=1 with ONLY one shallow crossing ~1,400u north
    //    (reproducing Seed 1473249534 where ~14 units on the east bank slammed into the river
    //    because their west-bank goal was within <= 1 chunk while the crossing was 1,400u away).
    let crossing_gy_min = 34;
    let crossing_gy_max = 36;
    let river_with_far_crossing: Vec<(i32, i32)> = (-1..=1)
        .flat_map(|gx| {
            (-max_gy..=max_gy)
                .filter(|&gy| !(crossing_gy_min..=crossing_gy_max).contains(&gy))
                .map(move |gy| (gx, gy))
        })
        .collect();

    let mut nav = NavGrid::new(&cfg);
    nav.rebuild_from_shapes_and_water(&[], &[], &river_with_far_crossing);

    // Place 4 units right near the east riverbank (only 240u = 0.37 chunks from their west-bank
    // goal!) plus 1 unit further east, verifying ALL of them route north through the crossing.
    let goal_west = build_grid_to_world(-3, 0, &cfg);
    let starts = [
        build_grid_to_world(3, 0, &cfg),
        build_grid_to_world(3, -1, &cfg),
        build_grid_to_world(3, 1, &cfg),
        build_grid_to_world(4, 0, &cfg),
        build_grid_to_world(28, 0, &cfg),
    ];

    for (idx, &start) in starts.iter().enumerate() {
        assert!(
            nav.is_ground_reachable(start, goal_west, light_r),
            "Unit {idx} at {start:?} must see west bank as ground-reachable via distant north crossing"
        );
        let mut pos = start;
        let mut path = NavPath::default();
        let mut max_y = pos.y;
        let dt = 1.0 / 20.0;
        let max_steps = ((20.0 * 45.0) * (115.0 / speed).max(1.0)).ceil() as usize;
        for _ in 0..max_steps {
            if pos.distance(goal_west) <= 32.0 {
                break;
            }
            let (next, _) =
                steer_with_nav(&nav, &mut path, pos, goal_west, speed, dt, &cfg, light_r);
            assert!(
                !path.unreachable,
                "Unit {idx} must not mark reachable cross-river goal unreachable"
            );
            assert!(
                !nav.is_water_at(next),
                "Unit {idx} stepped into river water at {next:?}"
            );
            max_y = max_y.max(next.y);
            pos = next;
        }
        assert!(
            pos.distance(goal_west) <= 36.0 && max_y >= crossing_gy_min as f32 * g - 40.0,
            "Unit {idx} starting at {start:?} must route north through the distant crossing to reach {goal_west:?} (final={pos:?}, max_y={max_y:.0})"
        );
    }

    // 2. Dynamic terrain passability (buildable / destroyable bridge simulation):
    //    (a) 0-crossing dividing river -> disconnected in O(1), unit stops cleanly with `unreachable = true`.
    let river_no_crossing: Vec<(i32, i32)> = (-1..=1)
        .flat_map(|gx| (-max_gy..=max_gy).map(move |gy| (gx, gy)))
        .collect();
    nav.rebuild_from_shapes_and_water(&[], &[], &river_no_crossing);

    let east_pos = build_grid_to_world(4, 0, &cfg);
    assert!(
        !nav.is_ground_reachable(east_pos, goal_west, light_r),
        "0-crossing dividing river must disconnect east and west banks for Light units"
    );
    assert!(
        !nav.is_ground_reachable(east_pos, goal_west, heavy_r),
        "0-crossing dividing river must disconnect east and west banks for Heavy units"
    );

    let mut path = NavPath::default();
    let (next_blocked, dir_blocked) = steer_with_nav(
        &nav,
        &mut path,
        east_pos,
        goal_west,
        speed,
        1.0 / 20.0,
        &cfg,
        light_r,
    );
    assert!(
        path.unreachable && dir_blocked == Vec2::ZERO && next_blocked == east_pos,
        "Unreachable cross-river goal must set NavPath::unreachable and stop cleanly without grinding into the riverbank (pos={next_blocked:?}, dir={dir_blocked:?}, unreach={})",
        path.unreachable
    );

    //    (b) Build a 3-tile bridge at gy in -1..=1 -> dirty chunks rebuild, `is_ground_reachable`
    //        flips to true, `path.unreachable` auto-clears via `nav.version`, and unit crosses!
    let river_with_bridge: Vec<(i32, i32)> = (-1..=1)
        .flat_map(|gx| {
            (-max_gy..=max_gy)
                .filter(|&gy| !(-1..=1).contains(&gy))
                .map(move |gy| (gx, gy))
        })
        .collect();
    nav.rebuild_from_shapes_and_water(&[], &[], &river_with_bridge);
    assert!(
        nav.is_ground_reachable(east_pos, goal_west, light_r)
            && nav.is_ground_reachable(east_pos, goal_west, heavy_r),
        "Opening a 3-tile bridge must immediately reconnect east & west banks for Light and Heavy units"
    );

    let mut pos = east_pos;
    for _ in 0..(20 * 10) {
        if pos.distance(goal_west) <= 24.0 {
            break;
        }
        let (next, _) = steer_with_nav(
            &nav,
            &mut path,
            pos,
            goal_west,
            speed,
            1.0 / 20.0,
            &cfg,
            light_r,
        );
        assert!(!nav.is_water_at(next));
        pos = next;
    }
    assert!(
        !path.unreachable && pos.distance(goal_west) <= 28.0,
        "Unit must automatically recover from unreachable state and cross newly built bridge (pos={pos:?}, unreach={})",
        path.unreachable
    );

    //    (c) Destroy the bridge -> immediately flips back to unreachable!
    nav.rebuild_from_shapes_and_water(&[], &[], &river_no_crossing);
    assert!(
        !nav.is_ground_reachable(east_pos, goal_west, light_r),
        "Destroying the bridge must immediately disconnect east and west banks again"
    );
}

#[test]
fn enemy_ai_gives_up_on_unreachable_river_sectors_and_resumes_when_bridge_opens() {
    use sim::battle_groups::{
        BattleGroupsState, sector_cell_center, sector_cell_for_pos, sector_grid_dims,
    };
    use sim::config::EnemyAiMode;
    use sim::core::SimRng;
    use sim::enemy_ai::EnemyAiState;
    use sim::map::spawn_drone;
    use sim::nav::NavGrid;
    use sim::types::{CombatUnit, DroneKind, Faction, WaterBodies, WaterTile};
    use sim::water::spawn_water_body_with_crossings;
    use std::collections::HashSet;

    let mut app = common::build_sim_app_with_step(100);
    app.insert_resource(SimRng::from_seed(9001));
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.map.rivers_enabled = false;
        cfg.map.cliffs_enabled = false;
        cfg.enemy_ai.mode = EnemyAiMode::Spawner;
        cfg.enemy_ai.aggressiveness = 0.90;
    }
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;
    let light_r = cfg.drones.light_combat.body_radius;
    let sx = sim::map::effective_start_x_offset(&cfg);
    let red_hub_pos = Vec2::new(sx, 0.0);

    // Clear procedural lakes/obstacles so only our deterministic dividing river separates Red & Blue
    let existing_water: Vec<Entity> = app
        .world_mut()
        .query_filtered::<Entity, With<WaterTile>>()
        .iter(app.world())
        .collect();
    for e in existing_water {
        app.world_mut().despawn(e);
    }
    let max_gy = ((cfg.map.height * 0.5) / g).ceil() as i32 + 2;
    let river_cells: Vec<(i32, i32)> = (-1..=1)
        .flat_map(|gx| (-max_gy..=max_gy).map(move |gy| (gx, gy)))
        .collect();
    {
        let mut wb = app.world().resource::<WaterBodies>().clone();
        {
            let mut commands = app.world_mut().commands();
            spawn_water_body_with_crossings(
                &mut commands,
                &cfg,
                &mut wb,
                &river_cells,
                &HashSet::new(),
                500.0,
            );
        }
        *app.world_mut().resource_mut::<WaterBodies>() = wb;
    }

    // Spawn a combat-ready Red battle group (>= 75% Lights) on the east bank near Red Hub
    let ready_l = (cfg.battle_groups.max_light_combat as f32
        * cfg.battle_groups.spawn_new_group_threshold)
        .ceil() as usize;
    let mut spawned_red = Vec::new();
    {
        let mut commands = app.world_mut().commands();
        let ce = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Red,
            DroneKind::Commander,
            red_hub_pos + Vec2::new(-140.0, 0.0),
        );
        commands.entity(ce).insert(sim::types::UnlimitedSupplies);
        spawned_red.push(ce);
        for i in 0..ready_l {
            let offset = Vec2::new(-180.0 - (i % 4) as f32 * 36.0, (i / 4) as f32 * 36.0 - 90.0);
            let e = spawn_drone(
                &mut commands,
                &cfg,
                Faction::Red,
                DroneKind::LightCombat,
                red_hub_pos + offset,
            );
            commands.entity(e).insert(sim::types::UnlimitedSupplies);
            spawned_red.push(e);
        }
    }
    app.update();
    for e in spawned_red {
        if let Some(mut cu) = app.world_mut().entity_mut(e).get_mut::<CombatUnit>() {
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
        }
    }
    // Mark the dividing river as already scouted/explored by Red so Red's fog-aware NavGrid
    // knows the river seals the map from North to South.
    {
        let mut fog = app.world_mut().resource_mut::<sim::fog::FogOfWar>();
        fog.red.fill(sim::fog::FogCellState::Shrouded);
        fog.red_explored_version = fog.red_explored_version.wrapping_add(1);
    }
    app.world_mut().resource_mut::<NavGrid>().refresh_timer = 999.0;
    app.update();
    app.update();

    let (cols, rows) = sector_grid_dims(&cfg);
    let (_red_col, red_row) = sector_cell_for_pos(red_hub_pos, &cfg);
    let west_bank_cell = (cols / 2 - 2, red_row);
    let west_bank_pos = sector_cell_center(west_bank_cell, &cfg);
    assert!(
        !app.world()
            .resource::<NavGrid>()
            .is_ground_reachable(red_hub_pos, west_bank_pos, light_r),
        "0-crossing river must make west-bank sector unreachable from Red Hub"
    );

    // 1. Force an unreachable west-bank Hold line onto Red BG 1 (simulating a destroyed bridge!)
    //    and step the AI: Red must immediately give up on the unreachable west-bank sector and
    //    re-assign its Hold line onto the reachable east bank!
    {
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        let gid = bgs
            .groups(Faction::Red)
            .first()
            .expect("Red BG 1 should exist")
            .id;
        assert!(bgs.set_group_hold_line(
            Faction::Red,
            gid,
            vec![west_bank_cell],
            Some(red_hub_pos),
            &cfg,
        ));
    }
    {
        let mut ai = app.world_mut().resource_mut::<EnemyAiState>();
        ai.red_front_col = Some(west_bank_cell.0);
        ai.red_advance_cooldown = 0.0;
    }

    for _ in 0..30 {
        app.update();
    }

    let (hold_after_giveup, front_col_blocked) = {
        let bgs = app.world().resource::<BattleGroupsState>();
        let ai = app.world().resource::<EnemyAiState>();
        let g1 = bgs.groups(Faction::Red).first().unwrap();
        (g1.hold_sector_line.clone(), ai.red_front_col)
    };
    assert!(
        !hold_after_giveup.is_empty(),
        "Red BG 1 should hold a reachable east-bank sector after giving up on the west bank"
    );
    for &c in &hold_after_giveup {
        let pt = sector_cell_center(c, &cfg);
        assert!(
            pt.x > 0.0
                && app
                    .world()
                    .resource::<NavGrid>()
                    .is_ground_reachable(red_hub_pos, pt, light_r),
            "Red AI must abandon unreachable west-bank Hold line and hold reachable east-bank sector (got {c:?} at {pt:?})"
        );
    }
    assert!(
        front_col_blocked.is_some_and(|fc| sector_cell_center((fc, red_row), &cfg).x > 0.0),
        "Red AI front_col must pull back to a reachable east-bank column (got {front_col_blocked:?})"
    );

    // 2. Now open a 3-tile passable bridge across the river by removing WaterTiles at gy in -1..=1:
    //    NavGrid must dynamically reconnect the banks so Red AI can target west-bank sectors again!
    let bridge_tiles: Vec<Entity> = app
        .world_mut()
        .query::<(Entity, &WaterTile)>()
        .iter(app.world())
        .filter(|(_, wt)| (-1..=1).contains(&wt.cell.1))
        .map(|(e, _)| e)
        .collect();
    assert!(!bridge_tiles.is_empty());
    for e in bridge_tiles {
        app.world_mut().despawn(e);
    }
    app.update();
    app.update();

    assert!(
        app.world()
            .resource::<NavGrid>()
            .is_ground_reachable(red_hub_pos, west_bank_pos, light_r),
        "Removing WaterTiles (building a bridge) must automatically restore NavGrid ground reachability"
    );

    // Let Red advance across the newly opened bridge (fast-forwarding advance cooldown)
    let mut crossed_west = false;
    for _ in 0..240 {
        {
            let mut ai = app.world_mut().resource_mut::<EnemyAiState>();
            ai.red_advance_cooldown = 0.0;
        }
        // Position BG 1 on its current hold line so quorum arrives quickly in this focused test
        let target_hold_pos = {
            let bgs = app.world().resource::<BattleGroupsState>();
            bgs.groups(Faction::Red)
                .first()
                .and_then(|g| g.hold_sector_line.first().copied())
                .map(|c| sector_cell_center(c, &cfg))
        };
        if let Some(hp) = target_hold_pos {
            if hp.x < 0.0 {
                crossed_west = true;
                break;
            }
            let mut idx = 0usize;
            for (f, mut tf, mut cu) in app
                .world_mut()
                .query::<(&Faction, &mut Transform, &mut CombatUnit)>()
                .iter_mut(app.world_mut())
            {
                if *f == Faction::Red {
                    tf.translation.x = hp.x;
                    let half_n = ready_l as f32 * 0.5;
                    tf.translation.y = hp.y + (idx as f32 - half_n) * 18.0;
                    cu.on_frontline = true;
                    idx += 1;
                }
            }
        }
        app.update();
    }
    let final_state = {
        let bgs = app.world().resource::<BattleGroupsState>();
        let ai = app.world().resource::<EnemyAiState>();
        (
            ai.red_front_col,
            bgs.groups(Faction::Red)
                .first()
                .map(|g| g.hold_sector_line.clone()),
        )
    };
    assert!(
        crossed_west,
        "Once a bridge opens across the river, Red AI must resume advancing its Hold line onto the west bank (rows={rows}, final={final_state:?})"
    );
}

#[test]
fn formation_never_extends_across_river_onto_opposite_bank_and_dead_end_stops_cleanly() {
    use sim::battle_groups::{
        BattleGroup, BattleGroupsState, is_beyond_resolved_hold_line, resolve_effective_spans,
        sample_ranked_slots_from_spans, sector_cell_center, sector_cell_for_pos,
    };
    use sim::nav::{NavGrid, NavPath, steer_with_nav_weighted};
    use sim::types::Faction;

    let cfg = GameConfig::load_from_disk();
    let g = cfg.map.build_grid_size;
    let light_r = cfg.drones.light_combat.body_radius;
    let heavy_r = cfg.drones.heavy_combat.body_radius;
    let sx = sim::map::effective_start_x_offset(&cfg);
    let blue_hub = Vec2::new(-sx, 0.0);
    let red_hub = Vec2::new(sx, 0.0);
    let hh = cfg.map.height * 0.5;
    let max_gy = (hh / g).ceil() as i32;

    // 1. Reproduce Screenshot 1 & 2 geometry:
    //    - Blue BG 1 holds a single N/S sector `(hold_col, hold_row)` in the northern half.
    //    - An E-W river channel cuts right across the middle of `(hold_col, hold_row)` (`river_gy..=river_gy+1`),
    //      linking a large NW lake (reaching right up to the northern map border!) to an eastern
    //      shallow crossing located beyond Blue's Hold line (hostile side).
    let hold_cell = sector_cell_for_pos(Vec2::new(400.0, 950.0), &cfg);
    let hold_center = sector_cell_center(hold_cell, &cfg);
    let river_gy = ((hold_center.y + 40.0) / g).floor() as i32;
    let hold_gx = (hold_center.x / g).floor() as i32;

    let mut water_cells: Vec<(i32, i32)> = Vec::new();
    // E-W river channel cutting straight across the Hold sector and east to a crossing beyond Hold
    for gx in (hold_gx - 22)..=(hold_gx + 3) {
        water_cells.push((gx, river_gy));
        water_cells.push((gx, river_gy + 1));
    }
    // Large NW lake connected to the west end of the river, extending all the way to the top map
    // border (leaving <= 20px at +hh, which used to create a fake passable nav border corridor!).
    for gx in (hold_gx - 26)..=(hold_gx - 10) {
        for gy in (river_gy + 1)..=max_gy {
            water_cells.push((gx, gy));
        }
    }
    // River bends south beyond the shallow crossing at `hold_gx + 4..=hold_gx + 6`
    for gx in (hold_gx + 4)..=(hold_gx + 6) {
        for gy in (-max_gy)..=(river_gy - 3) {
            water_cells.push((gx, gy));
        }
    }

    let mut nav = NavGrid::new(&cfg);
    nav.rebuild_from_shapes_and_water(&[], &[], &water_cells);

    let mut bgs = BattleGroupsState::new();
    bgs.blue_groups.push(BattleGroup::new(1, Faction::Blue));
    assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![hold_cell], Some(blue_hub), &cfg));
    let hold_res = bgs
        .resolve_group_line(Faction::Blue, 1, false, Some(red_hub), Vec2::X, &cfg)
        .expect("resolved hold line");
    let is_hostile = |p: Vec2| is_beyond_resolved_hold_line(p, &hold_res, Vec2::X);

    // Resolve Light spans & slots: MUST stay strictly on the south (near/Blue) bank of the river!
    let (light_spans, _) = resolve_effective_spans(
        &hold_res.points,
        &hold_res,
        &[hold_cell],
        Some(blue_hub),
        &nav,
        light_r,
        &is_hostile,
        24.0,
        &cfg,
    );
    assert!(
        !light_spans.is_empty(),
        "South bank of the Hold sector should produce valid dry spans"
    );
    let river_south_edge_y = river_gy as f32 * g;
    for span in &light_spans {
        for &pt in &span.points {
            assert!(
                pt.y < river_south_edge_y,
                "Formation span must NEVER extend across the river onto the north bank! Got pt={pt:?}, river_south_edge_y={river_south_edge_y:.1}"
            );
        }
    }
    let light_ranks = sample_ranked_slots_from_spans(
        &light_spans,
        16,
        light_r,
        34.0,
        true,
        &nav,
        &is_hostile,
        24.0,
        &cfg,
    );
    let all_light_slots: Vec<Vec2> = light_ranks.into_iter().flatten().map(|(p, _)| p).collect();
    assert_eq!(all_light_slots.len(), 16);
    for &slot in &all_light_slots {
        assert!(
            slot.y < river_south_edge_y,
            "Every BG 1 Light slot must stay on the south bank of the river (got {slot:?}, river_y={river_south_edge_y:.1})"
        );
    }

    // 2. Even when a river has a distant crossing 1,100u BEHIND the Hold line (so both banks are
    //    globally reachable on the friendly side!), a formation crossing the river must STILL stay
    //    strictly on ONE side (the near/friendly bank) and never split across both banks!
    let mut river_with_rear_crossing: Vec<(i32, i32)> = Vec::new();
    let max_gx = ((cfg.map.width * 0.5) / g).ceil() as i32 + 2;
    let rear_ford_gx = hold_gx - 28; // ~1,120u west behind Blue's Hold line
    for gx in -max_gx..=max_gx {
        if (rear_ford_gx..=(rear_ford_gx + 2)).contains(&gx) {
            continue;
        }
        river_with_rear_crossing.push((gx, river_gy));
        river_with_rear_crossing.push((gx, river_gy + 1));
    }
    nav.rebuild_from_shapes_and_water(&[], &[], &river_with_rear_crossing);

    let (spans_rear_ford, _) = resolve_effective_spans(
        &hold_res.points,
        &hold_res,
        &[hold_cell],
        Some(blue_hub),
        &nav,
        light_r,
        &is_hostile,
        24.0,
        &cfg,
    );
    assert!(!spans_rear_ford.is_empty());
    for span in &spans_rear_ford {
        for &pt in &span.points {
            assert!(
                pt.y < river_south_edge_y,
                "Even with a distant rear river crossing, formation must NOT split across both banks (got {pt:?}, river_y={river_south_edge_y:.1})"
            );
        }
    }
    let _ = heavy_r;

    // 3. Dead-end map-border trap check (reproducing the lone trapped Blue drone north of the lake):
    //    Restore the NW lake touching +hh and verify the top-border strip above the lake is NOT
    //    passable, AND a drone west of the lake targeting the north bank behind the Hold line
    //    immediately recognizes `unreachable` instead of wandering north and oscillating back & forth!
    nav.rebuild_from_shapes_and_water(&[], &[], &water_cells);
    let top_edge_above_lake = Vec2::new((hold_gx - 18) as f32 * g, hh - 4.0);
    assert!(
        nav.exact_clearance(top_edge_above_lake) < light_r + 1.5,
        "Narrow strip between a border-touching lake and the map edge must NOT be passable (clear={:.1})",
        nav.exact_clearance(top_edge_above_lake)
    );

    let trapped_start = Vec2::new((hold_gx - 30) as f32 * g, hh - 280.0);
    let north_bank_goal = Vec2::new(hold_center.x, (river_gy + 4) as f32 * g);
    let mut pos = trapped_start;
    let mut path = NavPath::default();
    let speed = cfg.drones.light_combat.speed;
    let mut total_travel = 0.0_f32;
    for _ in 0..80 {
        let (next, _) = steer_with_nav_weighted(
            &nav,
            &mut path,
            pos,
            north_bank_goal,
            speed,
            1.0 / 20.0,
            &cfg,
            light_r,
            1,
            &is_hostile,
            &|_, _| false,
            &|_| 0,
        );
        total_travel += pos.distance(next);
        pos = next;
    }
    assert!(
        path.unreachable && total_travel < 40.0,
        "Unit facing a dead-end border lake + Hold-line barrier must stop cleanly without oscillating back and forth (unreach={}, travel={total_travel:.1}, pos={pos:?})",
        path.unreachable
    );
}

#[test]
fn river_spanning_sector_keeps_bg_on_near_bank_and_recessed_hold_does_not_jam_crossing() {
    use sim::battle_groups::{
        BattleGroup, BattleGroupsState, FactionHoldFront, filter_spans_to_anchor_bank,
        is_beyond_resolved_hold_line, offset_passable_spans, resolve_effective_spans,
        sector_cell_center, sector_cell_for_pos, sector_cell_size,
    };
    use sim::nav::{NavGrid, NavPath, steer_with_nav_weighted};
    use sim::types::Faction;

    let cfg = GameConfig::load_from_disk();
    let g = cfg.map.build_grid_size;
    let light_r = cfg.drones.light_combat.body_radius;
    let heavy_r = cfg.drones.heavy_combat.body_radius;
    let sx = sim::map::effective_start_x_offset(&cfg);
    let blue_hub = Vec2::new(-sx, 0.0);
    let red_hub = Vec2::new(sx, 0.0);
    let max_gy = ((cfg.map.height * 0.5) / g).ceil() as i32 + 2;

    // 1. Reproduce Image 1: N-S river sits immediately EAST of sector `(col, row)`'s centerline
    //    `center.x`, with a 3-tile shallow crossing straddling the bottom border of `(col, row)`.
    let river_cell = sector_cell_for_pos(Vec2::new(600.0, -600.0), &cfg);
    let rc = sector_cell_center(river_cell, &cfg);
    let cell_sz = sector_cell_size(&cfg);
    let river_gx_min = ((rc.x + 24.0) / g).floor() as i32;
    let river_gx_max = river_gx_min + 3; // 4-tile = 160px wide river channel east of `rc.x`
    let bot_edge_y = rc.y - cell_sz.y * 0.5;
    let ford_gy_top = (bot_edge_y / g).floor() as i32; // top tile inside `river_cell`, bottom 2 below it!
    let ford_gy_min = ford_gy_top - 2;

    let mut river_water: Vec<(i32, i32)> = Vec::new();
    for gx in river_gx_min..=river_gx_max {
        for gy in -max_gy..=max_gy {
            if (ford_gy_min..=ford_gy_top).contains(&gy) {
                continue;
            }
            river_water.push((gx, gy));
        }
    }
    let mut nav = NavGrid::new(&cfg);
    nav.rebuild_from_shapes_and_water(&[], &[], &river_water);

    let river_east_edge_x = (river_gx_max + 1) as f32 * g;
    let river_west_edge_x = river_gx_min as f32 * g;

    // Red (east Hub) holding `river_cell`: because `rc.x` is perched on the far west bank with the
    // river directly behind it along `-n = +X`, Red MUST pull coherently onto the dry EAST bank
    // (Lights AND Heavies all on the east bank, never splitting Lights west / Heavies east!).
    let mut red_bgs = BattleGroupsState::new();
    red_bgs.red_groups.push(BattleGroup::new(1, Faction::Red));
    assert!(red_bgs.set_group_hold_line(Faction::Red, 1, vec![river_cell], Some(red_hub), &cfg));
    let red_res = red_bgs
        .resolve_group_line(Faction::Red, 1, false, Some(blue_hub), -Vec2::X, &cfg)
        .unwrap();
    let red_hostile = |p: Vec2| is_beyond_resolved_hold_line(p, &red_res, -Vec2::X);
    let (red_light_spans, red_pulled) = resolve_effective_spans(
        &red_res.points,
        &red_res,
        &[river_cell],
        Some(red_hub),
        &nav,
        light_r,
        &red_hostile,
        24.0,
        &cfg,
    );
    assert!(
        red_pulled && !red_light_spans.is_empty(),
        "Red holding a river-spanning sector whose centerline has river directly behind it must pull onto the near east bank"
    );
    for span in &red_light_spans {
        for &pt in &span.points {
            assert!(
                pt.x >= river_east_edge_x,
                "Red Lights must form up cleanly on the east riverbank (pt={pt:?}, river_east_edge_x={river_east_edge_x:.1})"
            );
        }
    }
    let red_anchor = red_light_spans[0]
        .sample_at(red_light_spans[0].length * 0.5)
        .0;
    let red_heavy_spans = filter_spans_to_anchor_bank(
        offset_passable_spans(
            &red_light_spans,
            -cfg.territory.heavy_offset_behind,
            &nav,
            heavy_r,
            &red_hostile,
            30.0,
            &cfg,
        ),
        red_anchor,
        &nav,
        heavy_r,
        &red_hostile,
    );
    assert!(!red_heavy_spans.is_empty());
    for span in &red_heavy_spans {
        for &pt in &span.points {
            assert!(
                pt.x >= river_east_edge_x,
                "Red Heavies must stay on the same east bank behind Red Lights (pt={pt:?})"
            );
        }
    }

    // Blue (west Hub) holding the EXACT same `river_cell`: dry ground lies behind `rc.x` (-X),
    // so Blue keeps its Lights cleanly on the west bank!
    let mut blue_bgs = BattleGroupsState::new();
    blue_bgs
        .blue_groups
        .push(BattleGroup::new(2, Faction::Blue));
    assert!(blue_bgs.set_group_hold_line(Faction::Blue, 2, vec![river_cell], Some(blue_hub), &cfg));
    let blue_west_res = blue_bgs
        .resolve_group_line(Faction::Blue, 2, false, Some(red_hub), Vec2::X, &cfg)
        .unwrap();
    let blue_west_hostile = |p: Vec2| is_beyond_resolved_hold_line(p, &blue_west_res, Vec2::X);
    let (blue_light_spans, _) = resolve_effective_spans(
        &blue_west_res.points,
        &blue_west_res,
        &[river_cell],
        Some(blue_hub),
        &nav,
        light_r,
        &blue_west_hostile,
        24.0,
        &cfg,
    );
    assert!(!blue_light_spans.is_empty());
    for span in &blue_light_spans {
        for &pt in &span.points {
            assert!(
                pt.x <= river_west_edge_x,
                "Blue holding the same river sector must stay on the west bank (pt={pt:?}, river_west_edge_x={river_west_edge_x:.1})"
            );
        }
    }

    // 2. Reproduce Image 2: Blue BG 2 holds `river_cell` (west bank) while Blue BG 1 holds
    //    `(river_cell.0 + 1, river_cell.1)` (east bank). The bottom 2/3 of the shallow crossing
    //    extends just south of `river_cell` — BG 2's recessed west-bank Hold line MUST NOT cast a
    //    hostile shadow across the shallow crossing, and ALL BG 1 Lights + Heavies must cross!
    let east_cell = (river_cell.0 + 1, river_cell.1);
    blue_bgs
        .blue_groups
        .push(BattleGroup::new(1, Faction::Blue));
    assert!(blue_bgs.set_group_hold_line(Faction::Blue, 1, vec![east_cell], Some(blue_hub), &cfg));
    let hold_front: FactionHoldFront = blue_bgs
        .build_faction_hold_front(Faction::Blue, Some(red_hub), Vec2::X, &cfg)
        .expect("faction hold front");

    for gy in ford_gy_min..=ford_gy_top {
        for gx in river_gx_min..=river_gx_max {
            let p = Vec2::new((gx as f32 + 0.5) * g, (gy as f32 + 0.5) * g);
            assert!(
                !hold_front.is_beyond(p),
                "Recessed west-bank BG 2 Hold line must NOT mark shallow crossing tile ({gx},{gy}) at {p:?} hostile when BG 1 holds east bank!"
            );
        }
    }

    // Simulate 8 Blue BG 1 Lights + 2 Heavies starting SW of the crossing and verify ALL cross
    // cleanly onto the east bank (`x >= river_east_edge_x + 40.0`) without stalling or bouncing!
    let east_center = sector_cell_center(east_cell, &cfg);
    let mut units: Vec<(Vec2, f32, f32, NavPath)> = Vec::new();
    for i in 0..8 {
        let start = Vec2::new(
            river_west_edge_x - 110.0 - (i % 4) as f32 * 30.0,
            bot_edge_y - 90.0 + (i / 4) as f32 * 30.0,
        );
        units.push((
            start,
            light_r,
            cfg.drones.light_combat.speed,
            NavPath::default(),
        ));
    }
    for i in 0..2 {
        let start = Vec2::new(
            river_west_edge_x - 55.0,
            bot_edge_y - 40.0 + i as f32 * 38.0,
        );
        units.push((
            start,
            heavy_r,
            cfg.drones.heavy_combat.speed,
            NavPath::default(),
        ));
    }

    let is_forb = |p: Vec2| hold_front.is_beyond(p);
    let dt = 1.0 / 20.0;
    for _ in 0..(20 * 20) {
        for (idx, (pos, r, speed, path)) in units.iter_mut().enumerate() {
            let goal = east_center + Vec2::new(0.0, (idx as f32 - 4.5) * 28.0);
            if pos.distance(goal) <= 20.0 {
                continue;
            }
            let (next, _) = steer_with_nav_weighted(
                &nav,
                path,
                *pos,
                goal,
                *speed,
                dt,
                &cfg,
                *r,
                42,
                &is_forb,
                &|cur, nxt| hold_front.allows_retreat_step(cur, nxt, is_forb(cur)),
                &|p| {
                    if p.distance_squared(goal) <= 85.0 * 85.0 {
                        0
                    } else if hold_front.is_in_frontline_transit_band(p, 72.0) {
                        30
                    } else {
                        0
                    }
                },
            );
            assert!(
                !nav.is_water_at(next),
                "Unit {idx} stepped into water at {next:?}"
            );
            *pos = next;
        }
    }

    let crossed_count = units
        .iter()
        .filter(|(p, ..)| p.x >= river_east_edge_x + 40.0)
        .count();
    assert_eq!(
        crossed_count,
        units.len(),
        "All BG 1 Lights and Heavies must cross the shallow ford onto the east bank without jamming (crossed {crossed_count}/{}, positions={:?})",
        units.len(),
        units.iter().map(|(p, ..)| *p).collect::<Vec<_>>()
    );

    // 3. Reproduce the exact subsequent screenshot: Blue BG 1 Lights standing right on the WEST
    //    riverbank (directly across from the yellow Hold line, `~380u` away in the SAME chunk!)
    //    while the entire east bank + shallow crossing is Red territory (`+90` soft cost) AND
    //    BG 2's cyan Hold line applies `+30` transit-band penalty along the west bank.
    //    Soft penalties MUST NOT starve A*'s expansion budget and trap Lights staring into water!
    let mut bank_lights: Vec<(Vec2, Vec2, NavPath)> = (0..6)
        .map(|i| {
            let y = rc.y - 40.0 + i as f32 * 36.0;
            let start = Vec2::new(river_west_edge_x - 24.0, y);
            let goal = Vec2::new(east_center.x, y);
            (start, goal, NavPath::default())
        })
        .collect();
    for _ in 0..(20 * 18) {
        for (pos, goal, path) in &mut bank_lights {
            if pos.distance(*goal) <= 24.0 {
                continue;
            }
            let (next, _) = steer_with_nav_weighted(
                &nav,
                path,
                *pos,
                *goal,
                cfg.drones.light_combat.speed,
                dt,
                &cfg,
                light_r,
                99,
                &is_forb,
                &|cur, nxt| hold_front.allows_retreat_step(cur, nxt, is_forb(cur)),
                &|p| {
                    if p.distance_squared(*goal) <= 90.0 * 90.0 {
                        return 0;
                    }
                    // Heavy enemy-territory cost (+90) covering the shallow crossing & east bank,
                    // plus +30 BG 2 frontline transit band along the west bank!
                    let mut c = if p.x >= river_west_edge_x - 10.0 {
                        90
                    } else {
                        0
                    };
                    if hold_front.is_in_frontline_transit_band(p, 72.0) {
                        c += 30;
                    }
                    c
                },
            );
            assert!(!nav.is_water_at(next));
            *pos = next;
        }
    }
    let bank_crossed = bank_lights
        .iter()
        .filter(|(p, ..)| p.x >= river_east_edge_x + 40.0)
        .count();
    assert_eq!(
        bank_crossed,
        bank_lights.len(),
        "Lights on the west riverbank facing an enemy-held east-bank Hold line must route south through the shallow crossing instead of camping against deep water (crossed {bank_crossed}/{}, positions={:?})",
        bank_lights.len(),
        bank_lights.iter().map(|(p, ..)| *p).collect::<Vec<_>>()
    );
}

#[test]
fn seed_1473249534_bg1_lights_and_heavies_cross_southern_ford_with_bg2_holding_west_bank() {
    use sim::battle_groups::{
        BattleGroup, BattleGroupMember, BattleGroupsState, sector_cell_center, sector_cell_for_pos,
    };
    use sim::config::EnemyAiMode;
    use sim::core::SimRng;
    use sim::map::spawn_drone;
    use sim::nav::NavGrid;
    use sim::types::{CombatUnit, Drone, DroneKind, Faction, WaterTile};

    let mut app = common::build_sim_app_with_step(50);
    app.insert_resource(SimRng::from_seed(1473249534));
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.map.rivers_enabled = true;
        cfg.map.cliffs_enabled = false;
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
        // Raise combat cap so all 36 spawned Blue combat units stay active (no OverCapDisabled)
        cfg.drone_caps.hub_combat = 80;
    }
    app.update();
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let sx = sim::map::effective_start_x_offset(&cfg);
    let blue_hub = Vec2::new(-sx, 0.0);

    // Find the southern shallow crossing of the dividing river on seed 1473249534
    let mut southern_ford_pts: Vec<Vec2> = app
        .world_mut()
        .query::<(&Transform, &WaterTile)>()
        .iter(app.world())
        .filter(|(tf, wt)| wt.is_shallow_crossing && tf.translation.y < 0.0)
        .map(|(tf, _)| tf.translation.truncate())
        .collect();
    southern_ford_pts.sort_by(|a, b| a.y.total_cmp(&b.y));
    assert!(
        !southern_ford_pts.is_empty(),
        "Seed 1473249534 should have a southern shallow crossing"
    );
    let ford_top = *southern_ford_pts.last().unwrap();
    let ford_mid = southern_ford_pts[southern_ford_pts.len() / 2];

    // Place Blue BG 2 in the west-bank sector containing the top of the southern ford (cyan box)
    // and Blue BG 1 in the adjacent east-bank sector (yellow box) — exact layout of Photos 2–4!
    let cyan_cell = sector_cell_for_pos(ford_top + Vec2::new(-40.0, 80.0), &cfg);
    let yellow_cell = (cyan_cell.0 + 1, cyan_cell.1);
    let cyan_center = sector_cell_center(cyan_cell, &cfg);
    let yellow_center = sector_cell_center(yellow_cell, &cfg);

    {
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        bgs.blue_groups.clear();
        bgs.blue_groups.push(BattleGroup::new(1, Faction::Blue));
        bgs.blue_groups.push(BattleGroup::new(2, Faction::Blue));
        assert!(bgs.set_group_hold_line(Faction::Blue, 2, vec![cyan_cell], Some(blue_hub), &cfg));
        assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![yellow_cell], Some(blue_hub), &cfg));
    }

    // Clear any existing combat units and spawn BG 2 (12 Lights + 4 Heavies holding cyan_cell)
    // + BG 1 (13 Lights + 5 Heavies + 2 Artillery starting west of the river, ordered to yellow_cell)
    let mut bg1_entities: Vec<(Entity, DroneKind)> = Vec::new();
    {
        let mut commands = app.world_mut().commands();
        for i in 0..12 {
            let p = cyan_center + Vec2::new(-40.0, -140.0 + i as f32 * 26.0);
            let e = spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::LightCombat,
                p,
            );
            commands.entity(e).insert(BattleGroupMember { group_id: 2 });
        }
        for i in 0..4 {
            let p = cyan_center + Vec2::new(-110.0, -90.0 + i as f32 * 60.0);
            let e = spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::HeavyCombat,
                p,
            );
            commands.entity(e).insert(BattleGroupMember { group_id: 2 });
        }
        for i in 0..13 {
            let p = Vec2::new(
                cyan_center.x - 10.0 - (i % 4) as f32 * 28.0,
                cyan_center.y - 110.0 + (i / 4) as f32 * 36.0,
            );
            let e = spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::LightCombat,
                p,
            );
            commands.entity(e).insert(BattleGroupMember { group_id: 1 });
            bg1_entities.push((e, DroneKind::LightCombat));
        }
        for i in 0..5 {
            let p = Vec2::new(
                ford_mid.x - 90.0 - (i % 2) as f32 * 40.0,
                ford_mid.y - 40.0 + (i / 2) as f32 * 42.0,
            );
            let e = spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::HeavyCombat,
                p,
            );
            commands.entity(e).insert(BattleGroupMember { group_id: 1 });
            bg1_entities.push((e, DroneKind::HeavyCombat));
        }
        for i in 0..2 {
            let p = Vec2::new(ford_mid.x - 150.0, ford_mid.y - 20.0 + i as f32 * 45.0);
            let e = spawn_drone(&mut commands, &cfg, Faction::Blue, DroneKind::Artillery, p);
            commands.entity(e).insert(BattleGroupMember { group_id: 1 });
            bg1_entities.push((e, DroneKind::Artillery));
        }
    }
    app.update();
    // Arm all combat units and give them UnlimitedSupplies so they focus purely on crossing & forming up
    let all_combat: Vec<Entity> = app
        .world_mut()
        .query_filtered::<Entity, With<CombatUnit>>()
        .iter(app.world())
        .collect();
    for e in all_combat {
        app.world_mut()
            .entity_mut(e)
            .insert(sim::types::UnlimitedSupplies);
        if let Some(mut cu) = app.world_mut().entity_mut(e).get_mut::<CombatUnit>() {
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
        }
    }

    // Run 85 seconds of full headless sim (1700 ticks @ 50ms; scaled for 25% river-ford speed and 769u sectors)
    for _ in 0..1700 {
        app.update();
    }

    let nav = app.world().resource::<NavGrid>();
    let mut lights_in_yellow = 0usize;
    let mut heavies_in_yellow = 0usize;
    let mut artys_in_yellow = 0usize;
    let mut stuck_details = Vec::new();
    for (e, kind) in &bg1_entities {
        let pos = app
            .world()
            .get::<Transform>(*e)
            .unwrap()
            .translation
            .truncate();
        let cu = app.world().get::<CombatUnit>(*e).unwrap();
        let np = app.world().get::<sim::nav::NavPath>(*e).unwrap();
        let sector_w = sim::battle_groups::sector_cell_size(&cfg).x;
        let in_east = pos.x >= yellow_center.x - sector_w * 0.48;
        if in_east {
            match kind {
                DroneKind::LightCombat => lights_in_yellow += 1,
                DroneKind::HeavyCombat => heavies_in_yellow += 1,
                DroneKind::Artillery => artys_in_yellow += 1,
                _ => {}
            }
        } else {
            stuck_details.push(format!(
                "{kind:?} pos=({:.0},{:.0}) tgt={:?} unreach={} wps={} portals={} on_fl={} water={}",
                pos.x,
                pos.y,
                cu.move_target.map(|t| (t.x.round() as i32, t.y.round() as i32)),
                np.unreachable,
                np.waypoints.len(),
                np.macro_portals.len(),
                cu.on_frontline,
                nav.is_water_at(pos),
            ));
        }
    }
    let _ = app.world_mut().query::<&Drone>();
    assert!(
        lights_in_yellow == 13 && heavies_in_yellow == 5 && artys_in_yellow == 2,
        "Seed 1473249534: ALL BG 1 units must cross the southern ford into yellow_cell {yellow_cell:?} (cyan={cyan_cell:?}, ford_mid={ford_mid:?}): got L={lights_in_yellow}/13 H={heavies_in_yellow}/5 A={artys_in_yellow}/2; stuck={stuck_details:#?}"
    );
}
