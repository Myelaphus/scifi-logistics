mod astar;
mod corridor;
mod grid;
mod hold_mask;
mod hpa;
mod hpa_search;
pub mod kinematics;
mod query;

#[cfg(test)]
mod tests;

use bevy::prelude::*;
use std::collections::HashMap;

use crate::cliffs::TerrainElevation;
use crate::config::GameConfig;
use crate::core::{MatchResetWorld, SimSet};
use crate::fog::{FogCellState, FogOfWar};
use crate::map::{build_grid_to_world, clamp_to_map};
use crate::perf::{PerfCollector, PerfScope};
use crate::types::*;

pub use corridor::{
    NavPath, steer_with_nav, steer_with_nav_budget, steer_with_nav_budgeted,
    steer_with_nav_filtered, steer_with_nav_weighted,
};
pub use grid::{NAV_CELL_SIZE, NavGrid};
pub use hold_mask::{HoldFrontMask, HoldFrontMaskCache};
pub use hpa::CHUNK_CELLS;
pub use kinematics::{AvoidanceQuery, compute_unit_avoidance, step_ground_kinematics, wrap_angle};

/// Sub-set within `SimSet::Spatial` for `update_nav_grid`, allowing `WaterPlugin` to order
/// before navigation grid refresh without overlapping timers.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct NavGridSet;

/// Per-faction fog-of-war-aware navigation grids.
///
/// Unexplored terrain (`FogCellState::Unexplored`) is treated as passable until discovered by a
/// faction's units or surveillance drones. As soon as new cliff faces, water tiles, or enemy
/// buildings are revealed, only the newly uncovered HPA* chunks are dirtied and rebuilt
/// incrementally, causing en-route units to replan around obstacles they actually discover.
/// Physical collision pushout (`resolve_collisions`) still uses the omniscient `NavGrid`.
#[derive(Resource)]
pub struct FactionNavGrids {
    pub blue: NavGrid,
    pub red: NavGrid,
    last_blue_explored: u64,
    last_red_explored: u64,
    last_terrain_version: u64,
    last_global_nav_version: u64,
    refresh_timer: f32,
}

impl FactionNavGrids {
    pub fn new(cfg: &GameConfig) -> Self {
        Self {
            blue: NavGrid::new(cfg),
            red: NavGrid::new(cfg),
            last_blue_explored: 0,
            last_red_explored: 0,
            last_terrain_version: 0,
            last_global_nav_version: 0,
            refresh_timer: 999.0,
        }
    }

    #[inline]
    pub fn for_faction(&self, faction: Faction) -> &NavGrid {
        match faction {
            Faction::Blue => &self.blue,
            Faction::Red => &self.red,
        }
    }

    #[inline]
    pub fn for_faction_mut(&mut self, faction: Faction) -> &mut NavGrid {
        match faction {
            Faction::Blue => &mut self.blue,
            Faction::Red => &mut self.red,
        }
    }
}

pub struct NavPlugin;

impl Plugin for NavPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<HoldFrontMaskCache>()
            .add_systems(Startup, init_nav_grid)
            .add_observer(on_match_reset_nav)
            .add_systems(
                FixedUpdate,
                update_nav_grid.in_set(SimSet::Spatial).in_set(NavGridSet),
            )
            .add_systems(
                FixedUpdate,
                update_faction_nav_grids
                    .in_set(SimSet::Environment)
                    .after(crate::fog::update_fog_of_war),
            )
            .add_systems(FixedUpdate, resolve_collisions.in_set(SimSet::Physics));
    }
}

fn init_nav_grid(mut commands: Commands, cfg: Res<GameConfig>) {
    commands.insert_resource(NavGrid::new(&cfg));
    commands.insert_resource(FactionNavGrids::new(&cfg));
}

fn on_match_reset_nav(
    _trigger: On<MatchResetWorld>,
    cfg: Res<GameConfig>,
    mut nav: ResMut<NavGrid>,
    mut faction_nav: ResMut<FactionNavGrids>,
    mut hold_masks: ResMut<HoldFrontMaskCache>,
) {
    *nav = NavGrid::new(&cfg);
    *faction_nav = FactionNavGrids::new(&cfg);
    hold_masks.clear();
}

type NavGridDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Transform,
        &'static BodyRadius,
        &'static Health,
        Option<&'static Power>,
        Option<&'static Fuel>,
        Option<&'static HubState>,
        Option<&'static WorkerTask>,
        Option<&'static AerialFlight>,
        Option<&'static CarriedBy>,
        Has<RailSnapped>,
    ),
    (With<Drone>, Without<EmbarkedIn>),
>;

#[allow(clippy::too_many_arguments)]
pub(crate) fn update_nav_grid(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    mut nav: ResMut<NavGrid>,
    bldgs_q: Query<(&Building, &Transform, &BodyRadius, Option<&BodyHalfExtents>)>,
    drones_q: NavGridDroneQuery,
    waters_q: Query<&WaterTile>,
    changed_water: Query<(), Changed<WaterTile>>,
    mut removed_water: RemovedComponents<WaterTile>,
    changed_roads: Query<(), Changed<RoadTile>>,
    mut removed_roads: RemovedComponents<RoadTile>,
    terrain: Option<Res<TerrainElevation>>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimNavGrid));
    let water_changed = !changed_water.is_empty() || removed_water.read().next().is_some();
    let roads_changed = !changed_roads.is_empty() || removed_roads.read().next().is_some();
    let terrain_changed = terrain
        .as_deref()
        .is_some_and(|t| t.version != nav.last_terrain_version);
    nav.refresh_timer += time.delta_secs();
    if !water_changed
        && !roads_changed
        && !terrain_changed
        && nav.has_built
        && nav.refresh_timer < 0.20
    {
        return;
    }
    nav.refresh_timer = 0.0;

    let mut static_circle_obstacles: Vec<(Vec2, f32)> = Vec::new();
    let mut dynamic_circle_obstacles: Vec<(Vec2, f32)> = Vec::new();
    let mut box_obstacles: Vec<(Vec2, Vec2)> = Vec::new();
    let mut road_cells_vec: Vec<(i32, i32)> = Vec::new();
    for (bldg, tf, br, half_opt) in bldgs_q.iter() {
        // Trenches, Transport Lines, Pipes, and Roads are passable ground structures, not solid walls.
        // RecyclingPlants and FuelingStations have a solid impassable 2x2 left structure
        // and 4 passable 1x1 bays on the right; LaunchStations have a solid impassable 1x2
        // left structure and 6 passable 1x1 launch pads on the right.
        if bldg.kind == BuildingKind::Road {
            road_cells_vec.push(crate::map::world_to_build_grid(
                tf.translation.truncate(),
                &cfg,
            ));
            continue;
        }
        if bldg.kind == BuildingKind::RecyclingPlant {
            box_obstacles.push(BuildingKind::recycling_solid_box(
                tf.translation.truncate(),
                &cfg,
            ));
        } else if bldg.kind == BuildingKind::FuelingStation {
            box_obstacles.push(BuildingKind::fueling_solid_box(
                tf.translation.truncate(),
                &cfg,
            ));
        } else if bldg.kind == BuildingKind::LaunchStation {
            box_obstacles.push(BuildingKind::launch_station_solid_box(
                tf.translation.truncate(),
                &cfg,
            ));
        } else if !matches!(
            bldg.kind,
            BuildingKind::Trench
                | BuildingKind::TransportLine
                | BuildingKind::Pipe
                | BuildingKind::Road
        ) {
            if let Some(half) = half_opt {
                box_obstacles.push((tf.translation.truncate(), half.0));
            } else {
                static_circle_obstacles.push((tf.translation.truncate(), br.0));
            }
        }
    }
    for (tf, br, health, power, fuel, hub, worker, aerial, carried, is_rail_snapped) in
        drones_q.iter()
    {
        if carried.is_some()
            || health.is_destroyed()
            || aerial.is_some_and(|af| af.is_airborne() || af.parked_on_pad)
        {
            continue;
        }
        let is_building_hub = hub.is_some_and(|h| h.mode == HubMode::Building);
        let is_immobile_drone = drone_is_offline(power, fuel)
            || health.is_disabled(&cfg.health)
            || worker.is_some_and(|w| matches!(w.state, WorkerBehavior::Parked(_)));

        if is_building_hub {
            box_obstacles.push((tf.translation.truncate(), hub_half_extents(&cfg)));
        } else if is_rail_snapped {
            static_circle_obstacles.push((tf.translation.truncate(), br.0));
        } else if is_immobile_drone {
            // Quantize transient disabled/offline/parked drone positions to 10px and keep them
            // in `dynamic_circle_obstacles` so local avoidance routes around them without churning
            // macro HPA* portals or invalidating the global `CorridorCache`.
            let p = tf.translation.truncate();
            let qp = Vec2::new((p.x / 10.0).round() * 10.0, (p.y / 10.0).round() * 10.0);
            dynamic_circle_obstacles.push((qp, br.0));
        }
    }
    let water_cells_vec: Option<Vec<(i32, i32)>> = if water_changed || !nav.has_built {
        Some(
            waters_q
                .iter()
                .filter(|w| w.remaining > WATER_DRY_EPS && !w.is_shallow_crossing)
                .map(|w| w.cell)
                .collect(),
        )
    } else {
        None
    };
    let cliff_slice: Option<&[(i32, i32)]> = if terrain_changed || !nav.has_built {
        if let Some(t) = terrain.as_deref() {
            nav.last_terrain_version = t.version;
            Some(&t.cliff_cells)
        } else {
            Some(&[])
        }
    } else {
        None
    };
    let crossing_cells_vec: Vec<(i32, i32)> = waters_q
        .iter()
        .filter(|w| w.remaining > WATER_DRY_EPS && w.is_shallow_crossing)
        .map(|w| w.cell)
        .collect();
    let ramp_slice: &[(i32, i32)] = terrain.as_deref().map_or(&[], |t| &t.ramp_cells);
    nav.rebuild_from_shapes_with_dynamic_and_terrain(
        &static_circle_obstacles,
        &box_obstacles,
        &dynamic_circle_obstacles,
        water_cells_vec.as_deref(),
        cliff_slice,
    );
    nav.set_surface_layers(&road_cells_vec, ramp_slice, &crossing_cells_vec);
}

type FactionNavBuildingQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static BodyRadius,
        Option<&'static BodyHalfExtents>,
    ),
>;

type FactionNavDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Transform,
        &'static BodyRadius,
        &'static Health,
        Option<&'static Power>,
        Option<&'static Fuel>,
        Option<&'static HubState>,
        Option<&'static WorkerTask>,
        Option<&'static AerialFlight>,
        Option<&'static CarriedBy>,
        Has<RailSnapped>,
    ),
    (With<Drone>, Without<EmbarkedIn>),
>;

#[allow(clippy::too_many_arguments)]
pub(crate) fn update_faction_nav_grids(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    fog: Res<FogOfWar>,
    global_nav: Res<NavGrid>,
    mut faction_nav: ResMut<FactionNavGrids>,
    bldgs_q: FactionNavBuildingQuery,
    drones_q: FactionNavDroneQuery,
    waters_q: Query<&WaterTile>,
    changed_water: Query<(), Changed<WaterTile>>,
    mut removed_water: RemovedComponents<WaterTile>,
    terrain: Option<Res<TerrainElevation>>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimNavGrid));
    let water_changed = !changed_water.is_empty() || removed_water.read().next().is_some();
    let terrain_ver = terrain.as_deref().map_or(0, |t| t.version);
    let terrain_changed = terrain_ver != faction_nav.last_terrain_version;
    let global_changed = global_nav.version != faction_nav.last_global_nav_version;
    let blue_fog_new = fog.blue_explored_version != faction_nav.last_blue_explored;
    let red_fog_new = fog.red_explored_version != faction_nav.last_red_explored;
    let unbuilt = !faction_nav.blue.has_built || !faction_nav.red.has_built;

    faction_nav.refresh_timer += time.delta_secs();
    let timer_due = faction_nav.refresh_timer >= 0.20;
    if !unbuilt
        && !water_changed
        && !terrain_changed
        && !global_changed
        && !blue_fog_new
        && !red_fog_new
        && !timer_due
    {
        return;
    }
    if timer_due {
        faction_nav.refresh_timer = 0.0;
    }
    faction_nav.last_terrain_version = terrain_ver;
    faction_nav.last_global_nav_version = global_nav.version;

    // Pre-collect active non-crossing water cells only when at least one faction needs a terrain scan.
    let need_blue_terrain = !faction_nav.blue.has_built
        || blue_fog_new
        || water_changed
        || terrain_changed
        || global_changed;
    let need_red_terrain = !faction_nav.red.has_built
        || red_fog_new
        || water_changed
        || terrain_changed
        || global_changed;
    let all_water: Vec<(i32, i32)> = if need_blue_terrain || need_red_terrain {
        waters_q
            .iter()
            .filter(|w| w.remaining > WATER_DRY_EPS && !w.is_shallow_crossing)
            .map(|w| w.cell)
            .collect()
    } else {
        Vec::new()
    };
    let all_crossings: Vec<(i32, i32)> = waters_q
        .iter()
        .filter(|w| w.remaining > WATER_DRY_EPS && w.is_shallow_crossing)
        .map(|w| w.cell)
        .collect();
    let all_cliffs: &[(i32, i32)] = terrain.as_deref().map_or(&[], |t| &t.cliff_cells);
    let all_ramps: &[(i32, i32)] = terrain.as_deref().map_or(&[], |t| &t.ramp_cells);

    for faction in [Faction::Blue, Faction::Red] {
        let need_terrain = match faction {
            Faction::Blue => need_blue_terrain,
            Faction::Red => need_red_terrain,
        };
        let is_known = |pos: Vec2| fog.state_at(faction, pos) != FogCellState::Unexplored;
        let is_visible_now = |pos: Vec2| fog.state_at(faction, pos) == FogCellState::Visible;

        let mut static_circles: Vec<(Vec2, f32)> = Vec::new();
        let mut dynamic_circles: Vec<(Vec2, f32)> = Vec::new();
        let mut boxes: Vec<(Vec2, Vec2)> = Vec::new();
        let mut known_roads: Vec<(i32, i32)> = Vec::new();

        for (bf, bldg, tf, br, half_opt) in bldgs_q.iter() {
            let pos = tf.translation.truncate();
            if *bf != faction && !is_known(pos) {
                continue;
            }
            if bldg.kind == BuildingKind::Road {
                known_roads.push(crate::map::world_to_build_grid(pos, &cfg));
                continue;
            }
            if bldg.kind == BuildingKind::RecyclingPlant {
                boxes.push(BuildingKind::recycling_solid_box(pos, &cfg));
            } else if bldg.kind == BuildingKind::FuelingStation {
                boxes.push(BuildingKind::fueling_solid_box(pos, &cfg));
            } else if bldg.kind == BuildingKind::LaunchStation {
                boxes.push(BuildingKind::launch_station_solid_box(pos, &cfg));
            } else if !matches!(
                bldg.kind,
                BuildingKind::Trench
                    | BuildingKind::TransportLine
                    | BuildingKind::Pipe
                    | BuildingKind::Road
            ) {
                if let Some(half) = half_opt {
                    boxes.push((pos, half.0));
                } else {
                    static_circles.push((pos, br.0));
                }
            }
        }

        for (df, tf, br, health, power, fuel, hub, worker, aerial, carried, is_rail_snapped) in
            drones_q.iter()
        {
            if carried.is_some()
                || health.is_destroyed()
                || aerial.is_some_and(|af| af.is_airborne() || af.parked_on_pad)
            {
                continue;
            }
            let pos = tf.translation.truncate();
            let is_building_hub = hub.is_some_and(|h| h.mode == HubMode::Building);
            let is_immobile_drone = drone_is_offline(power, fuel)
                || health.is_disabled(&cfg.health)
                || worker.is_some_and(|w| matches!(w.state, WorkerBehavior::Parked(_)));

            if is_building_hub {
                if *df == faction || is_known(pos) {
                    boxes.push((pos, hub_half_extents(&cfg)));
                }
            } else if is_rail_snapped {
                if *df == faction || is_visible_now(pos) {
                    static_circles.push((pos, br.0));
                }
            } else if is_immobile_drone && (*df == faction || is_visible_now(pos)) {
                let qp = Vec2::new((pos.x / 10.0).round() * 10.0, (pos.y / 10.0).round() * 10.0);
                dynamic_circles.push((qp, br.0));
            }
        }

        let revealed_water: Option<Vec<(i32, i32)>> = if need_terrain {
            Some(
                all_water
                    .iter()
                    .copied()
                    .filter(|&(gx, gy)| is_known(build_grid_to_world(gx, gy, &cfg)))
                    .collect(),
            )
        } else {
            None
        };
        let revealed_cliffs: Option<Vec<(i32, i32)>> = if need_terrain {
            Some(
                all_cliffs
                    .iter()
                    .copied()
                    .filter(|&(gx, gy)| is_known(build_grid_to_world(gx, gy, &cfg)))
                    .collect(),
            )
        } else {
            None
        };

        let revealed_ramps: Vec<(i32, i32)> = all_ramps
            .iter()
            .copied()
            .filter(|&(gx, gy)| is_known(build_grid_to_world(gx, gy, &cfg)))
            .collect();
        let revealed_crossings: Vec<(i32, i32)> = all_crossings
            .iter()
            .copied()
            .filter(|&(gx, gy)| is_known(build_grid_to_world(gx, gy, &cfg)))
            .collect();

        let fnav = faction_nav.for_faction_mut(faction);
        fnav.rebuild_from_shapes_with_dynamic_and_terrain(
            &static_circles,
            &boxes,
            &dynamic_circles,
            revealed_water.as_deref(),
            revealed_cliffs.as_deref(),
        );
        fnav.set_surface_layers(&known_roads, &revealed_ramps, &revealed_crossings);
    }

    faction_nav.last_blue_explored = fog.blue_explored_version;
    faction_nav.last_red_explored = fog.red_explored_version;
}

type CollisionBuildingQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Building,
        &'static Transform,
        &'static BodyRadius,
        Option<&'static BodyHalfExtents>,
    ),
    Without<Drone>,
>;

type CollisionDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Drone,
        &'static mut Transform,
        &'static BodyRadius,
        &'static Health,
        Option<&'static Power>,
        Option<&'static Fuel>,
        &'static MovementFlag,
        Option<&'static HubState>,
        Option<&'static WorkerTask>,
        Option<&'static AerialFlight>,
        Option<&'static CarriedBy>,
        Has<RailSnapped>,
    ),
    (Without<Building>, Without<EmbarkedIn>),
>;

/// Resolves unit-vs-unit, unit-vs-building, and ground-unit-vs-water collisions so units never
/// drive through buildings, other units, or impassable bodies of water.
pub(crate) fn resolve_collisions(
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    nav: Res<NavGrid>,
    mut buckets: Local<HashMap<(i32, i32), Vec<usize>>>,
    bldgs_q: CollisionBuildingQuery,
    mut drones_q: CollisionDroneQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimCollisions));
    let mut solid_circles: Vec<(Vec2, f32)> = Vec::new();
    let mut solid_boxes: Vec<(Vec2, Vec2)> = Vec::new();
    for (bldg, tf, br, half_opt) in bldgs_q.iter() {
        if bldg.kind == BuildingKind::RecyclingPlant {
            solid_boxes.push(BuildingKind::recycling_solid_box(
                tf.translation.truncate(),
                &cfg,
            ));
        } else if bldg.kind == BuildingKind::FuelingStation {
            solid_boxes.push(BuildingKind::fueling_solid_box(
                tf.translation.truncate(),
                &cfg,
            ));
        } else if bldg.kind == BuildingKind::LaunchStation {
            solid_boxes.push(BuildingKind::launch_station_solid_box(
                tf.translation.truncate(),
                &cfg,
            ));
        } else if !matches!(
            bldg.kind,
            BuildingKind::Trench
                | BuildingKind::TransportLine
                | BuildingKind::Pipe
                | BuildingKind::Road
        ) {
            if let Some(half) = half_opt {
                solid_boxes.push((tf.translation.truncate(), half.0));
            } else {
                solid_circles.push((tf.translation.truncate(), br.0));
            }
        }
    }

    struct MobileUnit {
        entity: Entity,
        pos: Vec2,
        heading: Vec2,
        radius: f32,
        mass: f32,
        immovable: bool,
        is_moving: bool,
        rail_locked: bool,
        is_ground: bool,
    }

    let mut mobiles: Vec<MobileUnit> = Vec::new();
    for (
        entity,
        drone,
        tf,
        br,
        health,
        power,
        fuel,
        mflag,
        hub,
        worker,
        aerial,
        carried,
        is_rail_snapped,
    ) in drones_q.iter()
    {
        if carried.is_some()
            || health.is_destroyed()
            || aerial.is_some_and(|af| af.is_airborne() || af.parked_on_pad)
        {
            continue;
        }
        let pos = tf.translation.truncate();
        if hub.is_some_and(|h| h.mode == HubMode::Building) {
            solid_boxes.push((pos, hub_half_extents(&cfg)));
            continue;
        }
        let offline = drone_is_offline(power, fuel);
        let rail_locked = is_rail_snapped && !health.is_disabled(&cfg.health) && !offline;
        let is_stationed_sorter = worker
            .is_some_and(|w| matches!(w.state, WorkerBehavior::SortingScrap { .. }))
            && !(mflag.moved || mflag.last_moved);
        let immovable = rail_locked
            || health.is_disabled(&cfg.health)
            || offline
            || worker.is_some_and(|w| matches!(w.state, WorkerBehavior::Parked(_)))
            || is_stationed_sorter;
        let mass = drone.kind.stats(&cfg).mass.max(0.1);
        let heading = (tf.rotation * Vec3::X).truncate().normalize_or_zero();
        mobiles.push(MobileUnit {
            entity,
            pos,
            heading,
            radius: br.0,
            mass,
            immovable,
            is_moving: mflag.moved || mflag.last_moved,
            rail_locked,
            is_ground: drone.kind.is_ground_unit(),
        });
    }

    let cell_size = 56.0;
    for _iter in 0..2 {
        for list in buckets.values_mut() {
            list.clear();
        }
        for (i, u) in mobiles.iter().enumerate() {
            let cx = (u.pos.x / cell_size).floor() as i32;
            let cy = (u.pos.y / cell_size).floor() as i32;
            buckets.entry((cx, cy)).or_default().push(i);
        }

        let len = mobiles.len();
        for i in 0..len {
            let (pi, ri, mi, imm_i) = (
                mobiles[i].pos,
                mobiles[i].radius,
                mobiles[i].mass,
                mobiles[i].immovable,
            );
            let cx = (pi.x / cell_size).floor() as i32;
            let cy = (pi.y / cell_size).floor() as i32;

            for dy in -1..=1 {
                for dx in -1..=1 {
                    let Some(list) = buckets.get(&(cx + dx, cy + dy)) else {
                        continue;
                    };
                    for &j in list {
                        if j <= i {
                            continue;
                        }
                        let (pj, rj, mj, imm_j) = (
                            mobiles[j].pos,
                            mobiles[j].radius,
                            mobiles[j].mass,
                            mobiles[j].immovable,
                        );
                        let both_moving = mobiles[i].is_moving && mobiles[j].is_moving;
                        let min_dist = ri + rj + 1.0;
                        let delta = pj - pi;
                        let dist_sq = delta.length_squared();
                        if dist_sq < min_dist * min_dist {
                            let (dir, dist) = if dist_sq > 0.0001 {
                                let d = dist_sq.sqrt();
                                (delta / d, d)
                            } else {
                                let angle = ((i * 7 + j * 13) % 36) as f32 * 0.1745;
                                (Vec2::from_angle(angle), 0.0)
                            };
                            let overlap = min_dist - dist;
                            // Strict mass hierarchy: a drone with less mass CANNOT push a drone
                            // with more mass (`ratio = 0.0` for the heavier or immovable unit).
                            let (ratio_i, ratio_j) = if imm_i && imm_j {
                                if !mobiles[i].rail_locked && !mobiles[j].rail_locked {
                                    if mi > mj + 0.01 {
                                        (0.0, 1.0)
                                    } else if mj > mi + 0.01 {
                                        (1.0, 0.0)
                                    } else {
                                        (0.5, 0.5)
                                    }
                                } else {
                                    (0.0, 0.0)
                                }
                            } else if imm_i {
                                (0.0, 1.0)
                            } else if imm_j {
                                (1.0, 0.0)
                            } else if mi > mj + 0.01 {
                                (0.0, 1.0)
                            } else if mj > mi + 0.01 {
                                (1.0, 0.0)
                            } else {
                                (0.5, 0.5)
                            };
                            if ratio_i > 0.0 || ratio_j > 0.0 {
                                mobiles[i].pos -= dir * (overlap * ratio_i);
                                mobiles[j].pos += dir * (overlap * ratio_j);
                                let is_opposing = both_moving
                                    && mobiles[i].heading.dot(mobiles[j].heading) < -0.25
                                    && mobiles[i].heading.dot(dir) > 0.20
                                    && mobiles[j].heading.dot(-dir) > 0.20;
                                if is_opposing {
                                    let (slide_i, slide_j) = opposing_passing_slide(
                                        &nav,
                                        mobiles[i].pos,
                                        ri,
                                        ratio_i,
                                        mobiles[j].pos,
                                        rj,
                                        ratio_j,
                                        dir,
                                        overlap,
                                    );
                                    mobiles[i].pos += slide_i;
                                    mobiles[j].pos += slide_j;
                                } else if both_moving
                                    && mobiles[i].heading.dot(mobiles[j].heading) > 0.45
                                {
                                    let i_behind = mobiles[i].heading.dot(dir) > 0.45;
                                    let j_behind = mobiles[j].heading.dot(-dir) > 0.45;
                                    if i_behind && ratio_i > 0.0 {
                                        let slide = overtake_passing_slide(
                                            &nav,
                                            mobiles[i].pos,
                                            ri,
                                            dir,
                                            overlap * ratio_i,
                                        );
                                        mobiles[i].pos += slide;
                                    } else if j_behind && ratio_j > 0.0 {
                                        let slide = overtake_passing_slide(
                                            &nav,
                                            mobiles[j].pos,
                                            rj,
                                            -dir,
                                            overlap * ratio_j,
                                        );
                                        mobiles[j].pos += slide;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        for u in &mut mobiles {
            if u.rail_locked {
                continue;
            }
            for &(bpos, brad) in &solid_circles {
                let min_dist = u.radius + brad + 1.5;
                let delta = u.pos - bpos;
                let dist_sq = delta.length_squared();
                if dist_sq < min_dist * min_dist {
                    let dir = if dist_sq > 0.0001 {
                        delta / dist_sq.sqrt()
                    } else {
                        Vec2::X
                    };
                    u.pos = bpos + dir * min_dist;
                }
            }
            for &(bpos, bhalf) in &solid_boxes {
                let clamped = (u.pos - bpos).clamp(-bhalf, bhalf);
                let closest = bpos + clamped;
                let delta = u.pos - closest;
                let dist_sq = delta.length_squared();
                let min_dist = u.radius + 1.5;
                if dist_sq <= 0.0001 {
                    let rel = u.pos - bpos;
                    let dx = bhalf.x - rel.x.abs();
                    let dy = bhalf.y - rel.y.abs();
                    if dx <= dy {
                        let sign = if rel.x >= 0.0 { 1.0 } else { -1.0 };
                        u.pos.x = bpos.x + sign * (bhalf.x + min_dist);
                    } else {
                        let sign = if rel.y >= 0.0 { 1.0 } else { -1.0 };
                        u.pos.y = bpos.y + sign * (bhalf.y + min_dist);
                    }
                } else if dist_sq < min_dist * min_dist {
                    u.pos = closest + (delta / dist_sq.sqrt()) * min_dist;
                }
            }
            if u.is_ground && nav.impassable_terrain_tile_count() > 0 {
                let g = nav.build_grid_size;
                let whalf = Vec2::splat(g * 0.5);
                let r_cells = (((u.radius + 2.0) / g).ceil() as i32).clamp(1, 2);
                let gx = (u.pos.x / g).floor() as i32;
                let gy = (u.pos.y / g).floor() as i32;
                let min_dist = u.radius + 1.5;
                let mut deeply_submerged = false;
                for dy in -r_cells..=r_cells {
                    for dx in -r_cells..=r_cells {
                        let cx = gx + dx;
                        let cy = gy + dy;
                        if !nav.is_impassable_terrain_cell(cx, cy) {
                            continue;
                        }
                        let wpos = Vec2::new((cx as f32 + 0.5) * g, (cy as f32 + 0.5) * g);
                        let clamped = (u.pos - wpos).clamp(-whalf, whalf);
                        let closest = wpos + clamped;
                        let delta = u.pos - closest;
                        let dist_sq = delta.length_squared();
                        if dist_sq <= 0.0001 {
                            deeply_submerged = true;
                        } else if dist_sq < min_dist * min_dist {
                            u.pos = closest + (delta / dist_sq.sqrt()) * min_dist;
                        }
                    }
                }
                if deeply_submerged {
                    u.pos = nav.nearest_clear_point(u.pos, u.radius, None);
                }
            }
            u.pos = clamp_to_map(u.pos, &cfg, u.radius + 4.0);
        }
    }

    for u in mobiles {
        if let Ok((_, _, mut tf, _, _, _, _, _, _, _, _, _, _)) = drones_q.get_mut(u.entity) {
            tf.translation.x = u.pos.x;
            tf.translation.y = u.pos.y;
        }
    }
}

/// Computes lateral passing offsets `(delta_i, delta_j)` for two actively opposing colliding units.
/// Uses the standard right-hand rule in open space, and shifts the passing slide onto the open-side
/// unit along shorelines/walls so neither unit gets shoved into water or solid geometry only to
/// bounce straight back into a head-on deadlock.
#[allow(clippy::too_many_arguments)]
pub(crate) fn opposing_passing_slide(
    nav: &NavGrid,
    pi: Vec2,
    ri: f32,
    ratio_i: f32,
    pj: Vec2,
    rj: f32,
    ratio_j: f32,
    dir: Vec2,
    overlap: f32,
) -> (Vec2, Vec2) {
    let right_slide = Vec2::new(dir.y, -dir.x);
    let slide_mag = (overlap * 0.85).max(1.5);
    let probe = ri.max(rj) + 10.0;
    let need_i = ri + 3.0;
    let need_j = rj + 3.0;

    let ci_pos = nav.exact_clearance(pi + right_slide * probe);
    let cj_neg = nav.exact_clearance(pj - right_slide * probe);
    let i_right_ok = ci_pos >= need_i && ratio_i > 0.0;
    let j_right_ok = cj_neg >= need_j && ratio_j > 0.0;

    let asym_i = (ratio_i * 2.0).min(1.0) * 1.45;
    let asym_j = (ratio_j * 2.0).min(1.0) * 1.45;

    if i_right_ok && j_right_ok {
        (
            right_slide * (slide_mag * ratio_i),
            -right_slide * (slide_mag * ratio_j),
        )
    } else if !i_right_ok && j_right_ok {
        (Vec2::ZERO, -right_slide * (slide_mag * asym_j))
    } else if i_right_ok && !j_right_ok {
        (right_slide * (slide_mag * asym_i), Vec2::ZERO)
    } else {
        let ci_neg = nav.exact_clearance(pi - right_slide * probe);
        let cj_pos = nav.exact_clearance(pj + right_slide * probe);
        let i_left_ok = ci_neg >= need_i && ratio_i > 0.0;
        let j_left_ok = cj_pos >= need_j && ratio_j > 0.0;
        if i_left_ok && j_left_ok {
            (
                -right_slide * (slide_mag * ratio_i),
                right_slide * (slide_mag * ratio_j),
            )
        } else if i_left_ok {
            (-right_slide * (slide_mag * asym_i), Vec2::ZERO)
        } else if j_left_ok {
            (Vec2::ZERO, right_slide * (slide_mag * asym_j))
        } else {
            (
                right_slide * (slide_mag * 0.5 * ratio_i),
                -right_slide * (slide_mag * 0.5 * ratio_j),
            )
        }
    }
}

/// Computes a gentle clearance-verified lateral overtake nudge when a faster moving unit bumps
/// the rear of a slower unit moving in the same direction (e.g. Lights passing Heavies across a
/// shallow river crossing) so traffic flows smoothly instead of bouncing backward.
fn overtake_passing_slide(
    nav: &NavGrid,
    pos: Vec2,
    radius: f32,
    forward_dir: Vec2,
    overlap: f32,
) -> Vec2 {
    let right = Vec2::new(forward_dir.y, -forward_dir.x);
    let probe = radius + 12.0;
    let need = radius + 2.5;
    let c_right = nav.exact_clearance(pos + right * probe);
    let c_left = nav.exact_clearance(pos - right * probe);
    let mag = (overlap * 0.70).clamp(0.8, 3.0);
    if c_right >= need && c_right >= c_left {
        right * mag
    } else if c_left >= need {
        -right * mag
    } else {
        Vec2::ZERO
    }
}
