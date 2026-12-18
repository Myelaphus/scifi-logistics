use bevy::prelude::*;
use rand::RngExt;
use std::collections::HashSet;

use crate::cliffs::{TerrainElevation, generate_procedural_cliffs};
use crate::config::GameConfig;
use crate::core::{MatchResetWorld, SimRng};
use crate::nav::NavPath;
use crate::river::{generate_procedural_rivers, merge_lakes_and_rivers};
use crate::types::*;
use crate::water::{generate_water_body_cells, spawn_water_body, spawn_water_body_with_crossings};

/// Marker for entities that belong to a match (cleaned up on match reset).
#[derive(Component)]
pub struct MatchEntity;

pub struct MapPlugin;

impl Plugin for MapPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<TerrainElevation>()
            .add_systems(Startup, setup_match)
            .add_observer(on_match_reset_map);
    }
}

pub fn effective_start_x_offset(cfg: &GameConfig) -> f32 {
    cfg.map
        .start_x_offset
        .min((cfg.map.width * 0.5 - 120.0).max(120.0))
}

fn setup_match(
    mut commands: Commands,
    cfg: Res<GameConfig>,
    mut sim_rng: ResMut<SimRng>,
    mut water_bodies: ResMut<WaterBodies>,
    mut oil_reservoirs: ResMut<OilReservoirs>,
    mut terrain: ResMut<TerrainElevation>,
) {
    spawn_initial_match_entities(
        &mut commands,
        &cfg,
        &mut sim_rng,
        &mut water_bodies,
        &mut oil_reservoirs,
        &mut terrain,
    );
}

fn on_match_reset_map(
    _trigger: On<MatchResetWorld>,
    mut commands: Commands,
    cfg: Res<GameConfig>,
    mut sim_rng: ResMut<SimRng>,
    mut water_bodies: ResMut<WaterBodies>,
    mut oil_reservoirs: ResMut<OilReservoirs>,
    mut terrain: ResMut<TerrainElevation>,
) {
    spawn_initial_match_entities(
        &mut commands,
        &cfg,
        &mut sim_rng,
        &mut water_bodies,
        &mut oil_reservoirs,
        &mut terrain,
    );
}

pub fn spawn_initial_match_entities(
    commands: &mut Commands,
    cfg: &GameConfig,
    sim_rng: &mut SimRng,
    water_bodies: &mut WaterBodies,
    oil_reservoirs: &mut OilReservoirs,
    terrain: &mut TerrainElevation,
) {
    water_bodies.reset();
    oil_reservoirs.reset();
    let rng = &mut sim_rng.rng;

    let start_x = effective_start_x_offset(cfg);
    let blue_start = snap_hub_to_grid(Vec2::new(-start_x, 0.0), cfg);
    let red_start = snap_hub_to_grid(Vec2::new(start_x, 0.0), cfg);

    // Spawn both Hubs already deployed in Building mode, snapped to the build grid,
    // plus each player's starting Worker Drone beside their Hub.
    spawn_drone(commands, cfg, Faction::Blue, DroneKind::Hub, blue_start);
    spawn_drone(commands, cfg, Faction::Red, DroneKind::Hub, red_start);
    let hub_half = hub_half_extents(cfg);
    spawn_drone(
        commands,
        cfg,
        Faction::Blue,
        DroneKind::Worker,
        blue_start + Vec2::new(hub_half.x + 28.0, 0.0),
    );
    spawn_drone(
        commands,
        cfg,
        Faction::Red,
        DroneKind::Worker,
        red_start + Vec2::new(-(hub_half.x + 28.0), 0.0),
    );

    // Guaranteed starting scrap patch within each Hub's initial vision radius
    let mut patch_centers: Vec<Vec2> = Vec::new();
    let mut occupied_cells: HashSet<(i32, i32)> = HashSet::new();
    let mut all_water_cells: HashSet<(i32, i32)> = HashSet::new();
    let mut all_shallow_crossings: HashSet<(i32, i32)> = HashSet::new();
    let mut next_patch_id: u32 = 1;

    let hub_clear = cfg.drones.hub.body_radius
        + cfg.map.scrap_heap_radius.max(cfg.map.ore_deposit_radius)
        + 46.0;
    let hub_keep_clear = [(blue_start, hub_clear), (red_start, hub_clear)];

    let start_min_t = cfg.map.starting_scrap_tiles_min.max(1);
    let start_max_t = cfg.map.starting_scrap_tiles_max.max(start_min_t);
    let starting_tiles = rng.random_range(start_min_t..=start_max_t);

    for (center, angle_bias) in [
        (blue_start, 0.6_f32),
        (red_start, std::f32::consts::PI - 0.6),
    ] {
        let mut anchor_cell = world_to_build_grid(
            clamp_to_map(
                center
                    + Vec2::from_angle(angle_bias)
                        * ((cfg.map.starting_scrap_min_dist + cfg.map.starting_scrap_max_dist)
                            * 0.5),
                cfg,
                90.0,
            ),
            cfg,
        );
        for _ in 0..24 {
            let dist =
                rng.random_range(cfg.map.starting_scrap_min_dist..=cfg.map.starting_scrap_max_dist);
            let angle = angle_bias + rng.random_range(-0.5..=0.5);
            let raw = clamp_to_map(center + Vec2::from_angle(angle) * dist, cfg, 90.0);
            let cell = world_to_build_grid(raw, cfg);
            let snapped = build_grid_to_world(cell.0, cell.1, cfg);
            let sd = snapped.distance(center);
            if sd >= cfg.map.starting_scrap_min_dist && sd <= cfg.map.starting_scrap_max_dist {
                anchor_cell = cell;
                break;
            }
        }
        let cells = generate_patch_cells(
            anchor_cell,
            starting_tiles,
            &occupied_cells,
            &hub_keep_clear,
            cfg,
            rng,
        );
        let pid = next_patch_id;
        next_patch_id += 1;
        let anchor_pos = build_grid_to_world(anchor_cell.0, anchor_cell.1, cfg);
        patch_centers.push(anchor_pos);
        reserve_patch_cells(&cells, &mut occupied_cells);
        for (gx, gy) in cells {
            let pos = build_grid_to_world(gx, gy, cfg);
            spawn_scrap_heap_in_patch(commands, cfg, pos, cfg.map.starting_scrap_amount, pid);
        }
    }

    // Guaranteed comparatively small starting lake within each Hub's initial vision radius
    // (placed on the opposite side of the Hub from the starting scrap patch)
    let start_water_min_t = cfg.map.starting_water_tiles_min.max(4);
    let start_water_max_t = cfg.map.starting_water_tiles_max.max(start_water_min_t);
    let starting_water_tiles = rng.random_range(start_water_min_t..=start_water_max_t);
    let start_water_hub_clear =
        (cfg.drones.hub.body_radius + cfg.map.build_grid_size * 2.5).max(140.0);
    let start_water_keep_clear = [
        (blue_start, start_water_hub_clear),
        (red_start, start_water_hub_clear),
    ];

    for (center, angle_bias) in [
        (blue_start, -1.05_f32),
        (red_start, std::f32::consts::PI + 1.05),
    ] {
        let mid_dist = (cfg.map.starting_water_min_dist + cfg.map.starting_water_max_dist) * 0.5;
        let mut anchor_cell = world_to_build_grid(
            clamp_to_map(center + Vec2::from_angle(angle_bias) * mid_dist, cfg, 160.0),
            cfg,
        );
        for _ in 0..32 {
            let dist =
                rng.random_range(cfg.map.starting_water_min_dist..=cfg.map.starting_water_max_dist);
            let angle = angle_bias + rng.random_range(-0.45..=0.45);
            let raw = clamp_to_map(center + Vec2::from_angle(angle) * dist, cfg, 160.0);
            let cell = world_to_build_grid(raw, cfg);
            let snapped = build_grid_to_world(cell.0, cell.1, cfg);
            let sd = snapped.distance(center);
            if sd >= cfg.map.starting_water_min_dist
                && sd <= cfg.map.starting_water_max_dist
                && !occupied_cells.contains(&cell)
            {
                anchor_cell = cell;
                break;
            }
        }
        let cells = generate_water_body_cells(
            anchor_cell,
            starting_water_tiles,
            &occupied_cells,
            &start_water_keep_clear,
            cfg,
            rng,
        );
        if !cells.is_empty() {
            let anchor_pos = build_grid_to_world(anchor_cell.0, anchor_cell.1, cfg);
            patch_centers.push(anchor_pos);
            all_water_cells.extend(cells.iter().copied());
            reserve_patch_cells_with_margin(&cells, 1, &mut occupied_cells);
            spawn_water_body(
                commands,
                cfg,
                water_bodies,
                &cells,
                cfg.map.starting_water_per_tile,
            );
        }
    }

    // Guaranteed small starting forest grove within each Hub's initial vision radius
    // (placed on the third quadrant away from starting scrap and starting lake so both
    // players and Red AI can immediately gather Wood fuel for their first Power Plant)
    let start_forest_min_t = cfg.map.starting_forest_tiles_min.max(4);
    let start_forest_max_t = cfg.map.starting_forest_tiles_max.max(start_forest_min_t);
    let starting_forest_tiles = rng.random_range(start_forest_min_t..=start_forest_max_t);
    let start_forest_keep_clear = [(blue_start, 140.0), (red_start, 140.0)];

    for (center, angle_bias) in [
        (blue_start, 2.35_f32),
        (red_start, std::f32::consts::PI - 2.35),
    ] {
        let mid_dist = (cfg.map.starting_forest_min_dist + cfg.map.starting_forest_max_dist) * 0.5;
        let mut anchor_cell = world_to_build_grid(
            clamp_to_map(center + Vec2::from_angle(angle_bias) * mid_dist, cfg, 110.0),
            cfg,
        );
        for _ in 0..32 {
            let dist = rng
                .random_range(cfg.map.starting_forest_min_dist..=cfg.map.starting_forest_max_dist);
            let angle = angle_bias + rng.random_range(-0.45..=0.45);
            let raw = clamp_to_map(center + Vec2::from_angle(angle) * dist, cfg, 110.0);
            let cell = world_to_build_grid(raw, cfg);
            let snapped = build_grid_to_world(cell.0, cell.1, cfg);
            let sd = snapped.distance(center);
            if sd >= cfg.map.starting_forest_min_dist
                && sd <= cfg.map.starting_forest_max_dist
                && !occupied_cells.contains(&cell)
            {
                anchor_cell = cell;
                break;
            }
        }
        let cells = generate_patch_cells(
            anchor_cell,
            starting_forest_tiles,
            &occupied_cells,
            &start_forest_keep_clear,
            cfg,
            rng,
        );
        if !cells.is_empty() {
            let pid = next_patch_id;
            next_patch_id += 1;
            let anchor_pos = build_grid_to_world(anchor_cell.0, anchor_cell.1, cfg);
            patch_centers.push(anchor_pos);
            reserve_patch_cells(&cells, &mut occupied_cells);
            for (gx, gy) in cells {
                let pos = build_grid_to_world(gx, gy, cfg);
                spawn_forest_tile_in_patch(commands, cfg, pos, cfg.map.forest_tile_wood, pid);
            }
        }
    }

    // Semi-random ore deposit patches (placed in mirror-ish pairs for fair layout)
    let half_w = cfg.map.width * 0.5 - 160.0;
    let half_h = cfg.map.height * 0.5 - 160.0;

    // Procedurally generated bodies of water (mirrored pairs; terrain obstacles placed
    // before scattered patches so lakes form clean, cohesive basins with navigable corridors)
    let protected_starting_cells = occupied_cells.clone();
    let mut scattered_lakes: Vec<Vec<(i32, i32)>> = Vec::new();
    let water_pairs = cfg.map.water_bodies;
    let water_min_t = cfg.map.water_tiles_min.max(4);
    let water_max_t = cfg.map.water_tiles_max.max(water_min_t);
    let water_hub_keep_clear = [(blue_start, 460.0), (red_start, 460.0)];
    let water_half_w = (cfg.map.width * 0.5 - 320.0).max(160.0);
    let water_half_h = (cfg.map.height * 0.5 - 320.0).max(160.0);
    for _ in 0..water_pairs {
        let tile_count = rng.random_range(water_min_t..=water_max_t);
        for _attempt in 0..36 {
            let x = rng.random_range(-water_half_w * 0.85..=-180.0);
            let y = rng.random_range(-water_half_h * 0.88..=water_half_h * 0.88);
            let c1 = world_to_build_grid(Vec2::new(x, y), cfg);
            let p1 = build_grid_to_world(c1.0, c1.1, cfg);
            let raw2 = clamp_to_map(
                Vec2::new(
                    -x + rng.random_range(-100.0..=100.0),
                    -y + rng.random_range(-100.0..=100.0),
                ),
                cfg,
                320.0,
            );
            let c2 = world_to_build_grid(raw2, cfg);
            let p2 = build_grid_to_world(c2.0, c2.1, cfg);

            let too_close = patch_centers
                .iter()
                .any(|p| p.distance(p1) < 420.0 || p.distance(p2) < 420.0)
                || p1.distance(p2) < 440.0
                || p1.distance(blue_start) < 520.0
                || p2.distance(red_start) < 520.0
                || occupied_cells.contains(&c1)
                || occupied_cells.contains(&c2);
            if !too_close {
                let cells1 = generate_water_body_cells(
                    c1,
                    tile_count,
                    &occupied_cells,
                    &water_hub_keep_clear,
                    cfg,
                    rng,
                );
                if cells1.len() < (water_min_t / 2).max(4) {
                    continue;
                }
                let mut temp_occ = occupied_cells.clone();
                reserve_patch_cells_with_margin(&cells1, 2, &mut temp_occ);

                let cells2 = generate_water_body_cells(
                    c2,
                    tile_count,
                    &temp_occ,
                    &water_hub_keep_clear,
                    cfg,
                    rng,
                );
                if cells2.len() < (water_min_t / 2).max(4) {
                    continue;
                }
                reserve_patch_cells_with_margin(&cells1, 2, &mut occupied_cells);
                reserve_patch_cells_with_margin(&cells2, 2, &mut occupied_cells);

                patch_centers.push(p1);
                patch_centers.push(p2);
                scattered_lakes.push(cells1);
                scattered_lakes.push(cells2);
                break;
            }
        }
    }

    // Optional procedural snaking rivers (may seamlessly merge into scattered lakes and include
    // 1-2 shallow crossings, while staying strictly clear of Hubs & starting base nodes).
    let river_hub_keep_clear = [(blue_start, 520.0), (red_start, 520.0)];
    let rivers = generate_procedural_rivers(
        &scattered_lakes,
        &protected_starting_cells,
        &river_hub_keep_clear,
        cfg,
        rng,
    );
    for river in &rivers {
        reserve_patch_cells_with_margin(&river.cells, 1, &mut occupied_cells);
    }
    let merged_waters = merge_lakes_and_rivers(scattered_lakes, rivers, cfg);
    for feature in merged_waters {
        all_water_cells.extend(feature.cells.iter().copied());
        all_shallow_crossings.extend(feature.shallow_crossings.iter().copied());
        spawn_water_body_with_crossings(
            commands,
            cfg,
            water_bodies,
            &feature.cells,
            &feature.shallow_crossings,
            feature.water_per_tile,
        );
    }

    // Optional procedural Factorio-style cliffs & plateaus (generated after water/rivers so
    // rivers naturally carve canyons through plateaus, and before extra resources so cliff faces
    // and ramps stay clear while flat plateau tops can host strategic ore/scrap/forest/oil).
    let prev_terrain_version = terrain.version;
    *terrain = generate_procedural_cliffs(
        blue_start,
        red_start,
        &protected_starting_cells,
        &all_water_cells,
        &all_shallow_crossings,
        cfg,
        rng,
    );
    terrain.version = prev_terrain_version.wrapping_add(1).max(1);
    for &c in &terrain.cliff_cells {
        occupied_cells.insert(c);
    }
    for &c in &terrain.ramp_cells {
        occupied_cells.insert(c);
    }

    let ore_pairs = cfg.map.extra_ore_deposits / 2;
    let ore_min_t = cfg.map.extra_ore_tiles_min.max(1);
    let ore_max_t = cfg.map.extra_ore_tiles_max.max(ore_min_t);
    let extra_hub_keep_clear = [(blue_start, 260.0), (red_start, 260.0)];

    for _ in 0..ore_pairs {
        let tile_count = rng.random_range(ore_min_t..=ore_max_t);
        for _attempt in 0..24 {
            let x = rng.random_range(-half_w * 0.85..=-120.0);
            let y = rng.random_range(-half_h..=half_h);
            let c1 = world_to_build_grid(Vec2::new(x, y), cfg);
            let p1 = build_grid_to_world(c1.0, c1.1, cfg);
            let raw2 = clamp_to_map(
                Vec2::new(
                    -x + rng.random_range(-80.0..=80.0),
                    -y + rng.random_range(-80.0..=80.0),
                ),
                cfg,
                130.0,
            );
            let c2 = world_to_build_grid(raw2, cfg);
            let p2 = build_grid_to_world(c2.0, c2.1, cfg);

            let too_close = patch_centers
                .iter()
                .any(|p| p.distance(p1) < 280.0 || p.distance(p2) < 280.0)
                || p1.distance(p2) < 280.0
                || p1.distance(blue_start) < 300.0
                || p2.distance(red_start) < 300.0
                || occupied_cells.contains(&c1)
                || occupied_cells.contains(&c2);
            if !too_close {
                patch_centers.push(p1);
                patch_centers.push(p2);
                let cells1 = generate_patch_cells(
                    c1,
                    tile_count,
                    &occupied_cells,
                    &extra_hub_keep_clear,
                    cfg,
                    rng,
                );
                let pid1 = next_patch_id;
                next_patch_id += 1;
                reserve_patch_cells(&cells1, &mut occupied_cells);
                for (gx, gy) in cells1 {
                    let pos = build_grid_to_world(gx, gy, cfg);
                    spawn_ore_deposit_in_patch(commands, cfg, pos, cfg.map.extra_ore_amount, pid1);
                }

                let cells2 = generate_patch_cells(
                    c2,
                    tile_count,
                    &occupied_cells,
                    &extra_hub_keep_clear,
                    cfg,
                    rng,
                );
                let pid2 = next_patch_id;
                next_patch_id += 1;
                reserve_patch_cells(&cells2, &mut occupied_cells);
                for (gx, gy) in cells2 {
                    let pos = build_grid_to_world(gx, gy, cfg);
                    spawn_ore_deposit_in_patch(commands, cfg, pos, cfg.map.extra_ore_amount, pid2);
                }
                break;
            }
        }
    }

    // Semi-random extra scrap patches scattered across the map (mirror-ish pairs)
    let scrap_pairs = cfg.map.extra_scrap_heaps / 2;
    let scrap_min_t = cfg.map.extra_scrap_tiles_min.max(1);
    let scrap_max_t = cfg.map.extra_scrap_tiles_max.max(scrap_min_t);
    for _ in 0..scrap_pairs {
        let tile_count = rng.random_range(scrap_min_t..=scrap_max_t);
        for _attempt in 0..24 {
            let x = rng.random_range(-half_w * 0.85..=-120.0);
            let y = rng.random_range(-half_h..=half_h);
            let c1 = world_to_build_grid(Vec2::new(x, y), cfg);
            let p1 = build_grid_to_world(c1.0, c1.1, cfg);
            let raw2 = clamp_to_map(
                Vec2::new(
                    -x + rng.random_range(-80.0..=80.0),
                    -y + rng.random_range(-80.0..=80.0),
                ),
                cfg,
                130.0,
            );
            let c2 = world_to_build_grid(raw2, cfg);
            let p2 = build_grid_to_world(c2.0, c2.1, cfg);

            let too_close = patch_centers
                .iter()
                .any(|p| p.distance(p1) < 280.0 || p.distance(p2) < 280.0)
                || p1.distance(p2) < 280.0
                || p1.distance(blue_start) < 300.0
                || p2.distance(red_start) < 300.0
                || occupied_cells.contains(&c1)
                || occupied_cells.contains(&c2);
            if !too_close {
                patch_centers.push(p1);
                patch_centers.push(p2);
                let cells1 = generate_patch_cells(
                    c1,
                    tile_count,
                    &occupied_cells,
                    &extra_hub_keep_clear,
                    cfg,
                    rng,
                );
                let pid1 = next_patch_id;
                next_patch_id += 1;
                reserve_patch_cells(&cells1, &mut occupied_cells);
                for (gx, gy) in cells1 {
                    let pos = build_grid_to_world(gx, gy, cfg);
                    spawn_scrap_heap_in_patch(commands, cfg, pos, cfg.map.extra_scrap_amount, pid1);
                }

                let cells2 = generate_patch_cells(
                    c2,
                    tile_count,
                    &occupied_cells,
                    &extra_hub_keep_clear,
                    cfg,
                    rng,
                );
                let pid2 = next_patch_id;
                next_patch_id += 1;
                reserve_patch_cells(&cells2, &mut occupied_cells);
                for (gx, gy) in cells2 {
                    let pos = build_grid_to_world(gx, gy, cfg);
                    spawn_scrap_heap_in_patch(commands, cfg, pos, cfg.map.extra_scrap_amount, pid2);
                }
                break;
            }
        }
    }

    // Procedurally generated multi-tile forest patches (mirrored pairs; much larger than scrap/ore patches)
    let forest_pairs = cfg.map.forest_patches;
    let forest_min_t = cfg.map.forest_tiles_min.max(1);
    let forest_max_t = cfg.map.forest_tiles_max.max(forest_min_t);
    let forest_hub_keep_clear = [(blue_start, 360.0), (red_start, 360.0)];
    for _ in 0..forest_pairs {
        let tile_count = rng.random_range(forest_min_t..=forest_max_t);
        for _attempt in 0..32 {
            let x = rng.random_range(-half_w * 0.88..=-160.0);
            let y = rng.random_range(-half_h * 0.90..=half_h * 0.90);
            let c1 = world_to_build_grid(Vec2::new(x, y), cfg);
            let p1 = build_grid_to_world(c1.0, c1.1, cfg);
            let raw2 = clamp_to_map(
                Vec2::new(
                    -x + rng.random_range(-100.0..=100.0),
                    -y + rng.random_range(-100.0..=100.0),
                ),
                cfg,
                160.0,
            );
            let c2 = world_to_build_grid(raw2, cfg);
            let p2 = build_grid_to_world(c2.0, c2.1, cfg);

            let too_close = patch_centers
                .iter()
                .any(|p| p.distance(p1) < 320.0 || p.distance(p2) < 320.0)
                || p1.distance(p2) < 340.0
                || p1.distance(blue_start) < 420.0
                || p2.distance(red_start) < 420.0
                || occupied_cells.contains(&c1)
                || occupied_cells.contains(&c2);
            if !too_close {
                patch_centers.push(p1);
                patch_centers.push(p2);
                let cells1 = generate_patch_cells(
                    c1,
                    tile_count,
                    &occupied_cells,
                    &forest_hub_keep_clear,
                    cfg,
                    rng,
                );
                let pid1 = next_patch_id;
                next_patch_id += 1;
                reserve_patch_cells(&cells1, &mut occupied_cells);
                for (gx, gy) in cells1 {
                    let pos = build_grid_to_world(gx, gy, cfg);
                    spawn_forest_tile_in_patch(commands, cfg, pos, cfg.map.forest_tile_wood, pid1);
                }

                let cells2 = generate_patch_cells(
                    c2,
                    tile_count,
                    &occupied_cells,
                    &forest_hub_keep_clear,
                    cfg,
                    rng,
                );
                let pid2 = next_patch_id;
                next_patch_id += 1;
                reserve_patch_cells(&cells2, &mut occupied_cells);
                for (gx, gy) in cells2 {
                    let pos = build_grid_to_world(gx, gy, cfg);
                    spawn_forest_tile_in_patch(commands, cfg, pos, cfg.map.forest_tile_wood, pid2);
                }
                break;
            }
        }
    }

    // Procedurally generated clustered Oil Well patches (mirrored pairs; individual 1x1 well
    // tiles are non-contiguous within each cluster and share a single underground OilReservoir)
    let oil_pairs = cfg.map.oil_patches;
    let oil_min_w = cfg.map.oil_wells_per_patch_min.max(2);
    let oil_max_w = cfg.map.oil_wells_per_patch_max.max(oil_min_w);
    let oil_min_start = cfg.map.oil_min_start_dist.max(0.0);
    let oil_hub_keep_clear = [(blue_start, oil_min_start), (red_start, oil_min_start)];
    for _ in 0..oil_pairs {
        let well_count = rng.random_range(oil_min_w..=oil_max_w);
        for _attempt in 0..64 {
            let x = rng.random_range(-half_w * 0.85..=-180.0);
            let y = rng.random_range(-half_h * 0.88..=half_h * 0.88);
            let c1 = world_to_build_grid(Vec2::new(x, y), cfg);
            let p1 = build_grid_to_world(c1.0, c1.1, cfg);
            let raw2 = clamp_to_map(
                Vec2::new(
                    -x + rng.random_range(-100.0..=100.0),
                    -y + rng.random_range(-100.0..=100.0),
                ),
                cfg,
                160.0,
            );
            let c2 = world_to_build_grid(raw2, cfg);
            let p2 = build_grid_to_world(c2.0, c2.1, cfg);

            let too_close = patch_centers
                .iter()
                .any(|p| p.distance(p1) < 300.0 || p.distance(p2) < 300.0)
                || p1.distance(p2) < 340.0
                || p1.distance(blue_start) < oil_min_start
                || p1.distance(red_start) < oil_min_start
                || p2.distance(blue_start) < oil_min_start
                || p2.distance(red_start) < oil_min_start
                || occupied_cells.contains(&c1)
                || occupied_cells.contains(&c2);
            if !too_close {
                let cells1 = generate_oil_well_cluster_cells(
                    c1,
                    well_count,
                    &occupied_cells,
                    &oil_hub_keep_clear,
                    cfg,
                    rng,
                );
                if cells1.len() < 2 {
                    continue;
                }
                let mut temp_occ = occupied_cells.clone();
                reserve_patch_cells(&cells1, &mut temp_occ);
                let cells2 = generate_oil_well_cluster_cells(
                    c2,
                    well_count,
                    &temp_occ,
                    &oil_hub_keep_clear,
                    cfg,
                    rng,
                );
                if cells2.len() < 2 {
                    continue;
                }
                reserve_patch_cells(&cells1, &mut occupied_cells);
                reserve_patch_cells(&cells2, &mut occupied_cells);
                patch_centers.push(p1);
                patch_centers.push(p2);
                spawn_oil_field(commands, cfg, oil_reservoirs, &cells1, cfg.map.oil_per_well);
                spawn_oil_field(commands, cfg, oil_reservoirs, &cells2, cfg.map.oil_per_well);
                break;
            }
        }
    }
}

fn reserve_patch_cells(cells: &[(i32, i32)], occupied: &mut HashSet<(i32, i32)>) {
    reserve_patch_cells_with_margin(cells, 1, occupied);
}

fn reserve_patch_cells_with_margin(
    cells: &[(i32, i32)],
    margin: i32,
    occupied: &mut HashSet<(i32, i32)>,
) {
    for &(cx, cy) in cells {
        for dx in -margin..=margin {
            for dy in -margin..=margin {
                occupied.insert((cx + dx, cy + dy));
            }
        }
    }
}

/// Generates a deterministic, randomized, 4-connected cluster of `target_tiles` build-grid cells
/// anchored at `anchor_cell`, avoiding `occupied_cells`, map edges, and `keep_clear` circles.
pub fn generate_patch_cells(
    anchor_cell: (i32, i32),
    target_tiles: usize,
    occupied_cells: &HashSet<(i32, i32)>,
    keep_clear: &[(Vec2, f32)],
    cfg: &GameConfig,
    rng: &mut impl rand::Rng,
) -> Vec<(i32, i32)> {
    let target = target_tiles.max(1);
    let margin = 90.0_f32;
    let hw = (cfg.map.width * 0.5 - margin).max(cfg.map.build_grid_size);
    let hh = (cfg.map.height * 0.5 - margin).max(cfg.map.build_grid_size);

    let is_valid = |cell: (i32, i32), selected: &[(i32, i32)]| -> bool {
        if occupied_cells.contains(&cell) || selected.contains(&cell) {
            return false;
        }
        let wpos = build_grid_to_world(cell.0, cell.1, cfg);
        if wpos.x.abs() > hw || wpos.y.abs() > hh {
            return false;
        }
        keep_clear.iter().all(|&(cp, cr)| wpos.distance(cp) >= cr)
    };

    let mut cells = Vec::with_capacity(target);
    if !is_valid(anchor_cell, &cells) {
        return cells;
    }
    cells.push(anchor_cell);

    const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    while cells.len() < target {
        let mut candidates: Vec<(i32, i32)> = Vec::new();
        let mut seen_frontier: HashSet<(i32, i32)> = HashSet::new();
        for &(cx, cy) in &cells {
            for (dx, dy) in DIRS {
                let nb = (cx + dx, cy + dy);
                if !seen_frontier.insert(nb) || !is_valid(nb, &cells) {
                    continue;
                }
                let adj_count = DIRS
                    .iter()
                    .filter(|&&(ox, oy)| cells.contains(&(nb.0 + ox, nb.1 + oy)))
                    .count();
                let weight = if adj_count >= 2 { 3 } else { 1 };
                for _ in 0..weight {
                    candidates.push(nb);
                }
            }
        }
        if candidates.is_empty() {
            break;
        }
        let pick = candidates[rng.random_range(0..candidates.len())];
        cells.push(pick);
    }

    cells
}

/// Generates a deterministic cluster of `target_wells` non-contiguous 1x1 oil well cells
/// anchored near `anchor_cell`. No two wells in the cluster share an edge or corner
/// (Chebyshev distance >= 2), while staying loosely clustered within a few tiles of each other.
pub fn generate_oil_well_cluster_cells(
    anchor_cell: (i32, i32),
    target_wells: usize,
    occupied_cells: &HashSet<(i32, i32)>,
    keep_clear: &[(Vec2, f32)],
    cfg: &GameConfig,
    rng: &mut impl rand::Rng,
) -> Vec<(i32, i32)> {
    let target = target_wells.max(1);
    let margin = 120.0_f32;
    let hw = (cfg.map.width * 0.5 - margin).max(cfg.map.build_grid_size);
    let hh = (cfg.map.height * 0.5 - margin).max(cfg.map.build_grid_size);

    let is_valid = |cell: (i32, i32), selected: &[(i32, i32)]| -> bool {
        if occupied_cells.contains(&cell) {
            return false;
        }
        // Strictly non-contiguous: Chebyshev distance >= 2 from every other well in the cluster
        if selected
            .iter()
            .any(|&(sx, sy)| (cell.0 - sx).abs().max((cell.1 - sy).abs()) < 2)
        {
            return false;
        }
        let wpos = build_grid_to_world(cell.0, cell.1, cfg);
        if wpos.x.abs() > hw || wpos.y.abs() > hh {
            return false;
        }
        keep_clear.iter().all(|&(cp, cr)| wpos.distance(cp) >= cr)
    };

    let mut cells = Vec::with_capacity(target);
    if !is_valid(anchor_cell, &cells) {
        return cells;
    }
    cells.push(anchor_cell);

    while cells.len() < target {
        let mut candidates: Vec<(i32, i32)> = Vec::new();
        let mut seen: HashSet<(i32, i32)> = HashSet::new();
        for &(cx, cy) in &cells {
            for dx in -4..=4_i32 {
                for dy in -4..=4_i32 {
                    let cheb = dx.abs().max(dy.abs());
                    if !(2..=4).contains(&cheb) {
                        continue;
                    }
                    let cand = (cx + dx, cy + dy);
                    // Stay within a cohesive cluster radius of the anchor
                    if (cand.0 - anchor_cell.0)
                        .abs()
                        .max((cand.1 - anchor_cell.1).abs())
                        > 6
                    {
                        continue;
                    }
                    if !seen.insert(cand) || !is_valid(cand, &cells) {
                        continue;
                    }
                    // Prefer compact 2-3 tile gaps over stretched 4-tile outliers
                    let weight = if cheb <= 3 { 3 } else { 1 };
                    for _ in 0..weight {
                        candidates.push(cand);
                    }
                }
            }
        }
        if candidates.is_empty() {
            break;
        }
        let pick = candidates[rng.random_range(0..candidates.len())];
        cells.push(pick);
    }

    cells
}

/// Spawns a cluster of 1x1 `OilWell` entities sharing one underground `OilReservoir`.
/// Returns the allocated `reservoir_id` (`0` if `cells` is empty).
pub fn spawn_oil_field(
    commands: &mut Commands,
    cfg: &GameConfig,
    oil_reservoirs: &mut OilReservoirs,
    cells: &[(i32, i32)],
    oil_per_well: f32,
) -> u32 {
    if cells.is_empty() {
        return 0;
    }
    let reservoir_id = oil_reservoirs.allocate_id();
    let total_oil = (cells.len() as f32 * oil_per_well).max(0.0);
    oil_reservoirs.register(OilReservoir {
        id: reservoir_id,
        remaining: total_oil,
        max_oil: total_oil,
        well_count: cells.len(),
    });
    let r = cfg.map.oil_well_radius;
    for &cell in cells {
        let pos = build_grid_to_world(cell.0, cell.1, cfg);
        commands.spawn((
            MatchEntity,
            OilWell { reservoir_id, cell },
            BodyRadius(r),
            Transform::from_xyz(pos.x, pos.y, 0.5).with_scale(Vec3::splat(r)),
        ));
    }
    reservoir_id
}

pub fn spawn_scrap_heap(
    commands: &mut Commands,
    cfg: &GameConfig,
    pos: Vec2,
    amount: f32,
) -> Entity {
    spawn_scrap_heap_in_patch(commands, cfg, pos, amount, 0)
}

pub fn spawn_scrap_heap_in_patch(
    commands: &mut Commands,
    cfg: &GameConfig,
    pos: Vec2,
    amount: f32,
    patch_id: u32,
) -> Entity {
    let r = cfg.map.scrap_heap_radius;
    commands
        .spawn((
            MatchEntity,
            ScrapHeap {
                remaining: amount,
                max_scrap: amount,
                patch_id,
            },
            BodyRadius(r),
            Transform::from_xyz(pos.x, pos.y, 0.5).with_scale(Vec3::splat(r)),
        ))
        .id()
}

pub fn spawn_forest_tile(
    commands: &mut Commands,
    cfg: &GameConfig,
    pos: Vec2,
    amount: f32,
) -> Entity {
    spawn_forest_tile_in_patch(commands, cfg, pos, amount, 0)
}

pub fn spawn_forest_tile_in_patch(
    commands: &mut Commands,
    cfg: &GameConfig,
    pos: Vec2,
    amount: f32,
    patch_id: u32,
) -> Entity {
    let r = cfg.map.forest_tile_radius;
    commands
        .spawn((
            MatchEntity,
            ForestTile {
                remaining: amount,
                max_wood: amount,
                patch_id,
            },
            BodyRadius(r),
            Transform::from_xyz(pos.x, pos.y, 0.55).with_scale(Vec3::splat(r)),
        ))
        .id()
}

pub fn spawn_resource_pile(
    commands: &mut Commands,
    cfg: &GameConfig,
    kind: ResourceKind,
    amount: f32,
    cell: (i32, i32),
) -> Entity {
    let pos = build_grid_to_world(cell.0, cell.1, cfg);
    let r = cfg.map.build_grid_size * 0.34;
    commands
        .spawn((
            MatchEntity,
            ResourcePile::from_single(kind, amount, cell),
            BodyRadius(r),
            Transform::from_xyz(pos.x, pos.y, 1.2).with_scale(Vec3::splat(r)),
        ))
        .id()
}

/// Spawns a multi-resource wreckage scrap pile at `pos` left behind by a destroyed drone or building.
pub fn spawn_wreckage_pile(
    commands: &mut Commands,
    cfg: &GameConfig,
    pos: Vec2,
    amounts: [f32; ResourceKind::COUNT],
) -> Option<Entity> {
    let cell = world_to_build_grid(pos, cfg);
    let pile = ResourcePile::from_amounts(amounts, cell, true);
    if pile.amount <= 0.05 {
        return None;
    }
    let clamped = clamp_to_map(pos, cfg, 16.0);
    let r = cfg.map.build_grid_size * 0.36;
    Some(
        commands
            .spawn((
                MatchEntity,
                pile,
                BodyRadius(r),
                Transform::from_xyz(clamped.x, clamped.y, 1.2).with_scale(Vec3::splat(r)),
            ))
            .id(),
    )
}

/// Rolls randomized scrap pile contents for a destroyed drone (guaranteed metal + probabilistic
/// build parts and inventory/ammo contents).
pub fn roll_drone_wreckage(
    kind: DroneKind,
    inv: Option<&Inventory>,
    combat: Option<&CombatUnit>,
    cfg: &GameConfig,
    rng: &mut impl RngExt,
) -> [f32; ResourceKind::COUNT] {
    let mut amounts = [0.0f32; ResourceKind::COUNT];
    let stats = kind.stats(cfg);
    let min_f = cfg.health.wreckage_metal_min_frac.clamp(0.05, 1.0);
    let max_f = cfg.health.wreckage_metal_max_frac.clamp(min_f, 1.0);
    let base_metal = stats.metal_cost.max(12.0);
    let metal = (base_metal * rng.random_range(min_f..=max_f))
        .round()
        .max(4.0);
    amounts[ResourceKind::Metal.index()] += metal;

    if (stats.battery_pack_cost >= 1.0 || kind.uses_battery_packs())
        && rng.random::<f32>() < cfg.health.wreckage_battery_chance.clamp(0.0, 1.0)
    {
        amounts[ResourceKind::BatteryPack.index()] += 1.0;
    }
    if stats.armor_plate_cost >= 1.0
        && rng.random::<f32>() < cfg.health.wreckage_other_resource_chance.clamp(0.0, 1.0)
    {
        let plates = (stats.armor_plate_cost * rng.random_range(0.25..=0.55))
            .round()
            .max(1.0);
        amounts[ResourceKind::ArmorPlate.index()] += plates;
    }
    if stats.copper_wire_cost >= 1.0
        && rng.random::<f32>() < cfg.health.wreckage_other_resource_chance.clamp(0.0, 1.0)
    {
        let wire = (stats.copper_wire_cost * rng.random_range(0.25..=0.55))
            .round()
            .max(1.0);
        amounts[ResourceKind::CopperWire.index()] += wire;
    }
    if let Some(inv) = inv {
        for &rk in &ResourceKind::ALL {
            let amt = inv.amount(rk);
            if amt >= 1.0
                && rng.random::<f32>() < cfg.health.wreckage_inventory_keep_chance.clamp(0.0, 1.0)
            {
                let kept = (amt * rng.random_range(0.30..=0.70)).round().max(1.0);
                amounts[rk.index()] += kept;
            }
        }
    }
    if let Some(c) = combat
        && c.ammo >= 1.0
        && rng.random::<f32>() < cfg.health.wreckage_inventory_keep_chance.clamp(0.0, 1.0)
    {
        let kept = (c.ammo * rng.random_range(0.25..=0.60)).round().max(1.0);
        amounts[c.ammo_kind.index()] += kept;
    }
    amounts
}

/// Rolls randomized scrap pile contents for a destroyed building (guaranteed metal + probabilistic
/// build parts and stored inventory contents).
pub fn roll_building_wreckage(
    kind: BuildingKind,
    inv: Option<&Inventory>,
    cfg: &GameConfig,
    rng: &mut impl RngExt,
) -> [f32; ResourceKind::COUNT] {
    let mut amounts = [0.0f32; ResourceKind::COUNT];
    if kind == BuildingKind::Trench {
        return amounts;
    }
    let stats = kind.stats(cfg);
    let min_f = cfg.health.wreckage_metal_min_frac.clamp(0.05, 1.0);
    let max_f = cfg.health.wreckage_metal_max_frac.clamp(min_f, 1.0);
    let base_metal = stats.metal_cost.max(4.0);
    let metal = (base_metal * rng.random_range(min_f..=max_f))
        .round()
        .max(2.0);
    amounts[ResourceKind::Metal.index()] += metal;

    if stats.copper_wire_cost >= 1.0
        && rng.random::<f32>() < cfg.health.wreckage_other_resource_chance.clamp(0.0, 1.0)
    {
        let wire = (stats.copper_wire_cost * rng.random_range(0.30..=0.65))
            .round()
            .max(1.0);
        amounts[ResourceKind::CopperWire.index()] += wire;
    }
    if let Some(inv) = inv {
        for &rk in &ResourceKind::ALL {
            let amt = inv.amount(rk);
            if amt >= 1.0
                && rng.random::<f32>() < cfg.health.wreckage_inventory_keep_chance.clamp(0.0, 1.0)
            {
                let kept = (amt * rng.random_range(0.25..=0.60)).round().max(1.0);
                amounts[rk.index()] += kept;
            }
        }
    }
    amounts
}

pub fn spawn_ore_deposit(
    commands: &mut Commands,
    cfg: &GameConfig,
    pos: Vec2,
    amount: f32,
) -> Entity {
    spawn_ore_deposit_in_patch(commands, cfg, pos, amount, 0)
}

pub fn spawn_ore_deposit_in_patch(
    commands: &mut Commands,
    cfg: &GameConfig,
    pos: Vec2,
    amount: f32,
    patch_id: u32,
) -> Entity {
    let r = cfg.map.ore_deposit_radius;
    commands
        .spawn((
            MatchEntity,
            OreDeposit {
                remaining: amount,
                max_ore: amount,
                patch_id,
            },
            BodyRadius(r),
            Transform::from_xyz(pos.x, pos.y, 0.5).with_scale(Vec3::splat(r)),
        ))
        .id()
}

pub fn spawn_drone(
    commands: &mut Commands,
    cfg: &GameConfig,
    faction: Faction,
    kind: DroneKind,
    pos: Vec2,
) -> Entity {
    let max_p = kind.stats(cfg).max_power;
    spawn_drone_with_initial_power(commands, cfg, faction, kind, pos, max_p)
}

pub fn spawn_drone_with_initial_power(
    commands: &mut Commands,
    cfg: &GameConfig,
    faction: Faction,
    kind: DroneKind,
    pos: Vec2,
    initial_power: f32,
) -> Entity {
    let stats = kind.stats(cfg);
    let z = if kind == DroneKind::Hub {
        4.0
    } else if kind.is_combat() {
        3.5
    } else if kind.is_aerial() {
        AERIAL_GROUND_Z
    } else {
        3.0
    };

    let mut inv = if kind == DroneKind::Supply {
        let mut supply_inv = if stats.battery_pack_capacity > 0.0 {
            Inventory::new_with_dedicated(
                stats.storage_capacity,
                &[(ResourceKind::BatteryPack, stats.battery_pack_capacity)],
            )
        } else {
            Inventory::new(stats.storage_capacity)
        };
        supply_inv.set_allowed_slice(&ResourceKind::ACTIVE_SUPPLY_TYPES);
        supply_inv
    } else if kind == DroneKind::Hub && stats.battery_pack_capacity > 0.0 {
        Inventory::new_with_dedicated(
            stats.storage_capacity,
            &[(ResourceKind::BatteryPack, stats.battery_pack_capacity)],
        )
    } else if kind == DroneKind::Apc {
        Inventory::new(0.0)
    } else {
        Inventory::new(stats.storage_capacity)
    };
    if kind == DroneKind::Hub {
        inv.add_unfiltered(ResourceKind::Metal, stats.starting_metal);
        if stats.starting_battery_packs > 0.0 {
            inv.add_unfiltered(ResourceKind::BatteryPack, stats.starting_battery_packs);
        }
        if stats.starting_light_ammo > 0.0 {
            inv.add_unfiltered(ResourceKind::LightAmmo, stats.starting_light_ammo);
        }
        if stats.starting_copper_wire > 0.0 {
            inv.add_unfiltered(ResourceKind::CopperWire, stats.starting_copper_wire);
        }
    }

    let (spawn_pos, body_radius, scale) = if kind == DroneKind::Hub {
        let half = hub_half_extents(cfg);
        (
            snap_hub_to_grid(pos, cfg),
            half.x.max(half.y),
            Vec3::new((half.x - 2.0).max(4.0), (half.y - 2.0).max(4.0), 1.0),
        )
    } else {
        (pos, stats.body_radius, Vec3::splat(stats.body_radius))
    };

    let init_kin = UnitKinematics::facing_for_faction(faction);
    let init_rot = if kind == DroneKind::Hub || kind.is_aerial() {
        Quat::IDENTITY
    } else {
        Quat::from_rotation_z(init_kin.facing)
    };
    let mut entity_cmd = commands.spawn((
        MatchEntity,
        faction,
        Drone { kind },
        Health::new(stats.max_health),
        inv,
        VisionRadius(stats.vision_radius),
        BodyRadius(body_radius),
        MovementFlag::default(),
        NavPath::default(),
        Transform::from_xyz(spawn_pos.x, spawn_pos.y, z)
            .with_rotation(init_rot)
            .with_scale(scale),
    ));
    if kind.is_ground_unit() {
        entity_cmd.insert(init_kin);
    }

    if kind.uses_diesel() {
        entity_cmd.insert(Fuel {
            current: initial_power.clamp(0.0, stats.max_power),
            max: stats.max_power,
        });
    } else {
        entity_cmd.insert(Power {
            current: initial_power.clamp(0.0, stats.max_power),
            max: stats.max_power,
        });
    }

    if kind == DroneKind::Hub {
        entity_cmd.insert((
            HubState::default(),
            ProductionPaused::default(),
            BodyHalfExtents(hub_half_extents(cfg)),
        ));
    } else if kind == DroneKind::Ifv {
        entity_cmd.insert((
            CombatUnit::new(kind, stats.storage_capacity),
            TroopCarrier::new(stats.troop_capacity.max(8)),
        ));
    } else if kind.is_combat() {
        entity_cmd.insert(CombatUnit::new(kind, stats.storage_capacity));
    } else if kind.is_aerial() {
        entity_cmd.insert((AerialFlight::new(spawn_pos), AerialTask::default()));
    } else if kind == DroneKind::Worker {
        entity_cmd.insert((WorkerTask::default(), WorkerFocus::default()));
    } else if kind == DroneKind::Tanker {
        entity_cmd.insert((
            WorkerTask::default(),
            FluidStorage::new(stats.fluid_capacity),
        ));
    } else if kind == DroneKind::Apc {
        entity_cmd.insert((
            WorkerTask::default(),
            TroopCarrier::new(stats.troop_capacity.max(8)),
            MountedWeapon::new(
                kind.ammo_kind().unwrap_or(ResourceKind::LightShell),
                stats.storage_capacity,
            ),
        ));
    } else {
        entity_cmd.insert(WorkerTask::default());
    }

    if kind.is_anti_air(cfg) {
        entity_cmd.insert(AntiAir);
    }

    entity_cmd.id()
}

pub fn spawn_construction_site(
    commands: &mut Commands,
    cfg: &GameConfig,
    queue_counter: &mut BuildQueueCounter,
    faction: Faction,
    kind: BuildingKind,
    pos: Vec2,
) -> Entity {
    spawn_construction_site_with_rotation(commands, cfg, queue_counter, faction, kind, pos, 0.0)
}

pub fn spawn_construction_site_with_rotation(
    commands: &mut Commands,
    cfg: &GameConfig,
    queue_counter: &mut BuildQueueCounter,
    faction: Faction,
    kind: BuildingKind,
    pos: Vec2,
    rotation: f32,
) -> Entity {
    let stats = kind.stats(cfg);
    let half = kind.half_extents(cfg);
    let pos = snap_building_to_grid(pos, kind, cfg);
    let scale = if kind == BuildingKind::Trench {
        Vec3::splat(stats.radius)
    } else if kind == BuildingKind::PowerPole {
        Vec3::splat(stats.radius.min(half.x - 4.0).max(6.0))
    } else if kind == BuildingKind::Road {
        // Exact full 1x1 cell scale so consecutive road tiles butt flush with zero dark seams
        Vec3::new(half.x, half.y, 1.0)
    } else {
        Vec3::new((half.x - 2.0).max(4.0), (half.y - 2.0).max(4.0), 1.0)
    };

    commands
        .spawn((
            MatchEntity,
            faction,
            ConstructionSite {
                kind,
                queue_order: queue_counter.next_id(),
                metal_required: stats.metal_cost,
                metal_delivered: 0.0,
                copper_wire_required: stats.copper_wire_cost,
                copper_wire_delivered: 0.0,
                work_done: 0.0,
                work_required: stats.build_time,
                rotation,
                cancelled: false,
            },
            Health::new((stats.max_health * 0.25).max(30.0)),
            BodyRadius(half.x.max(half.y)),
            BodyHalfExtents(half),
            Transform::from_xyz(pos.x, pos.y, 1.5)
                .with_rotation(Quat::from_rotation_z(rotation))
                .with_scale(scale),
        ))
        .id()
}

pub fn spawn_transport_line_site(
    commands: &mut Commands,
    cfg: &GameConfig,
    queue_counter: &mut BuildQueueCounter,
    faction: Faction,
    line_id: u64,
    order: usize,
    cell: (i32, i32),
) -> Entity {
    let pos = build_grid_to_world(cell.0, cell.1, cfg);
    let e = spawn_construction_site_with_rotation(
        commands,
        cfg,
        queue_counter,
        faction,
        BuildingKind::TransportLine,
        pos,
        0.0,
    );
    commands.entity(e).try_insert(TransportLineTile {
        line_id,
        order,
        cell,
    });
    e
}

pub fn spawn_completed_transport_line_tile(
    commands: &mut Commands,
    cfg: &GameConfig,
    faction: Faction,
    line_id: u64,
    order: usize,
    cell: (i32, i32),
) -> Entity {
    let pos = build_grid_to_world(cell.0, cell.1, cfg);
    let e = spawn_completed_building_with_rotation(
        commands,
        cfg,
        faction,
        BuildingKind::TransportLine,
        pos,
        0.0,
    );
    commands.entity(e).try_insert(TransportLineTile {
        line_id,
        order,
        cell,
    });
    e
}

pub fn spawn_water_pump_site(
    commands: &mut Commands,
    cfg: &GameConfig,
    queue_counter: &mut BuildQueueCounter,
    faction: Faction,
    pump: WaterPumpState,
) -> Entity {
    let stats = BuildingKind::WaterPump.stats(cfg);
    let half = pump.half_extents(cfg);
    let pos = pump.world_center(cfg);
    let scale = Vec3::new((half.x - 2.0).max(4.0), (half.y - 2.0).max(4.0), 1.0);
    commands
        .spawn((
            MatchEntity,
            faction,
            ConstructionSite {
                kind: BuildingKind::WaterPump,
                queue_order: queue_counter.next_id(),
                metal_required: stats.metal_cost,
                metal_delivered: 0.0,
                copper_wire_required: stats.copper_wire_cost,
                copper_wire_delivered: 0.0,
                work_done: 0.0,
                work_required: stats.build_time,
                rotation: 0.0,
                cancelled: false,
            },
            pump,
            Health::new((stats.max_health * 0.25).max(30.0)),
            BodyRadius(half.x.max(half.y)),
            BodyHalfExtents(half),
            Transform::from_xyz(pos.x, pos.y, 1.5).with_scale(scale),
        ))
        .id()
}

pub fn spawn_completed_water_pump(
    commands: &mut Commands,
    cfg: &GameConfig,
    faction: Faction,
    pump: WaterPumpState,
) -> Entity {
    let half = pump.half_extents(cfg);
    let pos = pump.world_center(cfg);
    let scale = Vec3::new((half.x - 2.0).max(4.0), (half.y - 2.0).max(4.0), 1.0);
    let e = spawn_completed_building_with_rotation(
        commands,
        cfg,
        faction,
        BuildingKind::WaterPump,
        pos,
        0.0,
    );
    commands.entity(e).try_insert((
        pump,
        BodyRadius(half.x.max(half.y)),
        BodyHalfExtents(half),
        Transform::from_xyz(pos.x, pos.y, 2.0).with_scale(scale),
    ));
    e
}

pub fn spawn_pipe_site(
    commands: &mut Commands,
    cfg: &GameConfig,
    queue_counter: &mut BuildQueueCounter,
    faction: Faction,
    cell: (i32, i32),
) -> Entity {
    let pos = build_grid_to_world(cell.0, cell.1, cfg);
    let e = spawn_construction_site_with_rotation(
        commands,
        cfg,
        queue_counter,
        faction,
        BuildingKind::Pipe,
        pos,
        0.0,
    );
    commands.entity(e).try_insert(PipeTile { cell });
    e
}

pub fn spawn_completed_pipe(
    commands: &mut Commands,
    cfg: &GameConfig,
    faction: Faction,
    cell: (i32, i32),
) -> Entity {
    let pos = build_grid_to_world(cell.0, cell.1, cfg);
    let e = spawn_completed_building_with_rotation(
        commands,
        cfg,
        faction,
        BuildingKind::Pipe,
        pos,
        0.0,
    );
    commands.entity(e).try_insert(PipeTile { cell });
    e
}

pub fn spawn_road_site(
    commands: &mut Commands,
    cfg: &GameConfig,
    queue_counter: &mut BuildQueueCounter,
    faction: Faction,
    cell: (i32, i32),
) -> Entity {
    let pos = build_grid_to_world(cell.0, cell.1, cfg);
    let e = spawn_construction_site_with_rotation(
        commands,
        cfg,
        queue_counter,
        faction,
        BuildingKind::Road,
        pos,
        0.0,
    );
    commands.entity(e).try_insert(RoadTile { cell });
    e
}

pub fn spawn_completed_road(
    commands: &mut Commands,
    cfg: &GameConfig,
    faction: Faction,
    cell: (i32, i32),
) -> Entity {
    let pos = build_grid_to_world(cell.0, cell.1, cfg);
    let e = spawn_completed_building_with_rotation(
        commands,
        cfg,
        faction,
        BuildingKind::Road,
        pos,
        0.0,
    );
    commands.entity(e).try_insert(RoadTile { cell });
    e
}

pub fn spawn_power_pole_site(
    commands: &mut Commands,
    cfg: &GameConfig,
    queue_counter: &mut BuildQueueCounter,
    faction: Faction,
    node: PowerPoleNode,
) -> Entity {
    let pos = build_grid_to_world(node.cell.0, node.cell.1, cfg);
    let e = spawn_construction_site_with_rotation(
        commands,
        cfg,
        queue_counter,
        faction,
        BuildingKind::PowerPole,
        pos,
        0.0,
    );
    commands.entity(e).try_insert(node);
    e
}

pub fn spawn_completed_power_pole(
    commands: &mut Commands,
    cfg: &GameConfig,
    faction: Faction,
    node: PowerPoleNode,
) -> Entity {
    let pos = build_grid_to_world(node.cell.0, node.cell.1, cfg);
    let e = spawn_completed_building_with_rotation(
        commands,
        cfg,
        faction,
        BuildingKind::PowerPole,
        pos,
        0.0,
    );
    commands.entity(e).try_insert(node);
    e
}

pub fn spawn_pumpjack_site(
    commands: &mut Commands,
    cfg: &GameConfig,
    queue_counter: &mut BuildQueueCounter,
    faction: Faction,
    pumpjack: PumpjackState,
) -> Entity {
    let pos = build_grid_to_world(pumpjack.cell.0, pumpjack.cell.1, cfg);
    let e = spawn_construction_site_with_rotation(
        commands,
        cfg,
        queue_counter,
        faction,
        BuildingKind::Pumpjack,
        pos,
        0.0,
    );
    commands.entity(e).try_insert(pumpjack);
    e
}

pub fn spawn_completed_pumpjack(
    commands: &mut Commands,
    cfg: &GameConfig,
    faction: Faction,
    pumpjack: PumpjackState,
) -> Entity {
    let pos = build_grid_to_world(pumpjack.cell.0, pumpjack.cell.1, cfg);
    let e = spawn_completed_building_with_rotation(
        commands,
        cfg,
        faction,
        BuildingKind::Pumpjack,
        pos,
        0.0,
    );
    commands.entity(e).try_insert(pumpjack);
    e
}

pub fn spawn_completed_building(
    commands: &mut Commands,
    cfg: &GameConfig,
    faction: Faction,
    kind: BuildingKind,
    pos: Vec2,
) -> Entity {
    spawn_completed_building_with_rotation(commands, cfg, faction, kind, pos, 0.0)
}

pub fn spawn_completed_building_with_rotation(
    commands: &mut Commands,
    cfg: &GameConfig,
    faction: Faction,
    kind: BuildingKind,
    pos: Vec2,
    rotation: f32,
) -> Entity {
    let stats = kind.stats(cfg);
    let half = kind.half_extents(cfg);
    let z = match kind {
        BuildingKind::Road => 0.35,
        BuildingKind::Trench => 1.0,
        BuildingKind::Pipe => 1.05,
        BuildingKind::TransportLine => 1.1,
        BuildingKind::PowerPole => 2.2,
        _ => 2.0,
    };
    let scale = if kind == BuildingKind::Trench {
        Vec3::splat(stats.radius)
    } else if kind == BuildingKind::PowerPole {
        Vec3::splat(stats.radius.min(half.x - 4.0).max(6.0))
    } else if kind == BuildingKind::Road {
        // Exact full 1x1 cell scale so consecutive road tiles butt flush with zero dark seams
        Vec3::new(half.x, half.y, 1.0)
    } else {
        Vec3::new((half.x - 2.0).max(4.0), (half.y - 2.0).max(4.0), 1.0)
    };

    let mut inv = match kind {
        BuildingKind::Smelter => Inventory::new_producer(
            ResourceKind::Ore,
            stats.input_capacity,
            stats.output_capacity,
        ),
        BuildingKind::RecyclingPlant => Inventory::new_producer(
            ResourceKind::Scrap,
            stats.input_capacity,
            stats.output_capacity,
        ),
        BuildingKind::Factory => Inventory::new_multi_input_producer(
            &[
                ResourceKind::Metal,
                ResourceKind::CopperWire,
                ResourceKind::Lead,
                ResourceKind::SingleBaseGunpowder,
            ],
            stats.input_capacity,
            stats.output_capacity,
        ),
        BuildingKind::PowerPlant => {
            let mut pp_inv = Inventory::new(stats.storage_capacity);
            pp_inv.set_allowed_slice(&[ResourceKind::Wood]);
            pp_inv
        }
        BuildingKind::OilRefinery => {
            let mut or_inv = Inventory::new(stats.output_capacity.max(stats.storage_capacity));
            or_inv.set_domain_slice(&[ResourceKind::Sulfur]);
            or_inv
        }
        BuildingKind::ChemicalPlant => Inventory::new_multi_input_producer(
            &[ResourceKind::Sulfur],
            stats.input_capacity.max(60.0),
            stats.output_capacity.max(60.0),
        ),
        _ => Inventory::new(stats.storage_capacity),
    };
    if kind == BuildingKind::AmmoDepot {
        inv.set_domain_slice(&ResourceKind::AMMO_TYPES);
    } else if kind == BuildingKind::SupplyCache {
        inv.set_allowed_slice(&ResourceKind::SUPPLY_CACHE_TYPES);
    }

    let mut cmd = commands.spawn((
        MatchEntity,
        faction,
        Building { kind },
        Health::new(stats.max_health),
        PowerStatus::default(),
        inv,
        VisionRadius(stats.vision_radius),
        BodyRadius(half.x.max(half.y)),
        BodyHalfExtents(half),
        Transform::from_xyz(pos.x, pos.y, z)
            .with_rotation(Quat::from_rotation_z(rotation))
            .with_scale(scale),
    ));

    if kind.is_anti_air(cfg) {
        cmd.insert(AntiAir);
    }

    match kind {
        BuildingKind::Smelter => {
            cmd.insert((SmelterState { progress: 0.0 }, ProductionPaused::default()));
        }
        BuildingKind::RecyclingPlant => {
            cmd.insert((RecyclingPlantState::default(), ProductionPaused::default()));
        }
        BuildingKind::Factory => {
            let init_filter = FactoryState::default()
                .effective_recipe()
                .and_then(|r| r.required_fluid(cfg))
                .map(|(fk, _)| fk);
            cmd.insert((
                FactoryState::default(),
                ProductionPaused::default(),
                FluidStorage::new_filtered(stats.fluid_capacity, init_filter),
            ));
        }
        BuildingKind::FuelingStation => {
            cmd.insert((
                FluidStorage::new_filtered(stats.fluid_capacity, Some(FluidKind::Diesel)),
                FuelingStationState::default(),
            ));
        }
        BuildingKind::LaunchStation => {
            cmd.insert(LaunchStationState::default());
        }
        BuildingKind::DroneCenter => {
            cmd.insert((DroneCenterState::default(), ProductionPaused::default()));
        }
        BuildingKind::PowerPlant => {
            cmd.insert((
                PowerPlantState {
                    brine_cap: stats.fluid_capacity.max(10.0),
                    ..Default::default()
                },
                ProductionPaused::default(),
            ));
        }
        BuildingKind::Pumpjack => {
            cmd.insert(PumpjackState::new(world_to_build_grid(pos, cfg), 0));
        }
        BuildingKind::StorageTank => {
            cmd.insert((
                FluidStorage::new(stats.fluid_capacity),
                StorageTankState::default(),
            ));
        }
        BuildingKind::OilRefinery => {
            cmd.insert((
                OilRefineryState::new(stats.fluid_capacity, stats.fluid_capacity),
                ProductionPaused::default(),
            ));
        }
        BuildingKind::ChemicalPlant => {
            cmd.insert((
                ChemicalPlantState::new(stats.fluid_capacity, stats.fluid_capacity),
                ProductionPaused::default(),
            ));
        }
        BuildingKind::Pipe => {
            cmd.insert(PipeTile {
                cell: world_to_build_grid(pos, cfg),
            });
        }
        BuildingKind::Road => {
            cmd.insert(RoadTile {
                cell: world_to_build_grid(pos, cfg),
            });
        }
        BuildingKind::PowerPole => {
            cmd.insert(PowerPoleNode::new(
                world_to_build_grid(pos, cfg),
                Vec::new(),
            ));
        }
        BuildingKind::ParkingStation => {
            cmd.insert(ParkingStationState::default());
        }
        BuildingKind::Trench => {
            cmd.insert(TrenchState::default());
        }
        _ => {}
    }

    cmd.id()
}

pub fn clamp_to_map(pos: Vec2, cfg: &GameConfig, margin: f32) -> Vec2 {
    let hw = cfg.map.width * 0.5 - margin;
    let hh = cfg.map.height * 0.5 - margin;
    Vec2::new(pos.x.clamp(-hw, hw), pos.y.clamp(-hh, hh))
}

/// Converts a world position into integer build-grid cell coordinates `(gx, gy)`.
pub fn world_to_build_grid(pos: Vec2, cfg: &GameConfig) -> (i32, i32) {
    let g = cfg.map.build_grid_size.max(8.0);
    let half_cols = ((cfg.map.width * 0.5) / g).floor() as i32;
    let half_rows = ((cfg.map.height * 0.5) / g).floor() as i32;
    let gx = (pos.x / g).floor() as i32;
    let gy = (pos.y / g).floor() as i32;
    (
        gx.clamp(-half_cols, half_cols - 1),
        gy.clamp(-half_rows, half_rows - 1),
    )
}

/// Converts integer build-grid cell coordinates `(gx, gy)` to the cell's world-space center.
pub fn build_grid_to_world(gx: i32, gy: i32, cfg: &GameConfig) -> Vec2 {
    let g = cfg.map.build_grid_size.max(8.0);
    Vec2::new((gx as f32 + 0.5) * g, (gy as f32 + 0.5) * g)
}

/// Snaps a world position to the center of the nearest valid build-grid cell.
pub fn snap_to_build_grid(pos: Vec2, cfg: &GameConfig) -> Vec2 {
    let (gx, gy) = world_to_build_grid(pos, cfg);
    build_grid_to_world(gx, gy, cfg)
}

/// Snaps the Hub's `(grid_w x grid_h)` footprint cleanly onto the build grid lines.
pub fn snap_hub_to_grid(pos: Vec2, cfg: &GameConfig) -> Vec2 {
    let g = cfg.map.build_grid_size.max(8.0);
    let gw = cfg.drones.hub.grid_w.max(2);
    let gh = cfg.drones.hub.grid_h.max(2);
    let half_w = gw as f32 * g * 0.5;
    let half_h = gh as f32 * g * 0.5;

    let max_x = (cfg.map.width * 0.5 - half_w).max(0.0);
    let max_y = (cfg.map.height * 0.5 - half_h).max(0.0);
    let cx = pos.x.clamp(-max_x, max_x);
    let cy = pos.y.clamp(-max_y, max_y);

    let sx = if gw % 2 == 1 {
        ((cx / g).floor() + 0.5) * g
    } else {
        (cx / g).round() * g
    };
    let sy = if gh % 2 == 1 {
        ((cy / g).floor() + 0.5) * g
    } else {
        (cy / g).round() * g
    };

    Vec2::new(sx.clamp(-max_x, max_x), sy.clamp(-max_y, max_y))
}

/// Snaps a building of kind `kind` (with grid dimensions `grid_w x grid_h`) so its edges
/// align cleanly with the build grid lines and stay within map bounds.
pub fn snap_building_to_grid(pos: Vec2, kind: BuildingKind, cfg: &GameConfig) -> Vec2 {
    let g = cfg.map.build_grid_size.max(8.0);
    let stats = kind.stats(cfg);
    let gw = stats.grid_w.max(1);
    let gh = stats.grid_h.max(1);
    let half_w = gw as f32 * g * 0.5;
    let half_h = gh as f32 * g * 0.5;

    let max_x = (cfg.map.width * 0.5 - half_w).max(0.0);
    let max_y = (cfg.map.height * 0.5 - half_h).max(0.0);
    let cx = pos.x.clamp(-max_x, max_x);
    let cy = pos.y.clamp(-max_y, max_y);

    let sx = if gw % 2 == 1 {
        ((cx / g).floor() + 0.5) * g
    } else {
        (cx / g).round() * g
    };
    let sy = if gh % 2 == 1 {
        ((cy / g).floor() + 0.5) * g
    } else {
        (cy / g).round() * g
    };

    Vec2::new(sx.clamp(-max_x, max_x), sy.clamp(-max_y, max_y))
}

/// Returns true if an axis-aligned building footprint at `pos` with `half` extents overlaps
/// any existing circular obstacle (ore, scrap, deployed Hub) or rectangular building/site footprint.
/// Adjacent buildings sharing a grid border are allowed.
pub fn overlaps_box_footprint(
    pos: Vec2,
    half: Vec2,
    circle_obstacles: impl IntoIterator<Item = (Vec2, f32)>,
    box_obstacles: impl IntoIterator<Item = (Vec2, Vec2)>,
) -> bool {
    for (op, or) in circle_obstacles {
        if box_signed_distance(op, pos, half) < or - 0.5 {
            return true;
        }
    }
    for (bp, bhalf) in box_obstacles {
        if (pos.x - bp.x).abs() < half.x + bhalf.x - 0.5
            && (pos.y - bp.y).abs() < half.y + bhalf.y - 0.5
        {
            return true;
        }
    }
    false
}

/// Computes an 8-connected grid-aligned trench line from `start` to `end`, returning
/// `(cell_world_center, rotation_radians)` pairs (capped at 40 segments per draw).
pub fn compute_trench_line(start: Vec2, end: Vec2, cfg: &GameConfig) -> Vec<(Vec2, f32)> {
    let (mut x0, mut y0) = world_to_build_grid(start, cfg);
    let (x1, y1) = world_to_build_grid(end, cfg);

    let start_w = build_grid_to_world(x0, y0, cfg);
    let end_w = build_grid_to_world(x1, y1, cfg);
    let delta = end_w - start_w;
    let angle = if delta.length_squared() > 0.01 {
        delta.y.atan2(delta.x)
    } else {
        0.0
    };

    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;

    let mut cells = Vec::new();
    let max_segments = 40usize;
    loop {
        cells.push((build_grid_to_world(x0, y0, cfg), angle));
        if (x0 == x1 && y0 == y1) || cells.len() >= max_segments {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
    cells
}

/// Computes an orthogonal 4-connected grid segment from `from` to `to` (excluding `from`,
/// including `to`), choosing horizontal-first if `horiz_first` is true else vertical-first.
pub fn compute_transport_line_segment_oriented(
    from: (i32, i32),
    to: (i32, i32),
    horiz_first: bool,
) -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    let mut x = from.0;
    let mut y = from.1;
    let sx = (to.0 - from.0).signum();
    let sy = (to.1 - from.1).signum();
    if horiz_first {
        while x != to.0 {
            x += sx;
            out.push((x, y));
        }
        while y != to.1 {
            y += sy;
            out.push((x, y));
        }
    } else {
        while y != to.1 {
            y += sy;
            out.push((x, y));
        }
        while x != to.0 {
            x += sx;
            out.push((x, y));
        }
    }
    out
}

/// Computes an orthogonal 4-connected grid segment from `from` to `to` (excluding `from`,
/// including `to`), moving along the longer axis first for clean 90-degree corners.
pub fn compute_transport_line_segment(from: (i32, i32), to: (i32, i32)) -> Vec<(i32, i32)> {
    let horiz_first = (to.0 - from.0).abs() >= (to.1 - from.1).abs();
    compute_transport_line_segment_oriented(from, to, horiz_first)
}

pub type GridCell = (i32, i32);

/// Computes the best orthogonal L-segment from `from` to `to` given a blocked-cell predicate:
/// uses the default longer-axis-first bend unless it hits a blocked cell and the alternate
/// bend is completely clear (e.g. bending left/right around a building at a line terminus).
/// Returns `(segment_cells, optional_elbow_waypoint)` where `optional_elbow_waypoint` is `Some`
/// when the alternate bend was chosen so callers locking waypoints preserve the exact clear bend.
pub fn compute_best_transport_line_segment(
    from: GridCell,
    to: GridCell,
    is_blocked: impl Fn(GridCell) -> bool,
) -> (Vec<GridCell>, Option<GridCell>) {
    let default_horiz = (to.0 - from.0).abs() >= (to.1 - from.1).abs();
    let primary = compute_transport_line_segment_oriented(from, to, default_horiz);
    if from.0 == to.0 || from.1 == to.1 || primary.iter().all(|&c| !is_blocked(c)) {
        return (primary, None);
    }
    let alt_horiz = !default_horiz;
    let alt = compute_transport_line_segment_oriented(from, to, alt_horiz);
    if alt.iter().all(|&c| !is_blocked(c)) {
        let elbow = if alt_horiz {
            (to.0, from.1)
        } else {
            (from.0, to.1)
        };
        return (alt, Some(elbow));
    }
    (primary, None)
}

/// Expands a sequence of locked grid waypoints (plus an optional live cursor terminus)
/// into a deduplicated, ordered list of 1x1 grid cells for a Transport Line.
pub fn build_transport_line_cells(
    waypoints: &[(i32, i32)],
    preview_end: Option<(i32, i32)>,
) -> Vec<(i32, i32)> {
    if waypoints.is_empty() {
        return preview_end.into_iter().collect();
    }
    let mut cells: Vec<(i32, i32)> = Vec::new();
    let mut seen: HashSet<(i32, i32)> = HashSet::new();
    let mut push_unique = |c: (i32, i32)| {
        if seen.insert(c) {
            cells.push(c);
        }
    };
    push_unique(waypoints[0]);
    for pair in waypoints.windows(2) {
        for c in compute_transport_line_segment(pair[0], pair[1]) {
            push_unique(c);
        }
    }
    if let Some(end) = preview_end
        && let Some(&last) = waypoints.last()
    {
        for c in compute_transport_line_segment(last, end) {
            push_unique(c);
        }
    }
    cells
}

/// Snaps an arbitrary build-grid cell to the bottom-left origin of its aligned
/// `chunk_size x chunk_size` road chunk (`2` for 2x2 roads, `4` for 4x4 roads).
pub fn snap_cell_to_road_chunk(cell: GridCell, chunk_size: i32) -> GridCell {
    let s = chunk_size.max(1);
    (cell.0.div_euclid(s) * s, cell.1.div_euclid(s) * s)
}

/// Expands a single `chunk_size x chunk_size` road chunk rooted at `origin` into its 1x1 grid cells.
pub fn expand_road_chunk_cells(origin: GridCell, chunk_size: i32) -> Vec<GridCell> {
    let s = chunk_size.max(1);
    let mut out = Vec::with_capacity((s * s) as usize);
    for dy in 0..s {
        for dx in 0..s {
            out.push((origin.0 + dx, origin.1 + dy));
        }
    }
    out
}

/// Computes the best orthogonal L-segment of `chunk_size x chunk_size` road chunk origins from
/// `from_origin` to `to_origin`, automatically picking the alternate bend if the primary bend hits
/// a blocked cell while the alternate bend is clear.
pub fn compute_best_road_chunk_segment(
    from_origin: GridCell,
    to_origin: GridCell,
    chunk_size: i32,
    is_cell_blocked: impl Fn(GridCell) -> bool,
) -> (Vec<GridCell>, Option<GridCell>) {
    let s = chunk_size.max(1);
    let q_from = (from_origin.0.div_euclid(s), from_origin.1.div_euclid(s));
    let q_to = (to_origin.0.div_euclid(s), to_origin.1.div_euclid(s));
    let (seg_q, elbow_q) = compute_best_transport_line_segment(q_from, q_to, |qc| {
        let orig = (qc.0 * s, qc.1 * s);
        expand_road_chunk_cells(orig, s)
            .into_iter()
            .any(&is_cell_blocked)
    });
    let origins = seg_q.into_iter().map(|qc| (qc.0 * s, qc.1 * s)).collect();
    let elbow = elbow_q.map(|qc| (qc.0 * s, qc.1 * s));
    (origins, elbow)
}

/// Expands a sequence of locked road chunk origins (plus an optional live cursor chunk origin)
/// into a deduplicated, ordered list of 1x1 build-grid cells covering all seamless `chunk_size x chunk_size`
/// chunks along the drawn road.
pub fn build_road_cells(
    chunk_waypoints: &[GridCell],
    preview_chunk_end: Option<GridCell>,
    chunk_size: i32,
) -> Vec<GridCell> {
    let s = chunk_size.max(1);
    let q_wps: Vec<GridCell> = chunk_waypoints
        .iter()
        .map(|&(x, y)| (x.div_euclid(s), y.div_euclid(s)))
        .collect();
    let q_end = preview_chunk_end.map(|(x, y)| (x.div_euclid(s), y.div_euclid(s)));
    let chunk_coords = build_transport_line_cells(&q_wps, q_end);
    let mut cells = Vec::with_capacity(chunk_coords.len() * (s * s) as usize);
    let mut seen: HashSet<GridCell> = HashSet::new();
    for qc in chunk_coords {
        let origin = (qc.0 * s, qc.1 * s);
        for c in expand_road_chunk_cells(origin, s) {
            if seen.insert(c) {
                cells.push(c);
            }
        }
    }
    cells
}

/// Returns true if placing a Trench segment at grid-snapped `pos` is blocked by a solid
/// obstacle (ore, non-trench building/site, deployed Hub) or an existing trench on the same cell.
pub fn is_trench_cell_blocked(
    pos: Vec2,
    cfg: &GameConfig,
    solid_obstacles: impl IntoIterator<Item = (Vec2, f32)>,
    existing_trenches: impl IntoIterator<Item = Vec2>,
) -> bool {
    let tr = cfg.buildings.trench.radius;
    if solid_obstacles
        .into_iter()
        .any(|(op, or)| pos.distance(op) < tr + or + 4.0)
    {
        return true;
    }
    let same_cell_dist = cfg.map.build_grid_size * 0.5;
    existing_trenches
        .into_iter()
        .any(|tp| pos.distance(tp) < same_cell_dist)
}

/// Returns true if a building or Hub footprint at `pos` would overlap any ore deposit.
pub fn overlaps_ore_deposit(
    pos: Vec2,
    footprint_radius: f32,
    ore_radius: f32,
    ore_positions: impl IntoIterator<Item = Vec2>,
) -> bool {
    let min_dist = footprint_radius + ore_radius + 6.0;
    ore_positions
        .into_iter()
        .any(|op| pos.distance(op) < min_dist)
}

/// Returns true if a building or Hub footprint at `pos` overlaps any existing obstacle
/// (buildings, construction sites, deployed Hubs, or ore deposits).
pub fn overlaps_any_obstacle(
    pos: Vec2,
    footprint_radius: f32,
    obstacles: impl IntoIterator<Item = (Vec2, f32)>,
) -> bool {
    obstacles
        .into_iter()
        .any(|(op, or)| pos.distance(op) < footprint_radius + or + 6.0)
}

/// Unified placement obstacle snapshot shared across UI placement, render previews, and AI.
#[derive(Clone, Debug, Default)]
pub struct PlacementObstacles {
    pub circles: Vec<(Vec2, f32)>,
    pub boxes: Vec<(Vec2, Vec2)>,
    pub trenches: Vec<Vec2>,
}

impl PlacementObstacles {
    pub fn can_place_building(&self, pos: Vec2, kind: BuildingKind, cfg: &GameConfig) -> bool {
        let half = kind.half_extents(cfg);
        !overlaps_box_footprint(
            pos,
            half,
            self.circles.iter().copied(),
            self.boxes.iter().copied(),
        )
    }

    pub fn can_place_trench(&self, pos: Vec2, cfg: &GameConfig) -> bool {
        let solid_circles = self
            .circles
            .iter()
            .copied()
            .chain(self.boxes.iter().map(|&(p, h)| (p, h.x.max(h.y))));
        !is_trench_cell_blocked(pos, cfg, solid_circles, self.trenches.iter().copied())
    }
}
