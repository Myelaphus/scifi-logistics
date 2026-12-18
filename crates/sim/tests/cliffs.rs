mod common;

use bevy::prelude::*;
use sim::battle_groups::{
    BattleGroup, BattleGroupsState, is_sector_known_majority_lake, is_sector_majority_lake,
    resolve_effective_spans, sector_cell_center, sector_cell_for_pos,
};
use sim::cliffs::{CliffTileKind, TerrainElevation};
use sim::config::GameConfig;
use sim::core::SimRng;
use sim::flight::dispatch_surveillance_mission;
use sim::fog::{FogCellState, FogOfWar};
use sim::map::{build_grid_to_world, effective_start_x_offset, spawn_drone, world_to_build_grid};
use sim::nav::{FactionNavGrids, NavGrid, NavPath, steer_with_nav};
use sim::types::*;

#[test]
fn procedural_cliffs_are_deterministic_keep_hubs_clear_and_preserve_heavy_reachability() {
    let run_seed = |seed: u64| -> (TerrainElevation, bool) {
        let mut app = common::build_sim_app_with_step(50);
        {
            let mut cfg = app.world_mut().resource_mut::<GameConfig>();
            cfg.map.cliffs_enabled = true;
            cfg.map.cliff_spawn_chance = 1.0;
            cfg.map.rivers_enabled = true;
            cfg.map.river_spawn_chance = 1.0;
        }
        app.insert_resource(SimRng::from_seed(seed));
        app.update();
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let terrain = app.world().resource::<TerrainElevation>().clone();
        let sx = effective_start_x_offset(&cfg);
        let blue_hub = Vec2::new(-sx, 0.0);
        let red_hub = Vec2::new(sx, 0.0);

        // Both Hubs and a wide base-building radius (`cliff_min_hub_dist`) must remain flat lowland
        assert_eq!(
            terrain.elevation_at_pos(blue_hub),
            0,
            "Seed {seed}: Blue Hub must sit on flat lowland"
        );
        assert_eq!(
            terrain.elevation_at_pos(red_hub),
            0,
            "Seed {seed}: Red Hub must sit on flat lowland"
        );
        assert!(!terrain.overlaps_cliff_or_ramp_footprint(blue_hub, hub_half_extents(&cfg)));
        assert!(!terrain.overlaps_cliff_or_ramp_footprint(red_hub, hub_half_extents(&cfg)));
        for &(gx, gy) in &terrain.cliff_cells {
            let p = build_grid_to_world(gx, gy, &cfg);
            assert!(
                p.distance(blue_hub) >= cfg.map.cliff_min_hub_dist - 1.0
                    && p.distance(red_hub) >= cfg.map.cliff_min_hub_dist - 1.0,
                "Seed {seed}: CliffFace at {p:?} spawned too close to a Hub (min_dist={})",
                cfg.map.cliff_min_hub_dist
            );
        }

        // Plateaus, impassable CliffFace rims, and passable Ramps must all generate
        assert!(
            !terrain.cliff_cells.is_empty(),
            "Seed {seed}: Expected procedural cliff faces to spawn"
        );
        assert!(
            !terrain.ramp_cells.is_empty(),
            "Seed {seed}: Expected passable ramps to be carved into plateau rims"
        );

        // No resource deposit, scrap heap, forest, or oil well should sit on a CliffFace or Ramp
        for tf in app
            .world_mut()
            .query_filtered::<&Transform, Or<(
                With<OreDeposit>,
                With<ScrapHeap>,
                With<ForestTile>,
                With<OilWell>,
            )>>()
            .iter(app.world())
        {
            let cell = world_to_build_grid(tf.translation.truncate(), &cfg);
            assert_eq!(
                terrain.kind_at_cell(cell.0, cell.1),
                CliffTileKind::Flat,
                "Seed {seed}: Resource node at {cell:?} must not spawn on a CliffFace or Ramp"
            );
        }

        // Rivers/water must sit at canyon floor (elevation == 0)
        for wt in app.world_mut().query::<&WaterTile>().iter(app.world()) {
            assert_eq!(
                terrain.elevation_at_cell(wt.cell.0, wt.cell.1),
                0,
                "Seed {seed}: Water tile {:?} must sit at canyon floor elevation 0",
                wt.cell
            );
            assert!(!terrain.is_cliff_cell(wt.cell.0, wt.cell.1));
        }

        // Blue Hub <-> Red Hub must remain HeavyCombat-navigable across combined rivers + cliffs
        let nav = app.world().resource::<NavGrid>();
        let b_start = Vec2::new(-sx + 160.0, 0.0);
        let r_goal = Vec2::new(sx - 160.0, 0.0);
        let route = nav.find_path(b_start, r_goal, cfg.drones.heavy_combat.body_radius);
        let reachable = !route.is_empty() && route.back().unwrap().distance(r_goal) <= 120.0;
        (terrain, reachable)
    };

    for seed in [7u64, 19, 42, 101, 2025, 9999] {
        let (t1, ok) = run_seed(seed);
        assert!(
            ok,
            "Seed {seed}: Blue and Red Hubs must remain Heavy-navigable across cliffs + rivers"
        );
        if seed == 42 {
            let (t2, _) = run_seed(seed);
            assert_eq!(t1.elevation, t2.elevation);
            assert_eq!(t1.kind, t2.kind);
            assert_eq!(t1.downhill_mask, t2.downhill_mask);
            assert_eq!(t1.cliff_cells, t2.cliff_cells);
            assert_eq!(t1.ramp_cells, t2.ramp_cells);
        }
    }
}

#[test]
fn cliffs_block_ground_route_through_ramps_allow_aerial_and_open_dynamically() {
    let mut app = common::build_sim_app_with_step(50);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.map.cliffs_enabled = false;
        cfg.map.rivers_enabled = false;
    }
    app.update();
    common::clear_procedural_terrain_near(&mut app, Vec2::ZERO, 1600.0);
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let light_r = cfg.drones.light_combat.body_radius;

    // Build a synthetic plateau for gx >= 0 with a vertical CliffFace wall along gx == 0,
    // spanning gy in -16..=16, and a 3-tile passable Ramp at gy in 6..=8.
    {
        let mut terrain = app.world_mut().resource_mut::<TerrainElevation>();
        *terrain = TerrainElevation::empty_for_config(&cfg);
        for gy in -16..=16 {
            for gx in 0..=16 {
                if let Some(idx) = terrain.cell_index(gx, gy) {
                    terrain.elevation[idx] = 1;
                    if gx == 0 || gy == -16 || gy == 16 || gx == 16 {
                        terrain.kind[idx] = CliffTileKind::CliffFace;
                    }
                }
            }
        }
        for gy in 6..=8 {
            if let Some(idx) = terrain.cell_index(0, gy) {
                terrain.kind[idx] = CliffTileKind::Ramp;
            }
        }
        terrain.rebuild_caches();
    }
    app.update();
    app.update();

    let west_pos = build_grid_to_world(-4, 0, &cfg);
    let east_plateau_pos = build_grid_to_world(4, 0, &cfg);
    let cliff_pos = build_grid_to_world(0, 0, &cfg);
    let ramp_pos = build_grid_to_world(0, 7, &cfg);

    // 1. Placement rules: flat plateau top is buildable; CliffFace blocks everything;
    //    Ramp blocks bulky buildings but NOT 1x1 infrastructure (`overlaps_cliff_footprint`).
    {
        let terrain = app.world().resource::<TerrainElevation>();
        let factory_half = BuildingKind::Factory.half_extents(&cfg);
        let pipe_half = BuildingKind::Pipe.half_extents(&cfg);
        assert!(!terrain.overlaps_cliff_or_ramp_footprint(east_plateau_pos, factory_half));
        assert!(terrain.overlaps_cliff_footprint(cliff_pos, pipe_half));
        assert!(terrain.overlaps_cliff_or_ramp_footprint(cliff_pos, factory_half));
        assert!(!terrain.overlaps_cliff_footprint(ramp_pos, pipe_half));
        assert!(terrain.overlaps_cliff_or_ramp_footprint(ramp_pos, factory_half));
    }

    // 2. Ground pathfinding routes cleanly UP through the carved Ramp at gy=6..=8 and NEVER crosses CliffFace
    {
        let nav = app.world().resource::<NavGrid>();
        assert!(nav.is_cliff_cell(0, 0));
        assert!(!nav.is_cliff_cell(0, 7));
        assert!(!nav.line_of_sight_clear(west_pos, east_plateau_pos, light_r));

        let path = nav.find_path(west_pos, east_plateau_pos, light_r);
        assert!(!path.is_empty());
        assert!(
            path.back().unwrap().distance(east_plateau_pos) <= 45.0,
            "Ground unit must reach the plateau interior via the carved ramp"
        );
        let mut used_ramp_band = false;
        for &wp in &path {
            assert!(
                !nav.is_cliff_at(wp),
                "Ground path waypoint {wp:?} must never enter a CliffFace tile"
            );
            if wp.x.abs() <= 60.0 && wp.y >= 200.0 && wp.y <= 380.0 {
                used_ramp_band = true;
            }
        }
        assert!(
            used_ramp_band,
            "Ground path must detour north through the carved ramp at y≈280 (wps={path:?})"
        );
    }

    // 3. Collision pushout ejects any ground unit placed directly onto a CliffFace tile,
    //    while an airborne Surveillance drone flies straight across the cliff undisturbed.
    let ground_unit;
    let aerial_unit;
    {
        let mut commands = app.world_mut().commands();
        ground_unit = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            cliff_pos,
        );
        aerial_unit = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Surveillance,
            west_pos,
        );
    }
    app.update();
    {
        let world = app.world_mut();
        let health = world.entity(aerial_unit).get::<Health>().unwrap().clone();
        let power = world.entity(aerial_unit).get::<Power>().unwrap().clone();
        let mut flight = world
            .entity(aerial_unit)
            .get::<AerialFlight>()
            .unwrap()
            .clone();
        let mut task = world
            .entity(aerial_unit)
            .get::<AerialTask>()
            .unwrap()
            .clone();
        let ok = dispatch_surveillance_mission(
            DroneKind::Surveillance,
            west_pos,
            west_pos,
            east_plateau_pos,
            &health,
            Some(&power),
            false,
            &mut flight,
            &mut task,
            &cfg,
        );
        assert!(ok, "Surveillance mission over cliff must be accepted");
        *world
            .entity_mut(aerial_unit)
            .get_mut::<AerialFlight>()
            .unwrap() = flight;
        *world
            .entity_mut(aerial_unit)
            .get_mut::<AerialTask>()
            .unwrap() = task;
    }
    for _ in 0..4 {
        app.update();
    }
    let ejected = app
        .world()
        .get::<Transform>(ground_unit)
        .unwrap()
        .translation
        .truncate();
    assert!(
        !app.world().resource::<NavGrid>().is_cliff_at(ejected),
        "Collision resolution must push ground unit out of CliffFace tile (pos={ejected:?})"
    );
    // Advance airborne Surveillance drone straight over x=0 cliff wall (y=0)
    for _ in 0..80 {
        app.update();
    }
    let aerial_pos = app
        .world()
        .get::<Transform>(aerial_unit)
        .unwrap()
        .translation
        .truncate();
    assert!(
        aerial_pos.x > 40.0,
        "Airborne Surveillance drone must fly straight over the CliffFace wall (pos={aerial_pos:?})"
    );

    // 4. Dynamic cliff opening (`open_cliff_cell`) immediately opens a straight ground corridor at y=0
    {
        let mut terrain = app.world_mut().resource_mut::<TerrainElevation>();
        assert!(terrain.open_cliff_cell(0, -1));
        assert!(terrain.open_cliff_cell(0, 0));
        assert!(terrain.open_cliff_cell(0, 1));
    }
    app.update();
    app.update();
    {
        let nav = app.world().resource::<NavGrid>();
        assert!(!nav.is_cliff_cell(0, 0));
        assert!(
            nav.line_of_sight_clear(west_pos, east_plateau_pos, light_r),
            "Opening CliffFace cells must incrementally update NavGrid for direct ground passage"
        );
        let mut nav_path = NavPath::default();
        let (next, _) = steer_with_nav(
            nav,
            &mut nav_path,
            west_pos,
            east_plateau_pos,
            200.0,
            0.05,
            &cfg,
            light_r,
        );
        assert!(
            next.x > west_pos.x && next.y.abs() < 40.0,
            "Ground steering must immediately take the newly blasted cliff gap (next={next:?})"
        );
    }
}

#[test]
fn cliff_barriers_keep_bg_formation_on_near_side_and_mark_majority_cliff_sectors_invalid() {
    let mut app = common::build_sim_app_with_step(50);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.map.cliffs_enabled = false;
        cfg.map.rivers_enabled = false;
    }
    app.update();
    common::clear_procedural_terrain_near(&mut app, Vec2::ZERO, 2000.0);
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let light_r = cfg.drones.light_combat.body_radius;

    // Stamp a majority-cliff sector around (11, 5) AND a long vertical cliff wall splitting (10, 5)
    let heavy_sector = (11usize, 5usize);
    let heavy_center = sector_cell_center(heavy_sector, &cfg);
    let split_sector = (10usize, 5usize);
    let split_center = sector_cell_center(split_sector, &cfg);
    let wall_gx = world_to_build_grid(split_center, &cfg).0;
    let hc_cell = world_to_build_grid(heavy_center, &cfg);

    {
        let mut terrain = app.world_mut().resource_mut::<TerrainElevation>();
        *terrain = TerrainElevation::empty_for_config(&cfg);
        // Fill >70% of `heavy_sector` with CliffFace tiles (scaled to current sector size)
        let sz = sim::battle_groups::sector_cell_size(&cfg);
        let half_x = ((sz.x * 0.44) / cfg.map.build_grid_size).ceil() as i32;
        let half_y = ((sz.y * 0.44) / cfg.map.build_grid_size).ceil() as i32;
        for dy in -half_y..=half_y {
            for dx in -half_x..=half_x {
                if let Some(idx) = terrain.cell_index(hc_cell.0 + dx, hc_cell.1 + dy) {
                    terrain.elevation[idx] = 1;
                    terrain.kind[idx] = CliffTileKind::CliffFace;
                }
            }
        }
        // Long vertical cliff wall running north-south straight through `split_sector`
        let split_gy = world_to_build_grid(split_center, &cfg).1;
        for gy in (split_gy - 25)..=(split_gy + 25) {
            if let Some(idx) = terrain.cell_index(wall_gx, gy) {
                terrain.elevation[idx] = 1;
                terrain.kind[idx] = CliffTileKind::CliffFace;
            }
        }
        terrain.rebuild_caches();
    }
    app.update();
    app.update();

    let nav = app.world().resource::<NavGrid>();
    let fog = app.world().resource::<FogOfWar>();

    // 1. Majority-cliff sector is invalid globally, and stays hidden until revealed in FogOfWar
    assert!(
        is_sector_majority_lake(heavy_sector, nav, &cfg),
        "Sector covered >50% by cliff faces must be flagged invalid"
    );
    assert!(
        !is_sector_known_majority_lake(heavy_sector, Faction::Blue, nav, fog, &cfg),
        "Unexplored majority-cliff sector must not leak fog information"
    );

    // 2. An E/W Hold line drawn across the vertical cliff wall in `split_sector` must NOT split
    //    across both sides of the cliff — it must keep only the near/west side relative to Blue Hub.
    let blue_hub = Vec2::new(-effective_start_x_offset(&cfg), 0.0);
    let mut bgs = BattleGroupsState::new();
    bgs.blue_groups.push(BattleGroup::new(1, Faction::Blue));
    assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![split_sector], Some(blue_hub), &cfg));
    bgs.set_group_hold_orientation(
        Faction::Blue,
        1,
        sim::battle_groups::SectorLineOrientation::EastWest,
    );
    let res = bgs
        .resolve_group_line(Faction::Blue, 1, false, None, Vec2::X, &cfg)
        .expect("E/W Hold line should resolve");
    let wall_x = build_grid_to_world(wall_gx, 0, &cfg).x;
    let approach_west = Vec2::new(wall_x - 300.0, split_center.y);
    let (spans, _) = resolve_effective_spans(
        &res.points,
        &res,
        &[sector_cell_for_pos(split_center, &cfg)],
        Some(approach_west),
        nav,
        light_r,
        &|_| false,
        24.0,
        &cfg,
    );
    assert!(!spans.is_empty());
    for span in &spans {
        for &pt in &span.points {
            assert!(
                pt.x < wall_x,
                "Hold formation must stay on the near (west) side of the dividing cliff wall (pt={pt:?}, wall_x={wall_x})"
            );
        }
    }
}

#[test]
fn fog_aware_faction_nav_ignores_unexplored_cliffs_until_discovered_and_isolates_factions() {
    let mut app = common::build_sim_app_with_step(50);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.map.cliffs_enabled = false;
        cfg.map.rivers_enabled = false;
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
    }
    app.update();
    common::clear_procedural_terrain_near(&mut app, Vec2::ZERO, 2400.0);
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let light_r = cfg.drones.light_combat.body_radius;

    // Build a long vertical cliff barrier at gx == 0 (x = 20) from gy = -18..=18 with a
    // 3-tile Ramp far to the north at gy = 10..=12 (y ≈ 440). Both Blue Hub (-3880, 0) and
    // Red Hub (+3880, 0) are thousands of units away so this cliff starts completely unexplored!
    {
        let mut terrain = app.world_mut().resource_mut::<TerrainElevation>();
        *terrain = TerrainElevation::empty_for_config(&cfg);
        for gy in -18..=18 {
            for gx in 0..=18 {
                if let Some(idx) = terrain.cell_index(gx, gy) {
                    terrain.elevation[idx] = 1;
                    if gx == 0 || gy == -18 || gy == 18 || gx == 18 {
                        terrain.kind[idx] = CliffTileKind::CliffFace;
                    }
                }
            }
        }
        for gy in 10..=12 {
            if let Some(idx) = terrain.cell_index(0, gy) {
                terrain.kind[idx] = CliffTileKind::Ramp;
            }
        }
        terrain.rebuild_caches();
    }
    app.update();
    app.update();

    let start = Vec2::new(-900.0, 20.0);
    let goal = Vec2::new(300.0, 20.0);
    let cliff_mid = build_grid_to_world(0, 0, &cfg);

    // 1. Physical NavGrid knows about the cliff, but Blue & Red FactionNavGrids do NOT yet!
    {
        let fog = app.world().resource::<FogOfWar>();
        let global_nav = app.world().resource::<NavGrid>();
        let faction_nav = app.world().resource::<FactionNavGrids>();
        assert_eq!(
            fog.state_at(Faction::Blue, cliff_mid),
            FogCellState::Unexplored
        );
        assert!(global_nav.is_cliff_cell(0, 0));
        assert!(
            !faction_nav.blue.is_cliff_cell(0, 0),
            "Unexplored cliff must NOT be stamped into Blue's fog-aware NavGrid"
        );
        assert!(
            !faction_nav.red.is_cliff_cell(0, 0),
            "Unexplored cliff must NOT be stamped into Red's fog-aware NavGrid"
        );

        // Straight-line LOS & path across unexplored fog must NOT see the hidden cliff or detour
        // north toward the hidden ramp at y≈440!
        assert!(
            !global_nav.line_of_sight_clear(start, goal, light_r),
            "Physical NavGrid must see the hidden cliff blocking direct LOS"
        );
        assert!(
            faction_nav.blue.line_of_sight_clear(start, goal, light_r),
            "Blue's fog-aware NavGrid must treat unexplored fog as passable (clear direct LOS)"
        );
        let blind_path = faction_nav.blue.find_path(start, goal, light_r);
        let max_y = blind_path.iter().map(|p| p.y.abs()).fold(0.0_f32, f32::max);
        assert!(
            max_y < 200.0,
            "Blue pathfinding must go straight through unexplored fog instead of curving north to the hidden ramp at y≈440 (max_y={max_y:.1}, path={blind_path:?})"
        );
    }

    // 2. Toggling debug_reveal_all (pressing F) must NOT leak unexplored cliffs into Blue's NavGrid!
    {
        let mut fog = app.world_mut().resource_mut::<FogOfWar>();
        fog.debug_reveal_all = true;
        fog.timer = 999.0;
    }
    app.update();
    app.update();
    assert!(
        !app.world()
            .resource::<FactionNavGrids>()
            .blue
            .is_cliff_cell(0, 0),
        "Toggling debug_reveal_all must not pollute Blue's fog-aware NavGrid"
    );
    app.world_mut().resource_mut::<FogOfWar>().debug_reveal_all = false;

    // 3. Faction isolation: a Red scout discovering the cliff updates ONLY Red's NavGrid, NOT Blue's!
    {
        let mut commands = app.world_mut().commands();
        spawn_drone(
            &mut commands,
            &cfg,
            Faction::Red,
            DroneKind::LightCombat,
            Vec2::new(140.0, 20.0),
        );
    }
    app.world_mut().resource_mut::<FogOfWar>().timer = 999.0;
    app.update();
    app.update();
    {
        let faction_nav = app.world().resource::<FactionNavGrids>();
        assert!(
            faction_nav.red.is_cliff_cell(0, 0),
            "Red scout revealing the cliff must stamp it into Red's NavGrid"
        );
        assert!(
            !faction_nav.blue.is_cliff_cell(0, 0),
            "Red revealing the cliff must NOT leak into Blue's NavGrid"
        );
    }

    // 4. Now a Blue scout approaches and uncovers the cliff wall -> Blue's NavGrid incrementally
    //    stamps the discovered cliff tiles, bumps its version, and replans around the discovered barrier!
    let blue_ver_before = app.world().resource::<FactionNavGrids>().blue.version;
    {
        let mut commands = app.world_mut().commands();
        spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            Vec2::new(-140.0, 20.0),
        );
    }
    app.world_mut().resource_mut::<FogOfWar>().timer = 999.0;
    app.update();
    app.update();
    {
        let faction_nav = app.world().resource::<FactionNavGrids>();
        assert!(
            faction_nav.blue.is_cliff_cell(0, 0),
            "Once Blue reveals the cliff, it must be stamped into Blue's NavGrid"
        );
        assert_ne!(
            faction_nav.blue.version, blue_ver_before,
            "Discovering new cliffs must increment Blue's NavGrid version so en-route units replan"
        );
        let replanned = faction_nav
            .blue
            .find_path(Vec2::new(-140.0, 20.0), goal, light_r);
        assert!(!replanned.is_empty());
        for &wp in &replanned {
            assert!(
                !faction_nav.blue.is_cliff_at(wp),
                "Replanned Blue path must route around the newly discovered cliff wall (wp={wp:?})"
            );
        }
    }
}

#[test]
fn hold_line_on_hostile_ramp_only_plateau_pulls_back_to_friendly_cliff_base_without_stalling() {
    use sim::battle_groups::BattleGroup;
    use sim::nav::steer_with_nav_budgeted;

    let mut app = common::build_sim_app_with_step(50);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.map.cliffs_enabled = false;
        cfg.map.rivers_enabled = false;
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
    }
    app.update();
    common::clear_procedural_terrain_near(&mut app, Vec2::new(-500.0, 0.0), 2000.0);
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let light_r = cfg.drones.light_combat.body_radius;
    let red_hub = Vec2::new(effective_start_x_offset(&cfg), 0.0);
    let blue_hub = Vec2::new(-effective_start_x_offset(&cfg), 0.0);

    // Replicate the Seed 1994499010 geometry centered on the chosen Hold sector centerline:
    // a plateau whose ONLY ramp is on the WEST (hostile) edge while the entire eastern face
    // is a solid cliff wall facing Red Hub.
    let (p_col, p_row) = sector_cell_for_pos(Vec2::new(-682.0, 0.0), &cfg);
    let hold_cells = vec![(p_col, p_row), (p_col, p_row + 1)];
    let sector_sz = sim::battle_groups::sector_cell_size(&cfg);
    let sector_cx = sim::battle_groups::sector_cell_center((p_col, p_row), &cfg).x;
    let cx_gx = (sector_cx / cfg.map.build_grid_size).round() as i32;
    let gx_west = cx_gx - 9;
    let gx_east = cx_gx + 10;
    let y_lo = sim::battle_groups::sector_cell_center((p_col, p_row), &cfg).y - sector_sz.y * 0.55;
    let y_hi =
        sim::battle_groups::sector_cell_center((p_col, p_row + 1), &cfg).y + sector_sz.y * 0.55;
    let gy_south = (y_lo / cfg.map.build_grid_size).floor() as i32;
    let gy_north = (y_hi / cfg.map.build_grid_size).ceil() as i32;
    {
        let mut terrain = app.world_mut().resource_mut::<TerrainElevation>();
        *terrain = TerrainElevation::empty_for_config(&cfg);
        for gy in gy_south..=gy_north {
            for gx in gx_west..=gx_east {
                if let Some(idx) = terrain.cell_index(gx, gy) {
                    terrain.elevation[idx] = 1;
                    if gx == gx_west || gx == gx_east || gy == gy_south || gy == gy_north {
                        terrain.kind[idx] = CliffTileKind::CliffFace;
                    }
                }
            }
        }
        for gy in -1..=1 {
            if let Some(idx) = terrain.cell_index(gx_west, gy) {
                terrain.kind[idx] = CliffTileKind::Ramp;
            }
        }
        terrain.rebuild_caches();
    }
    app.update();
    app.update();

    let mut bgs = BattleGroupsState::new();
    bgs.red_groups.push(BattleGroup::new(1, Faction::Red));
    assert!(bgs.set_group_hold_line(Faction::Red, 1, hold_cells.clone(), Some(red_hub), &cfg));
    let res = bgs
        .resolve_group_line(Faction::Red, 1, false, Some(blue_hub), -Vec2::X, &cfg)
        .expect("Red Hold line should resolve");
    let hf = bgs
        .build_faction_hold_front(Faction::Red, Some(blue_hub), -Vec2::X, &cfg)
        .expect("Red Hold front should build");

    let nav = app.world().resource::<NavGrid>();
    let east_cliff_x = build_grid_to_world(gx_east, 0, &cfg).x;
    let is_hostile = |p: Vec2| hf.is_beyond(p);

    // 1. `resolve_effective_spans` must detect that the plateau top is unreachable from Red Hub
    //    without crossing `is_hostile`, and pull the formation east past the cliff wall onto the
    //    reachable eastern lowland (x > east_cliff_x)!
    let (spans, used_pullback) = resolve_effective_spans(
        &res.points,
        &res,
        &hold_cells,
        Some(red_hub),
        nav,
        light_r,
        &is_hostile,
        24.0,
        &cfg,
    );
    assert!(
        used_pullback && !spans.is_empty(),
        "Hostile-ramp-only plateau Hold line must pull back onto reachable friendly cliff base"
    );
    let rep = spans[0].sample_at(spans[0].length * 0.5).0;
    assert!(
        rep.x > east_cliff_x,
        "Pulled-back Hold line must sit on the friendly (east) side of the cliff wall (rep={rep:?}, cliff_x={east_cliff_x})"
    );
    assert!(
        nav.friendly_path_distance(red_hub, rep, light_r, &is_hostile)
            .is_some(),
        "Pulled-back Hold line must be reachable from Red Hub without crossing HoldFront"
    );

    // 2. Verify that an unreachable NavPath stays cached and consumes 0 A* budget on subsequent
    //    ticks until goal, constraint_hash, or nav.version changes (preventing budget starvation).
    let mut blocked_path = NavPath::default();
    let plateau_top = Vec2::new(sector_cx, 20.0);
    let east_base = Vec2::new(east_cliff_x + 80.0, 20.0);
    let mut budget_first = 6_000usize;
    let _ = steer_with_nav_budgeted(
        nav,
        &mut blocked_path,
        east_base,
        plateau_top,
        120.0,
        0.1,
        &cfg,
        light_r,
        42,
        &is_hostile,
        &|_, _| false,
        &|_| 0,
        Some(&mut budget_first),
    );
    assert!(
        blocked_path.unreachable,
        "Plateau top with only hostile-side ramp must be marked unreachable under HoldFront"
    );
    // Simulate repath_timer expiring with no goal/constraint/nav change: must NOT burn A* budget!
    blocked_path.repath_timer = 0.0;
    let mut budget_second = 6_000usize;
    let (stay_pos, stay_dir) = steer_with_nav_budgeted(
        nav,
        &mut blocked_path,
        east_base,
        plateau_top,
        120.0,
        0.1,
        &cfg,
        light_r,
        42,
        &is_hostile,
        &|_, _| false,
        &|_| 0,
        Some(&mut budget_second),
    );
    assert_eq!(stay_pos, east_base);
    assert_eq!(stay_dir, Vec2::ZERO);
    assert_eq!(
        budget_second, 6_000,
        "Cached unreachable path must consume 0 A* budget until goal, constraint, or nav changes"
    );
}

#[test]
fn seed_1488508016_bg1_flexes_hold_line_around_cliff_and_all_lights_settle_without_oscillating() {
    let mut app = common::build_sim_app_with_step(50);
    app.insert_resource(SimRng::from_seed(1488508016));
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
        cfg.map.cliffs_enabled = true;
    }
    app.update();
    app.update();
    {
        let mut fog = app.world_mut().resource_mut::<FogOfWar>();
        fog.blue.fill(FogCellState::Visible);
        fog.blue_explored_version += 1;
    }
    app.world_mut().resource_mut::<NavGrid>().refresh_timer = 999.0;
    for _ in 0..6 {
        app.update();
    }

    let cfg = app.world().resource::<GameConfig>().clone();
    let blue_hub = Vec2::new(-effective_start_x_offset(&cfg), 0.0);
    let hold_cells = vec![(5usize, 7usize), (5usize, 8usize)];

    // Spawn BG 1 (C:1, L:14, H:4, A:2) starting west of the (5,7)-(5,8) diagonal cliff ridge
    let start_c = sector_cell_center((4, 7), &cfg);
    let mut bg1_lights = Vec::new();
    {
        let mut commands = app.world_mut().commands();
        spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Commander,
            start_c + Vec2::new(100.0, 0.0),
        );
        for i in 0..14 {
            let p = start_c + Vec2::new(160.0 + (i % 2) as f32 * 30.0, -250.0 + i as f32 * 55.0);
            let e = spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::LightCombat,
                p,
            );
            bg1_lights.push(e);
        }
        for i in 0..4 {
            let p = start_c + Vec2::new(60.0, -120.0 + i as f32 * 80.0);
            spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::HeavyCombat,
                p,
            );
        }
        for i in 0..2 {
            let p = start_c + Vec2::new(0.0, -60.0 + i as f32 * 120.0);
            spawn_drone(&mut commands, &cfg, Faction::Blue, DroneKind::Artillery, p);
        }
    }
    app.world_mut().flush();
    let all_combat: Vec<Entity> = app
        .world_mut()
        .query_filtered::<Entity, With<CombatUnit>>()
        .iter(app.world())
        .collect();
    for e in all_combat {
        app.world_mut().entity_mut(e).insert((
            sim::types::UnlimitedSupplies,
            sim::battle_groups::BattleGroupMember { group_id: 1 },
        ));
        if let Some(mut cu) = app.world_mut().entity_mut(e).get_mut::<CombatUnit>() {
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            cu.joined_bg_formation = true;
        }
    }
    {
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        bgs.blue_groups.clear();
        let mut g1 = BattleGroup::new(1, Faction::Blue);
        g1.had_commander = true;
        bgs.blue_groups.push(g1);
        assert!(bgs.set_group_hold_line(
            Faction::Blue,
            1,
            hold_cells.clone(),
            Some(blue_hub),
            &cfg
        ));
        // Add an adjacent BG 2 directly south in (5, 6) to verify seamless connected endpoints
        let mut g2 = BattleGroup::new(2, Faction::Blue);
        g2.had_commander = true;
        bgs.blue_groups.push(g2);
        assert!(bgs.set_group_hold_line(Faction::Blue, 2, vec![(5, 6)], Some(blue_hub), &cfg));
    }

    // 1. Verify flexible Hold line geometry: curves east around the cliff inside (5,7)-(5,8),
    //    never exits its assigned sectors, and stays seamlessly joined to BG 2 in (5,6).
    let flexed_1 = {
        let bgs = app.world().resource::<BattleGroupsState>();
        let fnav = app.world().resource::<FactionNavGrids>();
        bgs.resolve_group_line_with_nav(
            Faction::Blue,
            1,
            false,
            None,
            Vec2::X,
            Some(&fnav.blue),
            &cfg,
        )
        .expect("BG 1 flexed Hold line must resolve")
    };
    let flexed_2 = {
        let bgs = app.world().resource::<BattleGroupsState>();
        let fnav = app.world().resource::<FactionNavGrids>();
        bgs.resolve_group_line_with_nav(
            Faction::Blue,
            2,
            false,
            None,
            Vec2::X,
            Some(&fnav.blue),
            &cfg,
        )
        .expect("BG 2 flexed Hold line must resolve")
    };
    let base_hold_x = sector_cell_center((5, 8), &cfg).x;
    let max_flex_x = flexed_1
        .points
        .iter()
        .map(|p| p.x)
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        max_flex_x > base_hold_x + 100.0,
        "Hold line must flex east around the rear cliff ridge to open formation depth (max_flex_x={max_flex_x:.1}, base_x={base_hold_x:.1})"
    );
    for &pt in &flexed_1.points {
        assert!(
            sim::battle_groups::point_inside_sector_line(pt, &hold_cells, 0.0, &cfg),
            "Flexed Hold vertex {pt:?} must never exit its assigned sectors"
        );
    }
    let join_dist = flexed_1
        .points
        .first()
        .unwrap()
        .distance(*flexed_2.points.last().unwrap())
        .min(
            flexed_1
                .points
                .first()
                .unwrap()
                .distance(*flexed_2.points.first().unwrap()),
        );
    assert!(
        join_dist <= 0.5,
        "Flexed Hold line must stay seamlessly connected to adjacent BG 2 line (gap={join_dist:.2}u)"
    );

    // 2. Run 1600 ticks (80s) and verify every single LCD reaches the flexed Hold line and settles
    //    calmly with zero frontline/target oscillation in the final 200 ticks.
    let mut prev_tgt: Vec<Option<Vec2>> = vec![None; bg1_lights.len()];
    let mut prev_fl = vec![false; bg1_lights.len()];
    let mut late_tgt_jumps = vec![0usize; bg1_lights.len()];
    let mut late_fl_flips = vec![0usize; bg1_lights.len()];
    let mut pos_at_1400 = vec![Vec2::ZERO; bg1_lights.len()];

    for tick in 0..1600 {
        app.update();
        for (i, &e) in bg1_lights.iter().enumerate() {
            let p = app
                .world()
                .get::<Transform>(e)
                .unwrap()
                .translation
                .truncate();
            let cu = app.world().get::<CombatUnit>(e).unwrap();
            if tick == 1400 {
                pos_at_1400[i] = p;
            }
            if tick > 1400 {
                if let (Some(pt), Some(nt)) = (prev_tgt[i], cu.move_target)
                    && pt.distance(nt) > 30.0
                {
                    late_tgt_jumps[i] += 1;
                }
                if prev_fl[i] != cu.on_frontline {
                    late_fl_flips[i] += 1;
                }
            }
            prev_tgt[i] = cu.move_target;
            prev_fl[i] = cu.on_frontline;
        }
    }

    for (i, &e) in bg1_lights.iter().enumerate() {
        let p = app
            .world()
            .get::<Transform>(e)
            .unwrap()
            .translation
            .truncate();
        let cu = app.world().get::<CombatUnit>(e).unwrap();
        let dist_line = flexed_1
            .points
            .windows(2)
            .map(|seg| {
                let ab = seg[1] - seg[0];
                let t = if ab.length_squared() > 0.001 {
                    ((p - seg[0]).dot(ab) / ab.length_squared()).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                p.distance(seg[0] + ab * t)
            })
            .fold(f32::INFINITY, f32::min);
        assert!(
            cu.on_frontline && dist_line <= 40.0,
            "LCD {i} must arrive on the flexed Hold line around the cliff (pos={p:?}, dist={dist_line:.1}, fl={})",
            cu.on_frontline
        );
        assert_eq!(
            late_fl_flips[i], 0,
            "Settled LCD {i} must not flip on_frontline during ticks 1400..1600"
        );
        assert_eq!(
            late_tgt_jumps[i], 0,
            "Settled LCD {i} must not oscillate move_target during ticks 1400..1600"
        );
        assert!(
            p.distance(pos_at_1400[i]) <= 12.0,
            "Settled LCD {i} drifted {:.1}u during ticks 1400..1600",
            p.distance(pos_at_1400[i])
        );
    }
}

#[test]
fn flexible_hold_line_curves_backward_around_centerline_obstacle_stays_in_sector_and_pins_l_corner()
{
    let mut app = common::build_sim_app_with_step(50);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.map.cliffs_enabled = false;
        cfg.map.rivers_enabled = false;
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
    }
    app.update();
    let cfg = app.world().resource::<GameConfig>().clone();
    let mid_row = cfg.territory.sector_grid_rows / 2;
    let c0 = (10usize, mid_row);
    let c1 = (10usize, mid_row + 1);
    let c_neighbor = vec![(8usize, mid_row + 1), (9usize, mid_row + 1)];
    let center_mid = sector_cell_center(c0, &cfg);
    common::clear_procedural_terrain_near(&mut app, center_mid, 2500.0);
    app.update();

    // Place a solid cliff obstacle directly straddling the centerline of `c0`
    let g = cfg.map.build_grid_size;
    let cx = (center_mid.x / g).round() as i32;
    let cy = (center_mid.y / g).round() as i32;
    {
        let mut terrain = app.world_mut().resource_mut::<TerrainElevation>();
        *terrain = TerrainElevation::empty_for_config(&cfg);
        for gy in (cy - 3)..=(cy + 3) {
            for gx in (cx - 1)..=(cx + 3) {
                if let Some(idx) = terrain.cell_index(gx, gy) {
                    terrain.elevation[idx] = 1;
                    terrain.kind[idx] = CliffTileKind::CliffFace;
                }
            }
        }
        terrain.rebuild_caches();
    }
    {
        let mut fog = app.world_mut().resource_mut::<FogOfWar>();
        fog.blue.fill(FogCellState::Visible);
        fog.blue_explored_version += 1;
    }
    app.world_mut().resource_mut::<NavGrid>().refresh_timer = 999.0;
    for _ in 0..6 {
        app.update();
    }

    let blue_hub = Vec2::new(-effective_start_x_offset(&cfg), 0.0);
    let red_hub = Vec2::new(effective_start_x_offset(&cfg), 0.0);
    let mut bgs = BattleGroupsState::new();
    bgs.blue_groups.push(BattleGroup::new(1, Faction::Blue));
    bgs.blue_groups.push(BattleGroup::new(2, Faction::Blue));
    assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![c0, c1], Some(blue_hub), &cfg));
    assert!(bgs.set_group_hold_line(Faction::Blue, 2, c_neighbor, Some(blue_hub), &cfg));

    let fnav = app.world().resource::<FactionNavGrids>();
    let res1 = bgs
        .resolve_group_line_with_nav(
            Faction::Blue,
            1,
            false,
            Some(red_hub),
            Vec2::X,
            Some(&fnav.blue),
            &cfg,
        )
        .expect("BG 1 flexed line should resolve");
    let res2 = bgs
        .resolve_group_line_with_nav(
            Faction::Blue,
            2,
            false,
            Some(red_hub),
            Vec2::X,
            Some(&fnav.blue),
            &cfg,
        )
        .expect("BG 2 neighbor line should resolve");

    // Interior near the centerline cliff in `c0` must flex BACKWARD (west) around the obstacle
    let min_x = res1
        .points
        .iter()
        .map(|p| p.x)
        .fold(f32::INFINITY, f32::min);
    assert!(
        min_x < center_mid.x - 45.0,
        "Hold line must flex backward (west) around a centerline obstacle (min_x={min_x:.1}, center_x={:.1})",
        center_mid.x
    );
    // Every vertex must remain strictly inside BG 1's assigned sectors [c0, c1]
    for &pt in &res1.points {
        assert!(
            sim::battle_groups::point_inside_sector_line(pt, &[c0, c1], 0.0, &cfg),
            "Flexed Hold vertex {pt:?} must never cross into another sector"
        );
    }
    // Connected L-corner endpoint between BG 1 and BG 2 must stay seamlessly joined
    let end1 = *res1.points.last().unwrap();
    let conn_dist = res2
        .points
        .first()
        .unwrap()
        .distance(end1)
        .min(res2.points.last().unwrap().distance(end1));
    assert!(
        conn_dist <= 0.5,
        "Flexed Hold line must preserve seamless L-corner connection to neighbor BG 2 (gap={conn_dist:.2}u)"
    );
}
