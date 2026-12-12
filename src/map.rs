use bevy::input::mouse::{MouseMotion, MouseScrollUnit, MouseWheel};
use bevy::prelude::*;
use rand::RngExt;

use crate::config::GameConfig;
use crate::nav::NavPath;
use crate::types::*;

/// Marker for entities that belong to a match (cleaned up on match reset).
#[derive(Component)]
pub struct MatchEntity;

/// Marker for the ground plane.
#[derive(Component)]
pub struct MapGround;

/// Tracks the smoothed target zoom level for the 2D camera.
#[derive(Component)]
pub struct CameraZoomTarget {
    pub target_scale: f32,
}

pub struct MapPlugin;

impl Plugin for MapPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, (init_visual_assets, setup_camera_and_match).chain())
            .add_systems(Update, (camera_pan_and_zoom, update_cursor_world));
    }
}

fn init_visual_assets(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<ColorMaterial>>,
) {
    let assets = VisualAssets {
        circle: meshes.add(Circle::new(1.0)),
        rect: meshes.add(Rectangle::new(2.0, 2.0)),
        triangle: meshes.add(Triangle2d::new(
            Vec2::new(1.2, 0.0),
            Vec2::new(-0.9, 0.85),
            Vec2::new(-0.9, -0.85),
        )),
        diamond: meshes.add(RegularPolygon::new(1.15, 4)),
        hex: meshes.add(RegularPolygon::new(1.1, 6)),
        trench_rect: meshes.add(Rectangle::new(2.2, 1.0)),
        blue_mat: materials.add(Faction::Blue.base_color()),
        blue_accent_mat: materials.add(Faction::Blue.accent_color()),
        blue_dark_mat: materials.add(Faction::Blue.dark_color()),
        red_mat: materials.add(Faction::Red.base_color()),
        red_accent_mat: materials.add(Faction::Red.accent_color()),
        red_dark_mat: materials.add(Faction::Red.dark_color()),
        ore_mat: materials.add(Color::srgb(0.45, 0.36, 0.20)),
        scrap_mat: materials.add(Color::srgb(0.38, 0.32, 0.30)),
        ghost_blue_mat: materials.add(Color::srgba(0.25, 0.58, 0.96, 0.45)),
        ghost_red_mat: materials.add(Color::srgba(0.92, 0.30, 0.28, 0.45)),
        trench_mat: materials.add(Color::srgb(0.36, 0.28, 0.19)),
        shrouded_red_mat: materials.add(Color::srgba(0.55, 0.28, 0.28, 0.65)),
    };
    commands.insert_resource(assets);
}

pub fn effective_start_x_offset(cfg: &GameConfig) -> f32 {
    cfg.map
        .start_x_offset
        .min((cfg.map.width * 0.5 - 120.0).max(120.0))
}

fn setup_camera_and_match(
    mut commands: Commands,
    cfg: Res<GameConfig>,
    assets: Res<VisualAssets>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<ColorMaterial>>,
) {
    let start_x = effective_start_x_offset(&cfg);
    // Camera centered near Blue's starting Hub
    commands.spawn((
        Camera2d,
        CameraZoomTarget {
            target_scale: cfg.camera.initial_zoom,
        },
        Projection::Orthographic(OrthographicProjection {
            scale: cfg.camera.initial_zoom,
            ..OrthographicProjection::default_2d()
        }),
        Transform::from_xyz(-start_x + 120.0, 0.0, 999.0),
    ));

    // Ground plane (light brown per design.txt)
    let [r, g, b] = cfg.map.ground_color;
    commands.spawn((
        MapGround,
        Mesh2d(meshes.add(Rectangle::new(cfg.map.width, cfg.map.height))),
        MeshMaterial2d(materials.add(Color::srgb(r, g, b))),
        Transform::from_xyz(0.0, 0.0, -10.0),
    ));

    spawn_initial_match_entities(&mut commands, &cfg, &assets);
}

pub fn spawn_initial_match_entities(
    commands: &mut Commands,
    cfg: &GameConfig,
    assets: &VisualAssets,
) {
    let mut rng = rand::rng();

    let start_x = effective_start_x_offset(cfg);
    let blue_start = Vec2::new(-start_x, 0.0);
    let red_start = Vec2::new(start_x, 0.0);

    // Spawn both Hubs in Vehicle mode with starting metal & light ammo
    spawn_drone(commands, cfg, assets, Faction::Blue, DroneKind::Hub, blue_start);
    spawn_drone(commands, cfg, assets, Faction::Red, DroneKind::Hub, red_start);

    // Guaranteed starting scrap heap within each Hub's initial vision radius
    let mut node_positions: Vec<Vec2> = Vec::new();
    for (center, angle_bias) in [(blue_start, 0.6_f32), (red_start, std::f32::consts::PI - 0.6)] {
        let dist = rng.random_range(cfg.map.starting_scrap_min_dist..=cfg.map.starting_scrap_max_dist);
        let angle = angle_bias + rng.random_range(-0.5..=0.5);
        let pos = clamp_to_map(center + Vec2::from_angle(angle) * dist, cfg, 90.0);
        node_positions.push(pos);
        spawn_scrap_heap(commands, cfg, assets, pos, cfg.map.starting_scrap_amount);
    }

    // Semi-random ore deposits (placed in mirror-ish pairs for fair layout)
    let ore_pairs = cfg.map.extra_ore_deposits / 2;
    let half_w = cfg.map.width * 0.5 - 140.0;
    let half_h = cfg.map.height * 0.5 - 140.0;

    for _ in 0..ore_pairs {
        for _attempt in 0..24 {
            let x = rng.random_range(-half_w * 0.85..=-60.0);
            let y = rng.random_range(-half_h..=half_h);
            let p1 = Vec2::new(x, y);
            let p2 = Vec2::new(-x + rng.random_range(-80.0..=80.0), -y + rng.random_range(-80.0..=80.0));
            let p2 = clamp_to_map(p2, cfg, 110.0);

            let too_close = node_positions.iter().any(|p| p.distance(p1) < 220.0 || p.distance(p2) < 220.0)
                || p1.distance(blue_start) < 260.0
                || p2.distance(red_start) < 260.0;
            if !too_close {
                node_positions.push(p1);
                node_positions.push(p2);
                spawn_ore_deposit(commands, cfg, assets, p1, cfg.map.extra_ore_amount);
                spawn_ore_deposit(commands, cfg, assets, p2, cfg.map.extra_ore_amount);
                break;
            }
        }
    }

    // Semi-random extra scrap heaps scattered across the map (mirror-ish pairs)
    let scrap_pairs = cfg.map.extra_scrap_heaps / 2;
    for _ in 0..scrap_pairs {
        for _attempt in 0..24 {
            let x = rng.random_range(-half_w * 0.85..=-60.0);
            let y = rng.random_range(-half_h..=half_h);
            let p1 = Vec2::new(x, y);
            let p2 = Vec2::new(-x + rng.random_range(-80.0..=80.0), -y + rng.random_range(-80.0..=80.0));
            let p2 = clamp_to_map(p2, cfg, 110.0);

            let too_close = node_positions.iter().any(|p| p.distance(p1) < 220.0 || p.distance(p2) < 220.0)
                || p1.distance(blue_start) < 260.0
                || p2.distance(red_start) < 260.0;
            if !too_close {
                node_positions.push(p1);
                node_positions.push(p2);
                spawn_scrap_heap(commands, cfg, assets, p1, cfg.map.extra_scrap_amount);
                spawn_scrap_heap(commands, cfg, assets, p2, cfg.map.extra_scrap_amount);
                break;
            }
        }
    }
}

pub fn spawn_scrap_heap(
    commands: &mut Commands,
    cfg: &GameConfig,
    assets: &VisualAssets,
    pos: Vec2,
    amount: f32,
) -> Entity {
    let r = cfg.map.scrap_heap_radius;
    commands
        .spawn((
            MatchEntity,
            ScrapHeap {
                remaining: amount,
                max_scrap: amount,
            },
            BodyRadius(r),
            Mesh2d(assets.diamond.clone()),
            MeshMaterial2d(assets.scrap_mat.clone()),
            Transform::from_xyz(pos.x, pos.y, 0.5).with_scale(Vec3::splat(r)),
            Visibility::Visible,
        ))
        .id()
}

pub fn spawn_ore_deposit(
    commands: &mut Commands,
    cfg: &GameConfig,
    assets: &VisualAssets,
    pos: Vec2,
    amount: f32,
) -> Entity {
    let r = cfg.map.ore_deposit_radius;
    commands
        .spawn((
            MatchEntity,
            OreDeposit {
                remaining: amount,
                max_ore: amount,
            },
            BodyRadius(r),
            Mesh2d(assets.hex.clone()),
            MeshMaterial2d(assets.ore_mat.clone()),
            Transform::from_xyz(pos.x, pos.y, 0.5).with_scale(Vec3::splat(r)),
            Visibility::Visible,
        ))
        .id()
}

pub fn faction_material(assets: &VisualAssets, faction: Faction, variant: u8) -> Handle<ColorMaterial> {
    match (faction, variant) {
        (Faction::Blue, 0) => assets.blue_mat.clone(),
        (Faction::Blue, 1) => assets.blue_accent_mat.clone(),
        (Faction::Blue, _) => assets.blue_dark_mat.clone(),
        (Faction::Red, 0) => assets.red_mat.clone(),
        (Faction::Red, 1) => assets.red_accent_mat.clone(),
        (Faction::Red, _) => assets.red_dark_mat.clone(),
    }
}

pub fn drone_mesh_and_mat(
    assets: &VisualAssets,
    faction: Faction,
    kind: DroneKind,
) -> (Handle<Mesh>, Handle<ColorMaterial>) {
    match kind {
        DroneKind::Hub => (assets.hex.clone(), faction_material(assets, faction, 0)),
        DroneKind::Constructor => (assets.rect.clone(), faction_material(assets, faction, 1)),
        DroneKind::Harvester => (assets.hex.clone(), faction_material(assets, faction, 1)),
        DroneKind::Miner => (assets.diamond.clone(), faction_material(assets, faction, 1)),
        DroneKind::Transport => (assets.circle.clone(), faction_material(assets, faction, 1)),
        DroneKind::Recharge => (assets.hex.clone(), faction_material(assets, faction, 1)),
        DroneKind::Repair => (assets.rect.clone(), faction_material(assets, faction, 2)),
        DroneKind::Supply => (assets.diamond.clone(), faction_material(assets, faction, 2)),
        DroneKind::Hauler => (assets.rect.clone(), faction_material(assets, faction, 0)),
        DroneKind::LightCombat => (assets.triangle.clone(), faction_material(assets, faction, 0)),
        DroneKind::HeavyCombat => (assets.rect.clone(), faction_material(assets, faction, 0)),
        DroneKind::Artillery => (assets.hex.clone(), faction_material(assets, faction, 2)),
    }
}

pub fn building_mesh_and_mat(
    assets: &VisualAssets,
    faction: Faction,
    kind: BuildingKind,
) -> (Handle<Mesh>, Handle<ColorMaterial>) {
    match kind {
        BuildingKind::Trench => (assets.trench_rect.clone(), assets.trench_mat.clone()),
        BuildingKind::PowerPlant => (assets.rect.clone(), faction_material(assets, faction, 1)),
        BuildingKind::RechargeStation => (assets.rect.clone(), faction_material(assets, faction, 1)),
        BuildingKind::RepairStation => (assets.rect.clone(), faction_material(assets, faction, 2)),
        BuildingKind::AmmoDepot => (assets.rect.clone(), faction_material(assets, faction, 2)),
        BuildingKind::SupplyCache => (assets.rect.clone(), faction_material(assets, faction, 2)),
        BuildingKind::Warehouse => (assets.rect.clone(), faction_material(assets, faction, 2)),
        BuildingKind::ParkingStation => (assets.rect.clone(), faction_material(assets, faction, 1)),
        BuildingKind::RecyclingPlant => (assets.rect.clone(), faction_material(assets, faction, 0)),
        _ => (assets.rect.clone(), faction_material(assets, faction, 0)),
    }
}

pub fn spawn_drone(
    commands: &mut Commands,
    cfg: &GameConfig,
    assets: &VisualAssets,
    faction: Faction,
    kind: DroneKind,
    pos: Vec2,
) -> Entity {
    let stats = kind.stats(cfg);
    let (mesh, mat) = drone_mesh_and_mat(assets, faction, kind);
    let z = if kind == DroneKind::Hub { 4.0 } else if kind.is_combat() { 3.5 } else { 3.0 };

    let mut inv = Inventory::new(stats.storage_capacity);
    if kind == DroneKind::Hub {
        inv.add_unfiltered(ResourceKind::Metal, stats.starting_metal);
        inv.add_unfiltered(ResourceKind::LightAmmo, stats.starting_light_ammo);
    }

    let mut entity_cmd = commands.spawn((
        MatchEntity,
        faction,
        Drone { kind },
        Health::new(stats.max_health),
        Power::new(stats.max_power),
        inv,
        VisionRadius(stats.vision_radius),
        BodyRadius(stats.body_radius),
        MovementFlag::default(),
        NavPath::default(),
        Mesh2d(mesh),
        MeshMaterial2d(mat),
        Transform::from_xyz(pos.x, pos.y, z).with_scale(Vec3::splat(stats.body_radius)),
        Visibility::Visible,
    ));

    if kind == DroneKind::Hub {
        entity_cmd.insert((HubState::default(), ProductionPaused::default()));
    } else if kind.is_combat() {
        entity_cmd.insert(CombatUnit::new(kind, stats.storage_capacity));
    } else {
        entity_cmd.insert(WorkerTask::default());
    }

    entity_cmd.id()
}

pub fn spawn_construction_site(
    commands: &mut Commands,
    cfg: &GameConfig,
    assets: &VisualAssets,
    queue_counter: &mut BuildQueueCounter,
    faction: Faction,
    kind: BuildingKind,
    pos: Vec2,
) -> Entity {
    spawn_construction_site_with_rotation(
        commands,
        cfg,
        assets,
        queue_counter,
        faction,
        kind,
        pos,
        0.0,
    )
}

pub fn spawn_construction_site_with_rotation(
    commands: &mut Commands,
    cfg: &GameConfig,
    assets: &VisualAssets,
    queue_counter: &mut BuildQueueCounter,
    faction: Faction,
    kind: BuildingKind,
    pos: Vec2,
    rotation: f32,
) -> Entity {
    let stats = kind.stats(cfg);
    let half = kind.half_extents(cfg);
    let pos = snap_building_to_grid(pos, kind, cfg);
    let (mesh, _) = building_mesh_and_mat(assets, faction, kind);
    let ghost_mat = match faction {
        Faction::Blue => assets.ghost_blue_mat.clone(),
        Faction::Red => assets.ghost_red_mat.clone(),
    };
    let scale = if kind == BuildingKind::Trench {
        Vec3::splat(stats.radius)
    } else {
        Vec3::new((half.x - 2.0).max(4.0), (half.y - 2.0).max(4.0), 1.0)
    };

    commands
        .spawn((
            MatchEntity,
            faction,
            ConstructionSite {
                kind,
                queue_order: queue_counter.next(),
                metal_required: stats.metal_cost,
                metal_delivered: 0.0,
                work_done: 0.0,
                work_required: stats.build_time,
                rotation,
            },
            Health::new((stats.max_health * 0.25).max(30.0)),
            BodyRadius(half.x.max(half.y)),
            BodyHalfExtents(half),
            Mesh2d(mesh),
            MeshMaterial2d(ghost_mat),
            Transform::from_xyz(pos.x, pos.y, 1.5)
                .with_rotation(Quat::from_rotation_z(rotation))
                .with_scale(scale),
            Visibility::Visible,
        ))
        .id()
}

#[allow(dead_code)]
pub fn spawn_completed_building(
    commands: &mut Commands,
    cfg: &GameConfig,
    assets: &VisualAssets,
    faction: Faction,
    kind: BuildingKind,
    pos: Vec2,
) -> Entity {
    spawn_completed_building_with_rotation(commands, cfg, assets, faction, kind, pos, 0.0)
}

pub fn spawn_completed_building_with_rotation(
    commands: &mut Commands,
    cfg: &GameConfig,
    assets: &VisualAssets,
    faction: Faction,
    kind: BuildingKind,
    pos: Vec2,
    rotation: f32,
) -> Entity {
    let stats = kind.stats(cfg);
    let half = kind.half_extents(cfg);
    let (mesh, mat) = building_mesh_and_mat(assets, faction, kind);
    let z = if kind == BuildingKind::Trench { 1.0 } else { 2.0 };
    let scale = if kind == BuildingKind::Trench {
        Vec3::splat(stats.radius)
    } else {
        Vec3::new((half.x - 2.0).max(4.0), (half.y - 2.0).max(4.0), 1.0)
    };

    let mut inv = match kind {
        BuildingKind::Smelter => Inventory::new_multi_input_producer(
            &[ResourceKind::Ore, ResourceKind::ScrapMetal],
            stats.input_capacity,
            stats.output_capacity,
        ),
        BuildingKind::RecyclingPlant => Inventory::new_producer(
            ResourceKind::Scrap,
            stats.input_capacity,
            stats.output_capacity,
        ),
        BuildingKind::Factory => Inventory::new_producer(
            ResourceKind::Metal,
            stats.input_capacity,
            stats.output_capacity,
        ),
        _ => Inventory::new(stats.storage_capacity),
    };
    if kind == BuildingKind::AmmoDepot {
        inv.allowed = Some(ResourceKind::AMMO_TYPES.iter().copied().collect());
    } else if kind == BuildingKind::SupplyCache {
        inv.allowed = Some(ResourceKind::SUPPLY_CACHE_TYPES.iter().copied().collect());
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
        Mesh2d(mesh),
        MeshMaterial2d(mat),
        Transform::from_xyz(pos.x, pos.y, z)
            .with_rotation(Quat::from_rotation_z(rotation))
            .with_scale(scale),
        Visibility::Visible,
    ));

    match kind {
        BuildingKind::Smelter => {
            cmd.insert((SmelterState { progress: 0.0 }, ProductionPaused::default()));
        }
        BuildingKind::RecyclingPlant => {
            cmd.insert((
                RecyclingPlantState { progress: 0.0 },
                ProductionPaused::default(),
            ));
        }
        BuildingKind::Factory => {
            cmd.insert((FactoryState::default(), ProductionPaused::default()));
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
        if box_signed_distance(op, pos, half) < or + 4.0 {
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

fn camera_pan_and_zoom(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    mut wheel: MessageReader<MouseWheel>,
    mut motion: MessageReader<MouseMotion>,
    mut cam_q: Query<(&mut Transform, &mut Projection, &mut CameraZoomTarget), With<Camera2d>>,
) {
    let Ok((mut tf, mut proj, mut zoom_target)) = cam_q.single_mut() else {
        return;
    };

    let scale = match &*proj {
        Projection::Orthographic(ortho) => ortho.scale,
        _ => 1.0,
    };

    // Keyboard pan
    let mut dir = Vec2::ZERO;
    if keys.pressed(KeyCode::KeyW) || keys.pressed(KeyCode::ArrowUp) {
        dir.y += 1.0;
    }
    if keys.pressed(KeyCode::KeyS) || keys.pressed(KeyCode::ArrowDown) {
        dir.y -= 1.0;
    }
    if keys.pressed(KeyCode::KeyA) || keys.pressed(KeyCode::ArrowLeft) {
        dir.x -= 1.0;
    }
    if keys.pressed(KeyCode::KeyD) || keys.pressed(KeyCode::ArrowRight) {
        dir.x += 1.0;
    }
    if dir != Vec2::ZERO {
        let delta = dir.normalize() * cfg.camera.pan_speed * scale * time.delta_secs();
        tf.translation.x += delta.x;
        tf.translation.y += delta.y;
    }

    // Middle-mouse drag pan
    if mouse_buttons.pressed(MouseButton::Middle) {
        for ev in motion.read() {
            tf.translation.x -= ev.delta.x * scale;
            tf.translation.y += ev.delta.y * scale;
        }
    } else {
        motion.clear();
    }

    // Mouse wheel / trackpad zoom: normalize Line vs Pixel units & smoothly interpolate
    let mut scroll_ticks = 0.0;
    for ev in wheel.read() {
        let normalized = match ev.unit {
            MouseScrollUnit::Line => ev.y,
            MouseScrollUnit::Pixel => ev.y / cfg.camera.pixel_scroll_divisor.max(1.0),
        };
        scroll_ticks += normalized;
    }
    if scroll_ticks.abs() > 0.0001 {
        let factor = (-scroll_ticks * cfg.camera.zoom_speed).exp();
        zoom_target.target_scale = (zoom_target.target_scale * factor)
            .clamp(cfg.camera.min_zoom, cfg.camera.max_zoom);
    }

    if let Projection::Orthographic(ref mut ortho) = *proj {
        let alpha = 1.0 - (-cfg.camera.zoom_smoothing * time.delta_secs()).exp();
        ortho.scale += (zoom_target.target_scale - ortho.scale) * alpha;
        if (zoom_target.target_scale - ortho.scale).abs() < 0.0005 {
            ortho.scale = zoom_target.target_scale;
        }
    }

    // Clamp camera within map bounds
    let hw = cfg.map.width * 0.55;
    let hh = cfg.map.height * 0.55;
    tf.translation.x = tf.translation.x.clamp(-hw, hw);
    tf.translation.y = tf.translation.y.clamp(-hh, hh);
}

fn update_cursor_world(
    window_q: Query<&Window>,
    cam_q: Query<(&Camera, &GlobalTransform), With<Camera2d>>,
    mut control: ResMut<PlayerControl>,
) {
    let Ok(window) = window_q.single() else {
        return;
    };
    let Ok((camera, cam_tf)) = cam_q.single() else {
        return;
    };
    control.cursor_world = window
        .cursor_position()
        .and_then(|pos| camera.viewport_to_world_2d(cam_tf, pos).ok());
}
