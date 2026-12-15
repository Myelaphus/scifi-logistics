use super::*;

fn project_out_of_buildings(pos: Vec2, body_radius: f32, buildings: &[(Vec2, f32)]) -> Vec2 {
    let mut p = pos;
    for _ in 0..2 {
        for &(bpos, brad) in buildings {
            let min_dist = body_radius + brad + 1.5;
            let delta = p - bpos;
            let dist_sq = delta.length_squared();
            if dist_sq < min_dist * min_dist {
                let dir = if dist_sq > 0.0001 {
                    delta / dist_sq.sqrt()
                } else {
                    Vec2::X
                };
                p = bpos + dir * min_dist;
            }
        }
    }
    p
}

#[test]
fn transport_escapes_pinch_between_hub_and_power_plant_without_oscillating() {
    let cfg = GameConfig::load_from_disk();
    let hub_r = cfg.drones.hub.body_radius;
    let pp_r = cfg.buildings.power_plant.radius;
    let tr_r = cfg.drones.transport.body_radius;
    let tr_speed = cfg.drones.transport.speed;

    let buildings = vec![
        (Vec2::new(0.0, 42.0), hub_r),
        (Vec2::new(-6.0, -42.0), pp_r),
        (Vec2::new(-82.0, -48.0), pp_r),
    ];

    let mut nav = NavGrid::new(&cfg);
    nav.rebuild_from_obstacles(&buildings);

    let mut pos = project_out_of_buildings(Vec2::new(22.0, -4.0), tr_r, &buildings);
    let goal = Vec2::new(-200.0, 0.0);
    let mut path = NavPath::default();

    let dt = 1.0 / 60.0;
    for _ in 0..(60 * 12) {
        if pos.distance(goal) <= 18.0 {
            break;
        }
        let (next, _) = steer_with_nav(&nav, &mut path, pos, goal, tr_speed, dt, &cfg, tr_r);
        pos = project_out_of_buildings(next, tr_r, &buildings);
    }

    assert!(
        pos.distance(goal) <= 18.0,
        "Transport wedged/oscillated between Hub and Power Plant! Final pos={:?}, goal={:?}",
        pos,
        goal
    );
}

#[test]
fn transport_reaches_building_center_across_tight_hub_power_plant_gap() {
    let cfg = GameConfig::load_from_disk();
    let hub_r = cfg.drones.hub.body_radius;
    let pp_r = cfg.buildings.power_plant.radius;
    let wh_r = cfg.buildings.warehouse.radius;
    let tr_r = cfg.drones.transport.body_radius;
    let tr_speed = cfg.drones.transport.speed;

    let warehouse_pos = Vec2::new(-180.0, -10.0);
    let buildings = vec![
        (Vec2::new(0.0, 42.0), hub_r),
        (Vec2::new(-6.0, -42.0), pp_r),
        (Vec2::new(-82.0, -48.0), pp_r),
        (warehouse_pos, wh_r),
    ];

    let mut nav = NavGrid::new(&cfg);
    nav.rebuild_from_obstacles(&buildings);

    let mut pos = project_out_of_buildings(Vec2::new(22.0, -4.0), tr_r, &buildings);
    let interact_dist = wh_r + tr_r + 16.0;
    let mut path = NavPath::default();

    let dt = 1.0 / 60.0;
    for _ in 0..(60 * 12) {
        if pos.distance(warehouse_pos) <= interact_dist {
            break;
        }
        let (next, _) = steer_with_nav(
            &nav,
            &mut path,
            pos,
            warehouse_pos,
            tr_speed,
            dt,
            &cfg,
            tr_r,
        );
        pos = project_out_of_buildings(next, tr_r, &buildings);
    }

    assert!(
        pos.distance(warehouse_pos) <= interact_dist,
        "Transport failed to reach warehouse across Hub/PP pinch! Final pos={:?}, dist={:.1}",
        pos,
        pos.distance(warehouse_pos)
    );
}

#[test]
fn recharge_drone_escapes_narrow_smelter_pocket_for_near_and_far_targets() {
    let cfg = GameConfig::load_from_disk();
    let sm_r = cfg.buildings.smelter.radius;
    let rc_r = cfg.drones.tanker.body_radius;
    let rc_speed = cfg.drones.tanker.speed;

    let buildings = vec![(Vec2::new(-40.0, 0.0), sm_r), (Vec2::new(40.0, 0.0), sm_r)];
    let mut nav = NavGrid::new(&cfg);
    nav.rebuild_from_obstacles(&buildings);

    let near_goal = Vec2::new(0.0, 160.0);
    let mut pos = project_out_of_buildings(Vec2::new(0.0, -28.0), rc_r, &buildings);
    let mut path = NavPath::default();
    let dt = 1.0 / 60.0;
    for _ in 0..(60 * 10) {
        if pos.distance(near_goal) <= 45.0 {
            break;
        }
        let (next, _) = steer_with_nav(&nav, &mut path, pos, near_goal, rc_speed, dt, &cfg, rc_r);
        pos = project_out_of_buildings(next, rc_r, &buildings);
    }
    assert!(
        pos.distance(near_goal) <= 45.0,
        "Recharge drone got stuck between Smelters for near goal! Final pos={:?}",
        pos
    );

    let far_goal = Vec2::new(0.0, 2200.0);
    let mut pos_far = project_out_of_buildings(Vec2::new(0.0, -28.0), rc_r, &buildings);
    let mut path_far = NavPath::default();
    for _ in 0..(60 * 8) {
        if pos_far.y > 120.0 {
            break;
        }
        let (next, _) = steer_with_nav(
            &nav,
            &mut path_far,
            pos_far,
            far_goal,
            rc_speed,
            dt,
            &cfg,
            rc_r,
        );
        pos_far = project_out_of_buildings(next, rc_r, &buildings);
    }
    assert!(
        pos_far.y > 120.0,
        "Recharge drone got stuck between Smelters for far goal! Final pos={:?}",
        pos_far
    );
}

#[test]
fn constructor_routes_around_rail_snapped_transporter_above_warehouses_without_oscillating() {
    let cfg = GameConfig::load_from_disk();
    let g = cfg.map.build_grid_size;
    let c_r = cfg.drones.constructor.body_radius;
    let c_speed = cfg.drones.constructor.speed;
    let t_r = cfg.drones.transport.body_radius;

    let boxes = vec![
        (Vec2::new(-3.0 * g, 0.0), Vec2::splat(g)),
        (Vec2::new(-g, 0.0), Vec2::splat(g)),
    ];
    let rail_transporter = Vec2::new(-2.5 * g, 1.5 * g);
    let circles = vec![(rail_transporter, t_r)];

    let mut nav = NavGrid::new(&cfg);
    nav.rebuild_from_shapes(&circles, &boxes);

    let hub_goal = Vec2::new(3.5 * g, -4.0 * g);
    let mut pos = Vec2::new(-3.15 * g, 1.35 * g);
    let mut path = NavPath::default();
    let dt = 1.0 / 20.0;

    for _ in 0..(20 * 10) {
        if pos.distance(hub_goal) <= cfg.power.hub_service_radius * 0.72 {
            break;
        }
        let (next, _) = steer_with_nav(&nav, &mut path, pos, hub_goal, c_speed, dt, &cfg, c_r);
        let mut p = next;
        let delta = p - rail_transporter;
        let min_d = c_r + t_r + 1.0;
        if delta.length() < min_d {
            p = rail_transporter + delta.normalize_or_zero() * min_d;
        }
        for &(bpos, bhalf) in &boxes {
            let clamped = (p - bpos).clamp(-bhalf, bhalf);
            let closest = bpos + clamped;
            let d = p - closest;
            if d.length() < c_r + 1.5 {
                p = closest + d.normalize_or_zero() * (c_r + 1.5);
            }
        }
        pos = p;
    }

    assert!(
        pos.distance(hub_goal) <= cfg.power.hub_service_radius * 0.72,
        "Constructor oscillated instead of routing around rail-snapped transporter to Hub! Final pos={pos:?}"
    );
}

#[test]
fn hold_front_mask_matches_exact_predicates_and_budget_staggers_astar_with_backoff() {
    use crate::battle_groups::{BattleGroup, BattleGroupsState, sector_cell_center};

    let cfg = GameConfig::load_from_disk();
    let mut nav = NavGrid::new(&cfg);
    let wall = vec![(Vec2::new(0.0, 0.0), Vec2::new(30.0, 180.0))];
    nav.rebuild_from_shapes(&[], &wall);

    // 1. HoldFrontMask matches exact FactionHoldFront predicates at cell centers
    let blue_hub = Vec2::new(-cfg.map.width * 0.4, 0.0);
    let red_hub = Vec2::new(cfg.map.width * 0.4, 0.0);
    let mut bgs = BattleGroupsState::new();
    bgs.blue_groups.push(BattleGroup::new(1, Faction::Blue));
    assert!(bgs.set_group_hold_line(
        Faction::Blue,
        1,
        vec![(10, 4), (10, 5)],
        Some(blue_hub),
        &cfg
    ));
    let hold_front = bgs
        .build_faction_hold_front(Faction::Blue, Some(red_hub), Vec2::X, &cfg)
        .unwrap();
    let hash = bgs.faction_hold_constraint_hash(Faction::Blue);
    let rear_clear = cfg.territory.heavy_offset_behind + 38.0;

    let mut mask = HoldFrontMask::default();
    mask.sync(&nav, &hold_front, hash, rear_clear);

    let anchor = sector_cell_center((10, 4), &cfg);
    for dx in [-400.0_f32, -120.0, -40.0, -2.0, 0.0, 2.0, 40.0, 200.0] {
        for dy in [-300.0_f32, 0.0, 300.0] {
            let exact_p = anchor + Vec2::new(dx, dy);
            assert_eq!(
                mask.is_forbidden_exact(exact_p, &hold_front),
                hold_front.is_beyond(exact_p),
                "HoldFrontMask::is_forbidden_exact must match exact is_beyond even right on the Hold line at {exact_p:?}"
            );
            let p = mask.cell_center_for(exact_p);
            assert_eq!(
                mask.is_forbidden_exact(p, &hold_front),
                hold_front.is_beyond(p),
                "HoldFrontMask::is_forbidden_exact mismatch at {p:?}"
            );
            if !hold_front.is_beyond(p) {
                assert_eq!(
                    mask.is_transit_band(p),
                    hold_front.is_in_frontline_transit_band(p, rear_clear),
                    "HoldFrontMask::is_transit_band mismatch at {p:?}"
                );
            }
        }
    }

    // 2. Deterministic A* expansion budget defers search when budget == 0 and deducts actual
    //    expanded nodes when budget > 0
    let start = Vec2::new(-160.0, 0.0);
    let goal = Vec2::new(160.0, 0.0);
    let mut path = NavPath::default();
    let mut zero_budget = 0usize;
    let _ = steer_with_nav_budget(
        &nav,
        &mut path,
        start,
        goal,
        100.0,
        0.05,
        &cfg,
        10.0,
        Some(&mut zero_budget),
    );
    assert!(
        path.waypoints.is_empty(),
        "A* search must be deferred when per-tick expansion budget is 0"
    );
    let mut exp_budget = 6_000usize;
    let _ = steer_with_nav_budget(
        &nav,
        &mut path,
        start,
        goal,
        100.0,
        0.05,
        &cfg,
        10.0,
        Some(&mut exp_budget),
    );
    assert!(
        exp_budget < 6_000,
        "A* search must deduct expanded nodes from the tick budget"
    );
    assert!(
        !path.waypoints.is_empty(),
        "Deferred path must compute waypoints once budget is available"
    );

    // 3. Repeated stuck repaths apply exponential backoff on repath_timer (0.5s -> 1.0s -> 2.0s)
    path.last_check_pos = start;
    path.repath_timer = 0.0;
    path.stuck_timer = 0.30;
    let _ = steer_with_nav_budget(&nav, &mut path, start, goal, 100.0, 0.05, &cfg, 10.0, None);
    assert_eq!(path.stuck_repath_streak, 1);
    assert!((path.repath_timer - 0.50).abs() < 0.01);

    path.repath_timer = 0.0;
    path.stuck_timer = 0.30;
    let _ = steer_with_nav_budget(&nav, &mut path, start, goal, 100.0, 0.05, &cfg, 10.0, None);
    assert_eq!(path.stuck_repath_streak, 2);
    assert!((path.repath_timer - 1.00).abs() < 0.01);

    path.repath_timer = 0.0;
    path.stuck_timer = 0.30;
    let _ = steer_with_nav_budget(&nav, &mut path, start, goal, 100.0, 0.05, &cfg, 10.0, None);
    assert_eq!(path.stuck_repath_streak, 3);
    assert!((path.repath_timer - 2.00).abs() < 0.01);
}

#[test]
fn opposing_drones_pass_cleanly_along_lake_shoreline_and_promontory() {
    let cfg = GameConfig::load_from_disk();
    let g = cfg.map.build_grid_size;
    let r = cfg.drones.light_combat.body_radius;
    let speed = cfg.drones.light_combat.speed;

    let mut water_cells = Vec::new();
    for gy in -5..=0 {
        for gx in -5..=0 {
            water_cells.push((gx, gy));
        }
    }
    water_cells.push((0, 1));
    water_cells.push((1, 0));
    water_cells.push((1, -1));

    let mut nav = NavGrid::new(&cfg);
    nav.rebuild_from_shapes_and_water(&[], &[], &water_cells);

    let project_water = |mut p: Vec2| -> Vec2 {
        let whalf = Vec2::splat(g * 0.5);
        let gx = (p.x / g).floor() as i32;
        let gy = (p.y / g).floor() as i32;
        let min_dist = r + 1.5;
        for dy in -2..=2 {
            for dx in -2..=2 {
                let cx = gx + dx;
                let cy = gy + dy;
                if !nav.is_water_cell(cx, cy) {
                    continue;
                }
                let wpos = Vec2::new((cx as f32 + 0.5) * g, (cy as f32 + 0.5) * g);
                let clamped = (p - wpos).clamp(-whalf, whalf);
                let closest = wpos + clamped;
                let delta = p - closest;
                let dist_sq = delta.length_squared();
                if dist_sq > 0.0001 && dist_sq < min_dist * min_dist {
                    p = closest + (delta / dist_sq.sqrt()) * min_dist;
                }
            }
        }
        p
    };

    let run_pair = |mut pa: Vec2, ga: Vec2, mut pb: Vec2, gb: Vec2| -> (Vec2, Vec2) {
        let mut path_a = NavPath::default();
        let mut path_b = NavPath::default();
        let mut ha = (ga - pa).normalize_or_zero();
        let mut hb = (gb - pb).normalize_or_zero();
        let dt = 1.0 / 30.0;
        let min_dist = r * 2.0 + 1.0;

        for _ in 0..(30 * 14) {
            if pa.distance(ga) <= 14.0 && pb.distance(gb) <= 14.0 {
                break;
            }
            let moving_a = pa.distance(ga) > 14.0;
            let moving_b = pb.distance(gb) > 14.0;
            if moving_a {
                let (next, dir) = steer_with_nav(&nav, &mut path_a, pa, ga, speed, dt, &cfg, r);
                pa = next;
                if dir.length_squared() > 0.01 {
                    ha = dir;
                }
            }
            if moving_b {
                let (next, dir) = steer_with_nav(&nav, &mut path_b, pb, gb, speed, dt, &cfg, r);
                pb = next;
                if dir.length_squared() > 0.01 {
                    hb = dir;
                }
            }

            for _ in 0..2 {
                let delta = pb - pa;
                let dist_sq = delta.length_squared();
                if dist_sq < min_dist * min_dist {
                    let (dir, dist) = if dist_sq > 0.0001 {
                        let d = dist_sq.sqrt();
                        (delta / d, d)
                    } else {
                        (Vec2::X, 0.0)
                    };
                    let overlap = min_dist - dist;
                    pa -= dir * (overlap * 0.5);
                    pb += dir * (overlap * 0.5);
                    let is_opposing = moving_a
                        && moving_b
                        && ha.dot(hb) < -0.25
                        && ha.dot(dir) > 0.20
                        && hb.dot(-dir) > 0.20;
                    if is_opposing {
                        let (si, sj) =
                            opposing_passing_slide(&nav, pa, r, 0.5, pb, r, 0.5, dir, overlap);
                        pa += si;
                        pb += sj;
                    }
                }
                pa = project_water(pa);
                pb = project_water(pb);
            }
        }
        (pa, pb)
    };

    let a_start = Vec2::new(-1.5 * g, 2.6 * g);
    let a_goal = Vec2::new(2.8 * g, -2.5 * g);
    let b_start = Vec2::new(2.8 * g, -2.5 * g);
    let b_goal = Vec2::new(-1.5 * g, 2.6 * g);
    let (pa1, pb1) = run_pair(a_start, a_goal, b_start, b_goal);
    assert!(
        pa1.distance(a_goal) <= 18.0 && pb1.distance(b_goal) <= 18.0,
        "Opposing drones deadlocked on lake promontory: pa={pa1:?} (goal {a_goal:?}), pb={pb1:?} (goal {b_goal:?})"
    );

    let shore_y = 1.0 * g + r + 1.5;
    let c_start = Vec2::new(-4.5 * g, shore_y);
    let c_goal = Vec2::new(-0.5 * g, shore_y);
    let d_start = Vec2::new(-0.5 * g, shore_y);
    let d_goal = Vec2::new(-4.5 * g, shore_y);
    let (pc, pd) = run_pair(c_start, c_goal, d_start, d_goal);
    assert!(
        pc.distance(c_goal) <= 18.0 && pd.distance(d_goal) <= 18.0,
        "Opposing drones deadlocked on straight shoreline: pc={pc:?} (goal {c_goal:?}), pd={pd:?} (goal {d_goal:?})"
    );
}

#[test]
fn chunked_hpa_dirty_rebuild_corridor_cache_and_instant_unreachable_rejection() {
    let mut cfg = GameConfig::load_from_disk();
    cfg.map.width = 16_000.0;
    cfg.map.height = 8_000.0;
    let g = cfg.map.build_grid_size;
    let r = cfg.drones.light_combat.body_radius;

    // Build a large central lake + a completely sealed walled pocket
    let mut water_cells = Vec::new();
    for gy in -18..=18 {
        for gx in -6..=6 {
            water_cells.push((gx, gy));
        }
    }
    let pocket = Vec2::new(-1600.0, -2400.0);
    let mut boxes = Vec::new();
    for dx in -2..=2 {
        boxes.push((
            pocket + Vec2::new(dx as f32 * g * 2.0, -g * 4.0),
            Vec2::splat(g),
        ));
        boxes.push((
            pocket + Vec2::new(dx as f32 * g * 2.0, g * 4.0),
            Vec2::splat(g),
        ));
    }
    for dy in -1..=1 {
        boxes.push((
            pocket + Vec2::new(-g * 4.0, dy as f32 * g * 2.0),
            Vec2::splat(g),
        ));
        boxes.push((
            pocket + Vec2::new(g * 4.0, dy as f32 * g * 2.0),
            Vec2::splat(g),
        ));
    }

    let mut nav = NavGrid::new(&cfg);
    nav.rebuild_from_shapes_and_water(&[], &boxes, &water_cells);
    assert!(
        nav.hpa_portal_count() > 50,
        "HPA* graph should extract border portals across the 16k x 8k map"
    );

    // 1. Incremental single-building update only dirties 1-4 chunks (not all ~300 chunks!)
    boxes.push((Vec2::new(3200.0, 1200.0), Vec2::splat(g)));
    nav.rebuild_from_shapes_and_optional_water(&[], &boxes, None);
    assert!(
        nav.last_dirty_chunks >= 1 && nav.last_dirty_chunks <= 4,
        "Single building addition should dirty only 1..=4 chunks, got {}",
        nav.last_dirty_chunks
    );

    // 2. Sealed pocket goal is rejected instantaneously by HPA* without wasting A* expansions
    let start = Vec2::new(-6000.0, 0.0);
    let (wps_u, tail_u, exp_u, unreach_u) = nav.find_path_hpa_windowed(
        start,
        pocket,
        r,
        0,
        &|_| false,
        &|_, _| false,
        &|_| 0,
        5_000,
    );
    assert!(
        unreach_u && wps_u.is_empty() && tail_u.is_empty() && exp_u <= 1,
        "Sealed pocket must be rejected immediately by HPA* (unreach={}, wps={}, tail={}, exp={})",
        unreach_u,
        wps_u.len(),
        tail_u.len(),
        exp_u
    );

    // 3. Cross-map path around the central lake succeeds AND hits CorridorCache for sibling drones
    let goal = Vec2::new(6000.0, 0.0);
    let (wps1, tail1, exp1, unreach1) =
        nav.find_path_hpa_windowed(start, goal, r, 42, &|_| false, &|_, _| false, &|_| 0, 5_000);
    assert!(
        !unreach1 && !wps1.is_empty() && !tail1.is_empty(),
        "Cross-map 12,000u HPA* path must produce local horizon waypoints + remaining macro portals"
    );
    assert!(
        exp1 < 2_500,
        "Windowed local refinement must keep fine-grid expansions bounded (got {exp1})"
    );
    let (hits_before, _) = nav.corridor_cache_stats();
    let (wps2, tail2, _, unreach2) = nav.find_path_hpa_windowed(
        start + Vec2::new(20.0, 15.0),
        goal + Vec2::new(0.0, 20.0),
        r,
        42,
        &|_| false,
        &|_, _| false,
        &|_| 0,
        5_000,
    );
    let (hits_after, _) = nav.corridor_cache_stats();
    assert!(!unreach2 && !wps2.is_empty() && !tail2.is_empty());
    assert!(
        hits_after > hits_before,
        "Sibling drone in same chunk heading to same goal chunk must hit CorridorCache!"
    );

    // 3b. Dynamic disabled drone circle updates local clearance without bumping `nav.version`
    //     or wiping the global CorridorCache!
    let ver_before_dyn = nav.version;
    let dyn_pos = Vec2::new(-3200.0, 900.0);
    nav.rebuild_from_shapes_with_dynamic_circles(&[], &boxes, &[(dyn_pos, r)], None);
    assert_eq!(
        nav.version, ver_before_dyn,
        "Transient disabled drone obstacle must NOT bump nav.version or invalidate CorridorCache"
    );
    assert!(
        nav.exact_clearance(dyn_pos) < 0.0,
        "Dynamic disabled drone obstacle must still be stamped into local clearance"
    );
    let (hits_before_dyn, _) = nav.corridor_cache_stats();
    let _ = nav.find_path_hpa_windowed(
        start + Vec2::new(25.0, -10.0),
        goal + Vec2::new(0.0, -15.0),
        r,
        42,
        &|_| false,
        &|_, _| false,
        &|_| 0,
        5_000,
    );
    let (hits_after_dyn, _) = nav.corridor_cache_stats();
    assert!(
        hits_after_dyn > hits_before_dyn,
        "CorridorCache must remain warm across dynamic disabled-drone updates"
    );

    // 4. End-to-end multi-window steering navigates all 12,000u around the lake to `goal`
    let mut pos = start;
    let mut path = NavPath::default();
    let speed = 220.0;
    let dt = 1.0 / 20.0;
    for _ in 0..(20 * 90) {
        if pos.distance(goal) <= 30.0 {
            break;
        }
        let (next, _) = steer_with_nav(&nav, &mut path, pos, goal, speed, dt, &cfg, r);
        assert!(
            !nav.is_water_at(next),
            "Multi-window HPA* drone stepped into water at {next:?}"
        );
        pos = next;
    }
    assert!(
        pos.distance(goal) <= 35.0,
        "Multi-window HPA* steering must reach distant cross-map goal around lake! pos={pos:?}, goal={goal:?}"
    );
}
