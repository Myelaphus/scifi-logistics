use bevy::prelude::*;
use std::time::Instant;

use sim::battle_groups::{BattleGroup, BattleGroupsState, sector_cell_center};
use sim::config::GameConfig;
use sim::nav::{HoldFrontMask, NavGrid, NavPath, steer_with_nav_budgeted};
use sim::types::Faction;

struct ScaledNavFixture {
    cfg: GameConfig,
    nav: NavGrid,
    boxes: Vec<(Vec2, Vec2)>,
    mask: HoldFrontMask,
    hash: u64,
}

/// Deterministic synthetic battlefield with large lakes and building clusters scaled to `map_w x map_h`.
fn build_scaled_nav(map_w: f32, map_h: f32) -> ScaledNavFixture {
    let mut cfg = GameConfig::load_from_disk();
    cfg.map.width = map_w;
    cfg.map.height = map_h;
    let g = cfg.map.build_grid_size;

    let mut water_cells: Vec<(i32, i32)> = Vec::new();
    // Place 6 large staggered lakes across the central battlefield to force non-trivial detours.
    let lake_specs: [(f32, f32, i32, i32); 6] = [
        (-0.22, 0.14, 14, 16),
        (-0.08, -0.18, 16, 14),
        (0.05, 0.20, 15, 18),
        (0.16, -0.05, 14, 16),
        (-0.14, 0.02, 10, 12),
        (0.26, 0.12, 12, 14),
    ];
    for &(fx, fy, rx, ry) in &lake_specs {
        let cx = ((map_w * fx) / g).round() as i32;
        let cy = ((map_h * fy) / g).round() as i32;
        for dy in -ry..=ry {
            for dx in -rx..=rx {
                let nx = dx as f32 / rx as f32;
                let ny = dy as f32 / ry as f32;
                if nx * nx + ny * ny <= 1.0 {
                    water_cells.push((cx + dx, cy + dy));
                }
            }
        }
    }

    // Place 60 base buildings near Blue & Red hubs + mid-map forward outposts.
    let mut boxes: Vec<(Vec2, Vec2)> = Vec::new();
    for side in [-1.0_f32, 1.0_f32] {
        let base_x = side * map_w * 0.36;
        for row in -4..=4 {
            for col in 0..3 {
                let bx = base_x + col as f32 * g * 3.5;
                let by = row as f32 * g * 3.5;
                boxes.push((Vec2::new(bx, by), Vec2::splat(g)));
            }
        }
    }
    // Add a solid walled pocket near center-south to benchmark unreachable-goal rejection
    let pocket = Vec2::new(-map_w * 0.05, -map_h * 0.34);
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

    // Active Blue Hold front along mid-map so HoldFrontMask constraints are exercised
    let blue_hub = Vec2::new(-map_w * 0.42, 0.0);
    let red_hub = Vec2::new(map_w * 0.42, 0.0);
    let mut bgs = BattleGroupsState::new();
    bgs.blue_groups.push(BattleGroup::new(1, Faction::Blue));
    bgs.blue_groups.push(BattleGroup::new(2, Faction::Blue));
    let (scols, srows) = sim::battle_groups::sector_grid_dims(&cfg);
    let hold_col = (scols * 2 / 3).min(scols.saturating_sub(2));
    let mid_r = srows / 2;
    let _ = bgs.set_group_hold_line(
        Faction::Blue,
        1,
        vec![(hold_col, mid_r.saturating_sub(1)), (hold_col, mid_r)],
        Some(blue_hub),
        &cfg,
    );
    let _ = bgs.set_group_hold_line(
        Faction::Blue,
        2,
        vec![(hold_col, (mid_r + 1).min(srows - 1))],
        Some(blue_hub),
        &cfg,
    );
    let hold_front = bgs
        .build_faction_hold_front(Faction::Blue, Some(red_hub), Vec2::X, &cfg)
        .expect("hold front");
    let hash = bgs.faction_hold_constraint_hash(Faction::Blue);
    let rear_clear = cfg.territory.heavy_offset_behind + 38.0;
    let mut mask = HoldFrontMask::default();
    mask.sync(&nav, &hold_front, hash, rear_clear);

    ScaledNavFixture {
        cfg,
        nav,
        boxes,
        mask,
        hash,
    }
}

#[test]
#[ignore = "Run explicitly with `cargo test -p sim --release --test nav_benchmark -- --ignored --nocapture`"]
fn benchmark_nav_scaling_suite() {
    println!("\n=== NAV SCALING BENCHMARK ===");
    for &(label, map_w, map_h) in &[
        ("10k x 5k", 10_000.0_f32, 5_000.0_f32),
        ("20k x 10k", 20_000.0_f32, 10_000.0_f32),
        ("30k x 15k", 30_000.0_f32, 15_000.0_f32),
    ] {
        let ScaledNavFixture {
            cfg,
            mut nav,
            mut boxes,
            mask,
            hash,
        } = build_scaled_nav(map_w, map_h);
        let g = cfg.map.build_grid_size;
        let r = cfg.drones.light_combat.body_radius;

        // 1. Incremental single-building rebuild benchmark (5 iterations avg)
        let mut rebuild_total_ms = 0.0_f64;
        for iter in 0..5 {
            boxes.push((
                Vec2::new(map_w * 0.10 + iter as f32 * g * 3.0, -map_h * 0.25),
                Vec2::splat(g),
            ));
            let t0 = Instant::now();
            nav.rebuild_from_shapes_and_optional_water(&[], &boxes, None);
            rebuild_total_ms += t0.elapsed().as_secs_f64() * 1000.0;
        }
        let rebuild_avg_ms = rebuild_total_ms / 5.0;

        // 2. 40 cross-map paths (west base -> east frontline sectors around lakes & buildings)
        let (scols, srows) = sim::battle_groups::sector_grid_dims(&cfg);
        let goal_col = (scols * 2 / 3).saturating_sub(1);
        let mut cross_pairs: Vec<(Vec2, Vec2)> = Vec::new();
        for i in 0..40 {
            let sy = ((i as f32 / 39.0) - 0.5) * map_h * 0.72;
            let start = nav.nearest_clear_point(Vec2::new(-map_w * 0.40, sy), r, None);
            let target_row = (i * 3) % srows;
            let raw_goal = sector_cell_center((goal_col, target_row), &cfg) + Vec2::new(-80.0, 0.0);
            let goal = nav.nearest_clear_point(raw_goal, r, Some(start));
            cross_pairs.push((start, goal));
        }

        let t_cross = Instant::now();
        let mut cross_waypoints = 0usize;
        for &(s, gl) in &cross_pairs {
            let wps =
                nav.find_path_weighted(s, gl, r, &|p| mask.is_forbidden(p), &|_, _| false, &|p| {
                    if mask.is_transit_band(p) { 28 } else { 0 }
                });
            cross_waypoints += wps.len();
        }
        let cross_ms = t_cross.elapsed().as_secs_f64() * 1000.0;

        // 3. 20 unreachable goals (inside walled pocket + deep beyond Hold line)
        let pocket = Vec2::new(-map_w * 0.05, -map_h * 0.34);
        let beyond = Vec2::new(map_w * 0.42, 0.0);
        let t_unreach = Instant::now();
        let mut unreach_total = 0usize;
        for i in 0..20 {
            let start = nav.nearest_clear_point(
                Vec2::new(-map_w * 0.38, ((i as f32 / 19.0) - 0.5) * map_h * 0.6),
                r,
                None,
            );
            let goal = if i % 2 == 0 { pocket } else { beyond };
            let wps = nav.find_path_weighted(
                start,
                goal,
                r,
                &|p| mask.is_forbidden(p),
                &|_, _| false,
                &|p| if mask.is_transit_band(p) { 28 } else { 0 },
            );
            unreach_total += wps.len();
        }
        let unreach_ms = t_unreach.elapsed().as_secs_f64() * 1000.0;

        // 4. Battle Group herd-repath + steering simulation: 54 drones (2 BGs) marching cross-map
        let mut drones: Vec<(Vec2, Vec2, NavPath)> = Vec::with_capacity(54);
        for bg in 0..2 {
            let target_row = (srows / 2 + bg).min(srows - 1);
            let dst_base = sector_cell_center((goal_col, target_row), &cfg) + Vec2::new(-70.0, 0.0);
            for u in 0..27 {
                let sx = -map_w * 0.40 + (u % 6) as f32 * 24.0;
                let sy = (bg as f32 - 0.5) * 420.0 + (u / 6) as f32 * 28.0;
                let s = nav.nearest_clear_point(Vec2::new(sx, sy), r, None);
                let gl = nav.nearest_clear_point(
                    dst_base + Vec2::new(0.0, (u as f32 - 13.0) * 18.0),
                    r,
                    Some(s),
                );
                drones.push((s, gl, NavPath::default()));
            }
        }
        let speed = cfg.drones.light_combat.speed;
        let dt = 1.0 / 20.0;
        let ticks = 120; // 6s of marching including initial herd repath
        let mut max_tick_ms = 0.0_f64;
        let mut max_tick_idx = 0usize;
        let mut sum_tick_ms = 0.0_f64;
        let mut tick0_ms = 0.0_f64;
        for tick in 0..ticks {
            let t0 = Instant::now();
            let mut budget = 6_000usize;
            for (pos, goal, path) in &mut drones {
                let (next, _) = steer_with_nav_budgeted(
                    &nav,
                    path,
                    *pos,
                    *goal,
                    speed,
                    dt,
                    &cfg,
                    r,
                    hash,
                    &|p| mask.is_forbidden(p),
                    &|_, _| false,
                    &|p| if mask.is_transit_band(p) { 28 } else { 0 },
                    Some(&mut budget),
                );
                *pos = next;
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            if tick == 0 {
                tick0_ms = ms;
            }
            sum_tick_ms += ms;
            if ms > max_tick_ms {
                max_tick_ms = ms;
                max_tick_idx = tick;
            }
        }
        let avg_tick_ms = sum_tick_ms / ticks as f64;
        let avg_dist_moved: f32 =
            drones.iter().map(|(p, g, _)| p.distance(*g)).sum::<f32>() / drones.len() as f32;

        println!(
            "[{label:9}] cells={:<7} | dirty_rebuild={:6.2}ms | 40_cross={:7.2}ms (wps={cross_waypoints}) | 20_unreach={:7.2}ms (wps={unreach_total}) | 54bg_tick: avg={:5.2}ms max={:6.2}ms (t={max_tick_idx}, t0={tick0_ms:.2}ms, rem_dist={avg_dist_moved:.0})",
            nav.cols * nav.rows,
            rebuild_avg_ms,
            cross_ms,
            unreach_ms,
            avg_tick_ms,
            max_tick_ms,
        );
    }
}
