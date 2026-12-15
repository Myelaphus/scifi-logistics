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
