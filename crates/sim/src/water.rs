use bevy::prelude::*;
use rand::RngExt;
use std::collections::HashSet;

use crate::config::GameConfig;
use crate::core::SimSet;
use crate::map::{MatchEntity, build_grid_to_world};
use crate::nav::{NavGrid, update_nav_grid};
use crate::types::{
    BodyHalfExtents, BodyRadius, WATER_DRY_EPS, WaterBodies, WaterTile, compute_water_basin_profile,
};

pub struct WaterPlugin;

impl Plugin for WaterPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<WaterBodies>().add_systems(
            FixedUpdate,
            sync_water_bodies
                .in_set(SimSet::Spatial)
                .before(update_nav_grid),
        );
    }
}

/// Generates a deterministic, organic, 4-connected body of water anchored at `anchor_cell`.
///
/// Uses higher neighbor-cohesion weighting than resource patches and fills enclosed 1-tile
/// dry pinholes so lakes form natural continuous basins that recede cleanly toward their center.
pub fn generate_water_body_cells(
    anchor_cell: (i32, i32),
    target_tiles: usize,
    occupied_cells: &HashSet<(i32, i32)>,
    keep_clear: &[(Vec2, f32)],
    cfg: &GameConfig,
    rng: &mut impl rand::Rng,
) -> Vec<(i32, i32)> {
    let target = target_tiles.max(1);
    // Keep wide navigable land corridors around map edges so lakes never seal off the map
    let margin = 240.0_f32.min(cfg.map.width * 0.2).min(cfg.map.height * 0.2);
    let hw = (cfg.map.width * 0.5 - margin).max(cfg.map.build_grid_size);
    let hh = (cfg.map.height * 0.5 - margin).max(cfg.map.build_grid_size);

    let is_valid = |cell: (i32, i32), selected: &HashSet<(i32, i32)>| -> bool {
        if occupied_cells.contains(&cell) || selected.contains(&cell) {
            return false;
        }
        let wpos = build_grid_to_world(cell.0, cell.1, cfg);
        if wpos.x.abs() > hw || wpos.y.abs() > hh {
            return false;
        }
        keep_clear.iter().all(|&(cp, cr)| wpos.distance(cp) >= cr)
    };

    let mut cells: Vec<(i32, i32)> = Vec::with_capacity(target + 8);
    let mut selected: HashSet<(i32, i32)> = HashSet::with_capacity(target + 8);
    if !is_valid(anchor_cell, &selected) {
        return cells;
    }
    cells.push(anchor_cell);
    selected.insert(anchor_cell);

    const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    while cells.len() < target {
        let mut candidates: Vec<(i32, i32)> = Vec::new();
        let mut seen_frontier: HashSet<(i32, i32)> = HashSet::new();
        for &(cx, cy) in &cells {
            for (dx, dy) in DIRS {
                let nb = (cx + dx, cy + dy);
                if !seen_frontier.insert(nb) || !is_valid(nb, &selected) {
                    continue;
                }
                let adj_count = DIRS
                    .iter()
                    .filter(|&&(ox, oy)| selected.contains(&(nb.0 + ox, nb.1 + oy)))
                    .count();
                let weight = match adj_count {
                    4 => 16,
                    3 => 10,
                    2 => 5,
                    _ => 1,
                };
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
        selected.insert(pick);
    }

    // Fill any 1-tile enclosed land pinholes (all 4 cardinal neighbors are water)
    let mut holes: Vec<(i32, i32)> = Vec::new();
    let mut checked: HashSet<(i32, i32)> = HashSet::new();
    for &(cx, cy) in &cells {
        for (dx, dy) in DIRS {
            let nb = (cx + dx, cy + dy);
            if !checked.insert(nb) || !is_valid(nb, &selected) {
                continue;
            }
            let surrounded = DIRS
                .iter()
                .all(|&(ox, oy)| selected.contains(&(nb.0 + ox, nb.1 + oy)));
            if surrounded {
                holes.push(nb);
            }
        }
    }
    for hole in holes {
        if selected.insert(hole) {
            cells.push(hole);
        }
    }

    cells
}

/// Spawns a complete body of water from grid `cells`, registers its aggregate `WaterBody` in
/// `water_bodies`, and spawns each submerged `WaterTile` entity on the build grid.
/// Returns the allocated `body_id` (`0` if `cells` is empty).
pub fn spawn_water_body(
    commands: &mut Commands,
    cfg: &GameConfig,
    water_bodies: &mut WaterBodies,
    cells: &[(i32, i32)],
    water_per_tile: f32,
) -> u32 {
    if cells.is_empty() {
        return 0;
    }
    let body_id = water_bodies.allocate_id();
    let profile = compute_water_basin_profile(body_id, cells, water_per_tile, cfg);
    let g = cfg.map.build_grid_size.max(8.0);
    let half = Vec2::splat(g * 0.5);

    water_bodies.register(profile.body);

    for tile in profile.tiles {
        commands.spawn((
            MatchEntity,
            WaterTile {
                body_id,
                cell: tile.cell,
                bed_elevation: tile.bed_elevation,
                remaining: tile.remaining,
                max_water: tile.remaining,
                depth_fraction: tile.depth_fraction,
            },
            BodyRadius(half.x),
            BodyHalfExtents(half),
            // Full 1x1 flush tile (Rectangle::new(2.0, 2.0) * half = exact build_grid_size)
            Transform::from_xyz(tile.pos.x, tile.pos.y, 0.25)
                .with_scale(Vec3::new(half.x, half.y, 1.0)),
        ));
    }

    body_id
}

/// Synchronizes `WaterTile` entities whenever any `WaterBody` is drained:
/// updates each tile's remaining volume and depth fraction from the body's water surface level,
/// despawns outer shoreline tiles that have dried out, and triggers an immediate `NavGrid` refresh
/// so newly exposed dry land becomes passable on the same tick.
pub fn sync_water_bodies(
    mut commands: Commands,
    mut water_bodies: ResMut<WaterBodies>,
    mut nav: ResMut<NavGrid>,
    mut tiles_q: Query<(Entity, &mut WaterTile)>,
) {
    let dirty_ids: HashSet<u32> = water_bodies
        .bodies
        .values()
        .filter(|b| b.dirty)
        .map(|b| b.id)
        .collect();
    if dirty_ids.is_empty() {
        return;
    }

    let mut active_counts: std::collections::HashMap<u32, usize> =
        dirty_ids.iter().map(|&id| (id, 0)).collect();
    let mut any_dried = false;

    for (entity, mut tile) in tiles_q.iter_mut() {
        if !dirty_ids.contains(&tile.body_id) {
            continue;
        }
        let Some(body) = water_bodies.bodies.get(&tile.body_id) else {
            continue;
        };
        let (rem, depth_frac) = body.tile_water_at(tile.bed_elevation);
        if rem <= WATER_DRY_EPS {
            tile.remaining = 0.0;
            tile.depth_fraction = 0.0;
            commands.entity(entity).try_despawn();
            any_dried = true;
        } else {
            tile.remaining = rem;
            tile.depth_fraction = depth_frac;
            *active_counts.entry(tile.body_id).or_insert(0) += 1;
        }
    }

    for id in dirty_ids {
        if let Some(body) = water_bodies.bodies.get_mut(&id) {
            body.active_tiles = active_counts.get(&id).copied().unwrap_or(0);
            if body.active_tiles == 0 {
                body.remaining = 0.0;
                body.surface_level = 0.0;
            }
            body.dirty = false;
        }
    }

    if any_dried {
        nav.refresh_timer = 999.0;
    }
}
