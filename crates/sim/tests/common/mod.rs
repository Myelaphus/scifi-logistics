use bevy::prelude::*;
use sim::SimPlugins;
use sim::config::GameConfig;
use sim::map::{
    build_grid_to_world, snap_building_to_grid, spawn_completed_building, spawn_completed_pipe,
    spawn_completed_power_pole, spawn_completed_water_pump, world_to_build_grid,
};
use sim::types::*;
use sim::water::spawn_water_body;
use std::time::Duration;

/// Builds a pure headless simulation Bevy `App` with deterministic 50ms fixed steps
/// and zero rendering or UI dependencies.
#[allow(dead_code)]
pub fn build_sim_app() -> App {
    build_sim_app_with_step(50)
}

/// Builds a pure headless simulation Bevy `App` advancing by a deterministic fixed delta per `update()`.
pub fn build_sim_app_with_step(step_ms: u64) -> App {
    let cfg = GameConfig::load_from_disk();
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            Duration::from_millis(step_ms),
        ))
        .insert_resource(cfg)
        .add_plugins(SimPlugins);
    app
}

/// Despawns any randomly generated terrain nodes (`WaterTile`, `ForestTile`, `OreDeposit`,
/// `ScrapHeap`) within `radius` of `center` so synthetic tests with hardcoded coordinates
/// never collide with procedural maps.
#[allow(dead_code)]
pub fn clear_procedural_terrain_near(app: &mut App, center: Vec2, radius: f32) {
    let mut to_despawn: Vec<Entity> = Vec::new();
    to_despawn.extend(
        app.world_mut()
            .query_filtered::<(Entity, &Transform), With<WaterTile>>()
            .iter(app.world())
            .filter(|(_, tf)| tf.translation.truncate().distance(center) < radius)
            .map(|(e, _)| e),
    );
    to_despawn.extend(
        app.world_mut()
            .query_filtered::<(Entity, &Transform), With<ForestTile>>()
            .iter(app.world())
            .filter(|(_, tf)| tf.translation.truncate().distance(center) < radius)
            .map(|(e, _)| e),
    );
    to_despawn.extend(
        app.world_mut()
            .query_filtered::<(Entity, &Transform), With<OreDeposit>>()
            .iter(app.world())
            .filter(|(_, tf)| tf.translation.truncate().distance(center) < radius)
            .map(|(e, _)| e),
    );
    to_despawn.extend(
        app.world_mut()
            .query_filtered::<(Entity, &Transform), With<ScrapHeap>>()
            .iter(app.world())
            .filter(|(_, tf)| tf.translation.truncate().distance(center) < radius)
            .map(|(e, _)| e),
    );
    to_despawn.extend(
        app.world_mut()
            .query_filtered::<(Entity, &Transform), With<OilWell>>()
            .iter(app.world())
            .filter(|(_, tf)| tf.translation.truncate().distance(center) < radius)
            .map(|(e, _)| e),
    );
    for e in to_despawn {
        app.world_mut().entity_mut(e).despawn();
    }
    if let Some(mut terrain) = app
        .world_mut()
        .get_resource_mut::<sim::cliffs::TerrainElevation>()
    {
        terrain.clear_near(center, radius);
    }
}

/// Spawns a complete working power station at `plant_pos` (fueled `PowerPlant` + adjacent
/// `WaterPump` on a 1-tile reservoir + `PowerPole`(s) at `pole_positions` linked in sequence)
/// so integration tests can power buildings under the full Water+Wood+PowerPole rules.
#[allow(dead_code)]
pub fn spawn_supplied_power_grid(
    app: &mut App,
    faction: Faction,
    plant_pos: Vec2,
    pole_positions: &[Vec2],
) -> Entity {
    let cfg = app.world().resource::<GameConfig>().clone();
    let snapped_pp = snap_building_to_grid(plant_pos, BuildingKind::PowerPlant, &cfg);
    let g = cfg.map.build_grid_size;
    // Plant is 2x2 centered on a grid intersection; place WaterPump directly north of its left tile
    let base_cell = world_to_build_grid(snapped_pp + Vec2::new(-g * 0.5, g * 0.5), &cfg);
    let land_cell = (base_cell.0, base_cell.1 + 1);
    let water_cell = (base_cell.0, base_cell.1 + 2);

    let mut wb = app.world().resource::<WaterBodies>().clone();
    let plant_e = {
        let mut commands = app.world_mut().commands();
        let body_id = spawn_water_body(&mut commands, &cfg, &mut wb, &[water_cell], 50_000.0);
        spawn_completed_water_pump(
            &mut commands,
            &cfg,
            faction,
            WaterPumpState::new(land_cell, water_cell, body_id),
        );
        let pp = spawn_completed_building(
            &mut commands,
            &cfg,
            faction,
            BuildingKind::PowerPlant,
            snapped_pp,
        );
        // Optional connecting pipe is not even needed since pump land_cell is directly adjacent to pp,
        // but keep a pipe tile helper available if callers ever offset them.
        let _ = spawn_completed_pipe;

        let pole_cells: Vec<(i32, i32)> = pole_positions
            .iter()
            .map(|&p| world_to_build_grid(p, &cfg))
            .collect();
        for (i, &cell) in pole_cells.iter().enumerate() {
            let mut links = Vec::new();
            if i > 0 {
                links.push(pole_cells[i - 1]);
            }
            if i + 1 < pole_cells.len() {
                links.push(pole_cells[i + 1]);
            }
            spawn_completed_power_pole(
                &mut commands,
                &cfg,
                faction,
                PowerPoleNode::new(cell, links),
            );
        }
        pp
    };
    *app.world_mut().resource_mut::<WaterBodies>() = wb;
    app.world_mut().flush();

    // Load generous Wood fuel into the PowerPlant so it stays powered throughout the test
    if let Some(mut inv) = app.world_mut().get_mut::<Inventory>(plant_e) {
        inv.capacity = inv.capacity.max(5000.0);
        inv.add_unfiltered(ResourceKind::Wood, 5000.0);
    }
    let _ = build_grid_to_world;
    plant_e
}
