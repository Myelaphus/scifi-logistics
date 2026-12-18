mod common;

use bevy::prelude::*;
use sim::cliffs::{CliffTileKind, TerrainElevation};
use sim::config::GameConfig;
use sim::fog::{FogCellState, FogOfWar};
use sim::map::{
    build_grid_to_world, build_road_cells, compute_best_road_chunk_segment,
    expand_road_chunk_cells, snap_cell_to_road_chunk, spawn_completed_road, spawn_drone,
};
use sim::nav::{FactionNavGrids, NavGrid, NavPath, steer_with_nav};
use sim::types::*;
use sim::water::spawn_water_body_with_crossings;

use common::{build_sim_app, clear_procedural_terrain_near};

fn tick_n(app: &mut App, n: usize) {
    for _ in 0..n {
        app.update();
    }
}

#[test]
fn road_chunk_helpers_connect_2x2_and_4x4_chunks_seamlessly() {
    for sz in [RoadChunkSize::TwoByTwo, RoadChunkSize::FourByFour] {
        let s = sz.tiles();
        let start = snap_cell_to_road_chunk((3, 5), s);
        let end = snap_cell_to_road_chunk((3 + s * 3, 5 + s * 2), s);
        assert_eq!(start.0.rem_euclid(s), 0);
        assert_eq!(start.1.rem_euclid(s), 0);
        assert_eq!(end.0.rem_euclid(s), 0);
        assert_eq!(end.1.rem_euclid(s), 0);

        let (seg, elbow) = compute_best_road_chunk_segment(start, end, s, |_| false);
        assert!(
            elbow.is_none(),
            "Unobstructed primary L-bend should not require an alternate elbow override"
        );
        assert!(!seg.is_empty());

        let pts = vec![start, end];
        let cells = build_road_cells(&pts, None, s);

        // Expect 1 start + 3 horizontal + 2 vertical = 6 distinct chunks => 6 * s * s unique cells
        assert_eq!(
            cells.len(),
            (6 * s * s) as usize,
            "Road chunk expansion for {} must produce exact non-duplicated tiles",
            sz.label()
        );

        // Blocking a tile on the primary bend must automatically switch to the alternate elbow
        let primary_corner = (end.0, start.1);
        let (alt_seg, alt_elbow) =
            compute_best_road_chunk_segment(start, end, s, |c| c == primary_corner);
        assert!(
            alt_elbow.is_some(),
            "Blocking primary corner must switch to alternate L-bend elbow"
        );
        assert!(!alt_seg.is_empty());

        // Verify 4-connected seamlessness: every tile has at least two orthogonal neighbors in the road
        let set: std::collections::HashSet<(i32, i32)> = cells.iter().copied().collect();
        assert_eq!(set.len(), cells.len());
        for &(cx, cy) in &cells {
            let nbrs = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .filter(|&&(dx, dy)| set.contains(&(cx + dx, cy + dy)))
                .count();
            assert!(
                nbrs >= 2,
                "Seamless {} road tile {:?} should have >=2 orthogonal road neighbors, got {}",
                sz.label(),
                (cx, cy),
                nbrs
            );
        }
        assert_eq!(expand_road_chunk_cells(start, s).len(), (s * s) as usize);
    }
}

#[test]
fn ground_unit_terrain_speed_penalties_match_config() {
    let mut app = build_sim_app();
    tick_n(&mut app, 2);
    clear_procedural_terrain_near(&mut app, Vec2::ZERO, 1400.0);

    let cfg = app.world().resource::<GameConfig>().clone();

    // Lane 0 (gy = -6): default open ground (75%)
    // Lane 1 (gy = -2..=-1): paved Road (100%)
    // Lane 2 (gy = 2): cliff Ramp (50%)
    // Lane 3 (gy = 6): river shallow crossing (25%)
    // Lane 4 (gy = 10): Road built ON TOP of a shallow river crossing (100%)
    {
        let mut wb = app.world().resource::<WaterBodies>().clone();
        let mut commands = app.world_mut().commands();
        for gx in -6..=6 {
            spawn_completed_road(&mut commands, &cfg, Faction::Blue, (gx, -2));
            spawn_completed_road(&mut commands, &cfg, Faction::Blue, (gx, -1));
            spawn_completed_road(&mut commands, &cfg, Faction::Blue, (gx, 10));
        }
        let crossing_lane3: Vec<(i32, i32)> = (-6..=6).map(|gx| (gx, 6)).collect();
        let crossing_lane4: Vec<(i32, i32)> = (-6..=6).map(|gx| (gx, 10)).collect();
        let mut all_water = crossing_lane3.clone();
        all_water.extend(crossing_lane4.iter().copied());
        let crossing_set: std::collections::HashSet<(i32, i32)> =
            all_water.iter().copied().collect();
        spawn_water_body_with_crossings(
            &mut commands,
            &cfg,
            &mut wb,
            &all_water,
            &crossing_set,
            20_000.0,
        );
        app.world_mut().insert_resource(wb);
    }
    {
        let mut terrain = app.world_mut().resource_mut::<TerrainElevation>();
        for gx in -6..=6 {
            if let Some(idx) = terrain.cell_index(gx, 2) {
                terrain.kind[idx] = CliffTileKind::Ramp;
                terrain.elevation[idx] = 1;
            }
        }
        terrain.rebuild_caches();
    }

    // Force immediate nav grid refresh
    app.world_mut().resource_mut::<NavGrid>().refresh_timer = 999.0;
    tick_n(&mut app, 4);

    // 1. Direct query verification
    {
        let nav = app.world().resource::<NavGrid>();
        let p_open = build_grid_to_world(0, -6, &cfg);
        let p_road = build_grid_to_world(0, -2, &cfg);
        let p_ramp = build_grid_to_world(0, 2, &cfg);
        let p_ford = build_grid_to_world(0, 6, &cfg);
        let p_road_on_ford = build_grid_to_world(0, 10, &cfg);

        assert!(
            (nav.ground_speed_multiplier_at(p_open, &cfg) - cfg.terrain_speed.default_mult).abs()
                < 1e-4,
            "Open terrain should use default_mult (0.75)"
        );
        assert!(
            (nav.ground_speed_multiplier_at(p_road, &cfg) - cfg.terrain_speed.road_mult).abs()
                < 1e-4,
            "Road should use road_mult (1.00)"
        );
        assert!(
            (nav.ground_speed_multiplier_at(p_ramp, &cfg) - cfg.terrain_speed.cliff_ramp_mult)
                .abs()
                < 1e-4,
            "Cliff ramp should use cliff_ramp_mult (0.50)"
        );
        assert!(
            (nav.ground_speed_multiplier_at(p_ford, &cfg) - cfg.terrain_speed.river_crossing_mult)
                .abs()
                < 1e-4,
            "River crossing should use river_crossing_mult (0.25)"
        );
        assert!(
            (nav.ground_speed_multiplier_at(p_road_on_ford, &cfg) - cfg.terrain_speed.road_mult)
                .abs()
                < 1e-4,
            "Road built over river crossing should restore 100% road speed"
        );
    }

    // 2. Live unit displacement verification: Blue LightCombat drones naturally march toward
    //    Blue Hub (-8800, 0) across each of the 5 test lanes. Measure total Euclidean travel
    //    distance over 12 ticks (= 0.60s) so even slight steering toward nearby roads measures
    //    true instantaneous ground speed on each surface.
    let lane_ys = [-16, -2, 2, 6, 10];
    let mut drones = Vec::new();
    for &gy in &lane_ys {
        let start = build_grid_to_world(5, gy, &cfg);
        let e = {
            let mut commands = app.world_mut().commands();
            let e = spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::LightCombat,
                start,
            );
            commands
                .entity(e)
                .insert((UnlimitedSupplies, UnlimitedPower));
            e
        };
        drones.push((e, start));
    }
    tick_n(&mut app, 1);
    let surface_mults = [
        cfg.terrain_speed.default_mult,
        cfg.terrain_speed.road_mult,
        cfg.terrain_speed.cliff_ramp_mult,
        cfg.terrain_speed.river_crossing_mult,
        cfg.terrain_speed.road_mult,
    ];
    for (idx, &(e, _)) in drones.iter().enumerate() {
        let mut cu = app.world_mut().get_mut::<CombatUnit>(e).unwrap();
        cu.ready_to_deploy = true;
        let start = build_grid_to_world(5, lane_ys[idx], &cfg);
        let mut tf = app.world_mut().get_mut::<Transform>(e).unwrap();
        tf.translation.x = start.x;
        tf.translation.y = start.y;
        // Pre-orient West at steady-state cruising speed on each lane so the 10-tick sample
        // measures pure terrain speed multipliers before A* steers off narrow test strips.
        if let Some(mut kin) = app.world_mut().get_mut::<UnitKinematics>(e) {
            let steady_v = cfg.drones.light_combat.speed * surface_mults[idx];
            kin.facing = std::f32::consts::PI;
            kin.forward_speed = steady_v;
            kin.velocity = Vec2::new(-steady_v, 0.0);
        }
    }

    // Advance 10 ticks (= 0.50s) across each terrain surface (short enough each drone stays on its own lane)
    tick_n(&mut app, 10);

    let dx: Vec<f32> = drones
        .iter()
        .map(|&(e, start)| {
            app.world()
                .get::<Transform>(e)
                .unwrap()
                .translation
                .truncate()
                .distance(start)
        })
        .collect();
    let (dx_open, dx_road, dx_ramp, dx_ford, dx_road_ford) = (dx[0], dx[1], dx[2], dx[3], dx[4]);

    assert!(
        dx_road > 10.0,
        "Road drone should move briskly: dx={dx_road:.2}"
    );
    let r_open = dx_open / dx_road;
    let r_ramp = dx_ramp / dx_road;
    let r_ford = dx_ford / dx_road;
    let r_road_ford = dx_road_ford / dx_road;
    assert!(
        (r_open - 0.75).abs() < 0.08,
        "Default open terrain speed ratio should be ~0.75, got {r_open:.3} (open={dx_open:.2}, road={dx_road:.2})"
    );
    assert!(
        (r_ramp - 0.50).abs() < 0.08,
        "Cliff ramp speed ratio should be ~0.50, got {r_ramp:.3} (ramp={dx_ramp:.2}, road={dx_road:.2})"
    );
    assert!(
        (r_ford - 0.25).abs() < 0.08,
        "River crossing speed ratio should be ~0.25, got {r_ford:.3} (ford={dx_ford:.2}, road={dx_road:.2})"
    );
    assert!(
        (r_road_ford - 1.00).abs() < 0.08,
        "Road over river crossing should match 1.00 road speed, got {r_road_ford:.3}"
    );
}

#[test]
fn roads_have_no_health_and_are_not_targeted_or_damaged() {
    let mut app = build_sim_app();
    tick_n(&mut app, 2);
    clear_procedural_terrain_near(&mut app, Vec2::ZERO, 900.0);

    let cfg = app.world().resource::<GameConfig>().clone();
    assert!(!BuildingKind::Road.has_health());

    let road_pos = build_grid_to_world(0, 0, &cfg);
    let road_entity = {
        let mut commands = app.world_mut().commands();
        spawn_completed_road(&mut commands, &cfg, Faction::Blue, (0, 0))
    };
    tick_n(&mut app, 1);
    let road_tf = app.world().get::<Transform>(road_entity).unwrap();
    let expected_half = BuildingKind::Road.half_extents(&cfg);
    assert!(
        (road_tf.scale.x - expected_half.x).abs() < 1e-4
            && (road_tf.scale.y - expected_half.y).abs() < 1e-4,
        "Completed road tile must fill its exact full 1x1 cell ({expected_half:?}) with zero gap, got {:?}",
        road_tf.scale
    );

    // Spawn armed Red LightCombat within light_gun range (240u) of the Blue road, outside AoE splash (80u)
    let attacker = {
        let mut commands = app.world_mut().commands();
        let e = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Red,
            DroneKind::LightCombat,
            road_pos + Vec2::new(140.0, 0.0),
        );
        commands
            .entity(e)
            .insert((UnlimitedSupplies, UnlimitedPower));
        e
    };
    app.world_mut().resource_mut::<FogOfWar>().debug_reveal_all = true;

    // Also launch a direct hostile explosive projectile straight onto the Road tile
    app.world_mut().spawn((
        Projectile {
            faction: Faction::Red,
            velocity: Vec2::new(-400.0, 0.0),
            damage: 500.0,
            explosion_radius: 80.0,
            target_pos: road_pos,
            remaining_life: 0.5,
            can_hit_structures: true,
            can_hit_air: false,
            is_indirect: true,
            size: 5.0,
        },
        Transform::from_xyz(road_pos.x + 15.0, road_pos.y, 4.0),
    ));

    tick_n(&mut app, 40);

    // Road must still exist and remain undamaged
    assert!(
        app.world().get_entity(road_entity).is_ok(),
        "Road must survive explosions and never be destroyed"
    );
    let h = app.world().get::<Health>(road_entity).unwrap();
    assert_eq!(
        h.current, h.max,
        "Road must never take projectile or AoE damage"
    );
    // Attacker should NOT have fired any projectile at the road
    let projectiles_alive = app
        .world_mut()
        .query::<&Projectile>()
        .iter(app.world())
        .count();
    assert_eq!(projectiles_alive, 0);
    assert!(app.world().get_entity(attacker).is_ok());
}

#[test]
fn ground_units_prefer_nearby_roads_and_respect_fog_of_war() {
    let mut app = build_sim_app();
    tick_n(&mut app, 2);
    clear_procedural_terrain_near(&mut app, Vec2::ZERO, 1600.0);

    let cfg = app.world().resource::<GameConfig>().clone();

    // Build a 2x2 horizontal RED road slightly north of y = 0 (`gy = 2..=3`, y ~ 100..140, gx = -10..=10)
    // In unexplored fog (far from Blue Hub), Blue MUST NOT know about Red's road!
    let mut red_roads = Vec::new();
    {
        let mut commands = app.world_mut().commands();
        for gx in -10..=10 {
            red_roads.push(spawn_completed_road(
                &mut commands,
                &cfg,
                Faction::Red,
                (gx, 2),
            ));
            red_roads.push(spawn_completed_road(
                &mut commands,
                &cfg,
                Faction::Red,
                (gx, 3),
            ));
        }
    }
    // Keep FogOfWar unexplored at center (ensure debug_reveal_all is false)
    app.world_mut().resource_mut::<FogOfWar>().debug_reveal_all = false;
    app.world_mut().resource_mut::<NavGrid>().refresh_timer = 999.0;
    tick_n(&mut app, 5);

    let start = build_grid_to_world(-10, 0, &cfg);
    let goal = build_grid_to_world(10, 0, &cfg);
    let body_r = cfg.drones.light_combat.body_radius;

    // 1. Before scouting Red's road: Blue's fog-aware NavGrid knows NO roads -> goes straight at y ~ 0
    {
        let fnav = &app.world().resource::<FactionNavGrids>().blue;
        assert!(
            !fnav.is_road_at(build_grid_to_world(0, 2, &cfg)),
            "Unexplored enemy road must not leak into Blue's FactionNavGrid"
        );
        let path = fnav.find_path(start, goal, body_r);
        let max_y = path.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
        assert!(
            max_y < 60.0,
            "Without knowing the enemy road, Blue should march straight across open ground (max_y={max_y:.1})"
        );
    }

    // 2. Reveal the enemy road via genuine Blue scout vision and let FactionNavGrids rebuild
    {
        let mut commands = app.world_mut().commands();
        for gx in [-8, 0, 8] {
            let p = build_grid_to_world(gx, 3, &cfg);
            let s = spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::Surveillance,
                p,
            );
            commands.entity(s).insert(UnlimitedPower);
        }
    }
    tick_n(&mut app, 8);
    {
        let fog = app.world().resource::<FogOfWar>();
        assert_ne!(
            fog.state_at(Faction::Blue, build_grid_to_world(0, 2, &cfg)),
            FogCellState::Unexplored
        );
    }

    // Now Blue's FactionNavGrid knows the road and detours north onto it!
    {
        let fnav = &app.world().resource::<FactionNavGrids>().blue;
        assert!(
            fnav.is_road_at(build_grid_to_world(0, 2, &cfg)),
            "Revealed enemy road must appear in Blue's FactionNavGrid"
        );
        let path = fnav.find_path(start, goal, body_r);
        let max_y = path.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
        assert!(
            max_y >= 79.0 && path.iter().any(|&p| fnav.is_road_at(p)),
            "Once revealed in FoW, Blue should detour onto the nearby road (max_y={max_y:.1}, path={path:?})"
        );
    }
}

#[test]
fn road_traffic_uses_right_hand_side() {
    let cfg = GameConfig::load_from_disk();
    let body_r = cfg.drones.worker.body_radius;
    let speed = cfg.drones.worker.speed;
    let dt = 1.0 / 60.0;

    // Test both 2x2 (80px wide, center y = 40) and 4x4 (160px wide, center y = 80) E-W roads
    for (rows, expected_center_y, min_offset) in [(2, 40.0_f32, 6.0_f32), (4, 80.0_f32, 12.0_f32)] {
        let mut nav = NavGrid::new(&cfg);
        nav.rebuild_from_shapes(&[], &[]);
        let mut roads = Vec::new();
        for gx in -12..=12 {
            for gy in 0..rows {
                roads.push((gx, gy));
            }
        }
        nav.set_surface_layers(&roads, &[], &[]);

        let mut east_pos = Vec2::new(-360.0, expected_center_y);
        let east_goal = Vec2::new(360.0, expected_center_y);
        let mut east_path = NavPath::default();

        let mut west_pos = Vec2::new(360.0, expected_center_y);
        let west_goal = Vec2::new(-360.0, expected_center_y);
        let mut west_path = NavPath::default();

        let mut east_mid_y = Vec::new();
        let mut west_mid_y = Vec::new();

        for _ in 0..360 {
            let (ne, _) = steer_with_nav(
                &nav,
                &mut east_path,
                east_pos,
                east_goal,
                speed,
                dt,
                &cfg,
                body_r,
            );
            east_pos = ne;
            if east_pos.x > -200.0 && east_pos.x < 200.0 {
                east_mid_y.push(east_pos.y);
            }

            let (nw, _) = steer_with_nav(
                &nav,
                &mut west_path,
                west_pos,
                west_goal,
                speed,
                dt,
                &cfg,
                body_r,
            );
            west_pos = nw;
            if west_pos.x > -200.0 && west_pos.x < 200.0 {
                west_mid_y.push(west_pos.y);
            }
        }

        let avg_east_y = east_mid_y.iter().sum::<f32>() / east_mid_y.len().max(1) as f32;
        let avg_west_y = west_mid_y.iter().sum::<f32>() / west_mid_y.len().max(1) as f32;
        assert!(
            avg_east_y < expected_center_y - min_offset,
            "{rows}x{rows} road: Eastbound drone should ride right-hand (south) lane y < {:.1}, got {avg_east_y:.2}",
            expected_center_y - min_offset
        );
        assert!(
            avg_west_y > expected_center_y + min_offset,
            "{rows}x{rows} road: Westbound drone should ride right-hand (north) lane y > {:.1}, got {avg_west_y:.2}",
            expected_center_y + min_offset
        );
    }
}
