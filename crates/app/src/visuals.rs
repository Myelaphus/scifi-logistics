use bevy::asset::RenderAssetUsages;
use bevy::image::ImageSampler;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

use sim::cliffs::{CliffTileKind, TerrainElevation};
use sim::config::GameConfig;
use sim::core::MatchResetWorld;
use sim::fog::{FogCellState, FogOfWar};
use sim::map::MatchEntity;
use sim::perf::{PerfCollector, PerfScope};
use sim::types::*;

use crate::PlayerControl;

/// Presentation color helpers for `Faction`.
pub trait FactionColors {
    fn base_color(self) -> Color;
    fn accent_color(self) -> Color;
    fn dark_color(self) -> Color;
}

impl FactionColors for Faction {
    fn base_color(self) -> Color {
        match self {
            Faction::Blue => Color::srgb(0.18, 0.48, 0.92),
            Faction::Red => Color::srgb(0.88, 0.22, 0.22),
        }
    }

    fn accent_color(self) -> Color {
        match self {
            Faction::Blue => Color::srgb(0.45, 0.72, 1.0),
            Faction::Red => Color::srgb(1.0, 0.48, 0.44),
        }
    }

    fn dark_color(self) -> Color {
        match self {
            Faction::Blue => Color::srgb(0.10, 0.28, 0.56),
            Faction::Red => Color::srgb(0.54, 0.12, 0.12),
        }
    }
}

/// Resource storing reusable mesh/material handles for simple 2D geometry.
#[derive(Resource, Clone)]
pub struct VisualAssets {
    pub circle: Handle<Mesh>,
    pub rect: Handle<Mesh>,
    pub triangle: Handle<Mesh>,
    pub diamond: Handle<Mesh>,
    pub hex: Handle<Mesh>,
    pub trench_rect: Handle<Mesh>,
    pub blue_mat: Handle<ColorMaterial>,
    pub blue_accent_mat: Handle<ColorMaterial>,
    pub blue_dark_mat: Handle<ColorMaterial>,
    pub red_mat: Handle<ColorMaterial>,
    pub red_accent_mat: Handle<ColorMaterial>,
    pub red_dark_mat: Handle<ColorMaterial>,
    pub ore_mat: Handle<ColorMaterial>,
    pub ore_mid_mat: Handle<ColorMaterial>,
    pub ore_low_mat: Handle<ColorMaterial>,
    pub scrap_mat: Handle<ColorMaterial>,
    pub scrap_mid_mat: Handle<ColorMaterial>,
    pub scrap_low_mat: Handle<ColorMaterial>,
    pub forest_mat: Handle<ColorMaterial>,
    pub forest_mid_mat: Handle<ColorMaterial>,
    pub forest_low_mat: Handle<ColorMaterial>,
    pub water_crossing_mat: Handle<ColorMaterial>,
    pub water_shallow_mat: Handle<ColorMaterial>,
    pub water_mid_mat: Handle<ColorMaterial>,
    pub water_deep_mat: Handle<ColorMaterial>,
    pub oil_well_mat: Handle<ColorMaterial>,
    pub oil_well_low_mat: Handle<ColorMaterial>,
    pub ghost_blue_mat: Handle<ColorMaterial>,
    pub ghost_red_mat: Handle<ColorMaterial>,
    pub trench_mat: Handle<ColorMaterial>,
    pub transport_line_mat: Handle<ColorMaterial>,
    pub pipe_mat: Handle<ColorMaterial>,
    pub road_mat: Handle<ColorMaterial>,
    pub wire_on_mat: Handle<ColorMaterial>,
    pub wire_off_mat: Handle<ColorMaterial>,
    pub shrouded_red_mat: Handle<ColorMaterial>,
    pub aerial_shadow_mat: Handle<ColorMaterial>,
    pub pile_mats: [Handle<ColorMaterial>; ResourceKind::COUNT],
}

/// Distinct visual color per `ResourceKind` for loose ground `ResourcePile`s.
pub fn resource_pile_color(kind: ResourceKind) -> Color {
    match kind {
        ResourceKind::Ore => Color::srgb(0.84, 0.68, 0.26),
        ResourceKind::Scrap => Color::srgb(0.82, 0.46, 0.24),
        ResourceKind::Metal => Color::srgb(0.76, 0.84, 0.92),
        ResourceKind::ArmorPlate => Color::srgb(0.54, 0.72, 0.86),
        ResourceKind::BatteryPack => Color::srgb(0.32, 0.92, 0.46),
        ResourceKind::LightAmmo => Color::srgb(0.98, 0.82, 0.30),
        ResourceKind::HeavyAmmo => Color::srgb(0.95, 0.64, 0.26),
        ResourceKind::LightShell => Color::srgb(0.96, 0.50, 0.24),
        ResourceKind::HeavyShell => Color::srgb(0.90, 0.36, 0.26),
        ResourceKind::ExplodingShell => Color::srgb(1.0, 0.28, 0.28),
        ResourceKind::Wood => Color::srgb(0.56, 0.38, 0.22),
        ResourceKind::CopperWire => Color::srgb(0.88, 0.48, 0.20),
        ResourceKind::Sulfur => Color::srgb(0.94, 0.90, 0.24),
        ResourceKind::Lead => Color::srgb(0.46, 0.50, 0.58),
        ResourceKind::SodiumHydroxide => Color::srgb(0.90, 0.94, 0.96),
        ResourceKind::WoodPulp => Color::srgb(0.84, 0.76, 0.58),
        ResourceKind::SingleBaseGunpowder => Color::srgb(0.42, 0.44, 0.34),
    }
}

/// Distinct visual color per `FluidKind` for pipes, Storage Tanks, and Tanker Drones.
pub fn fluid_color(kind: FluidKind) -> Color {
    match kind {
        FluidKind::Water => Color::srgb(0.32, 0.82, 1.0),
        FluidKind::CrudeOil => Color::srgb(0.32, 0.24, 0.42),
        FluidKind::Diesel => Color::srgb(0.94, 0.68, 0.18),
        FluidKind::SulfuricAcid => Color::srgb(0.76, 0.96, 0.22),
        FluidKind::Brine => Color::srgb(0.45, 0.86, 0.78),
        FluidKind::Ammonia => Color::srgb(0.72, 0.68, 0.98),
        FluidKind::NitricAcid => Color::srgb(0.98, 0.46, 0.24),
    }
}

/// Marker for non-colliding overhead power wire quads rendered in a layer above units (`z = 6.5`).
#[derive(Component)]
pub struct PowerWireVisual {
    pub faction: Faction,
    pub mid: Vec2,
}

#[derive(Resource, Default)]
struct PowerWireVisualTracker {
    last_version: u64,
}

/// Marker for the ground-shadow child mesh attached to every aerial drone.
#[derive(Component)]
pub struct AerialShadow;

/// Marker for the world-space Fog of War overlay sprite.
#[derive(Component)]
pub struct FogOverlay;

/// Marker for the world-space top-down terrain elevation/cliff/ramp overlay sprite (`z = 0.10`).
#[derive(Component)]
pub struct TerrainOverlay;

#[derive(Resource)]
pub struct TerrainOverlayVisual {
    pub image: Handle<Image>,
    pub cols: usize,
    pub rows: usize,
    pub last_terrain_version: u64,
    pub last_fog_version: u64,
    pub last_reveal_all: bool,
}

#[derive(Resource)]
pub struct FogOverlayVisual {
    pub image: Handle<Image>,
    pub cols: usize,
    pub rows: usize,
    pub last_version: u64,
}

/// Tracks the last `FogOfWar` version applied to static world tiles so `apply_fog_visibility`
/// skips re-scanning thousands of unchanged static tiles every frame.
#[derive(Resource)]
struct FogVisibilityTracker {
    last_version: u64,
    last_reveal_all: bool,
}

impl Default for FogVisibilityTracker {
    fn default() -> Self {
        Self {
            last_version: u64::MAX,
            last_reveal_all: false,
        }
    }
}

pub struct VisualsPlugin;

impl Plugin for VisualsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PowerWireVisualTracker>()
            .init_resource::<FogVisibilityTracker>()
            .add_systems(PreStartup, init_visual_assets)
            .add_systems(PostStartup, (setup_fog_overlay, setup_terrain_overlay))
            .add_observer(on_drone_added)
            .add_observer(on_building_added)
            .add_observer(on_construction_site_added)
            .add_observer(on_ore_deposit_added)
            .add_observer(on_scrap_heap_added)
            .add_observer(on_forest_tile_added)
            .add_observer(on_water_tile_added)
            .add_observer(on_oil_well_added)
            .add_observer(on_resource_pile_added)
            .add_observer(on_match_entity_removed)
            .add_observer(on_match_reset_visuals)
            .add_systems(
                Update,
                (
                    toggle_fog_hotkey,
                    sync_fog_overlay_image,
                    sync_terrain_overlay_image,
                    sync_water_tile_materials,
                    sync_resource_tile_materials,
                    sync_power_wire_visuals,
                    sync_aerial_flight_visuals,
                    apply_fog_visibility,
                )
                    .chain(),
            );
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
        ore_mat: materials.add(Color::srgb(0.46, 0.35, 0.16)),
        ore_mid_mat: materials.add(Color::srgb(0.37, 0.29, 0.16)),
        ore_low_mat: materials.add(Color::srgb(0.28, 0.23, 0.15)),
        scrap_mat: materials.add(Color::srgb(0.36, 0.26, 0.22)),
        scrap_mid_mat: materials.add(Color::srgb(0.30, 0.23, 0.20)),
        scrap_low_mat: materials.add(Color::srgb(0.24, 0.20, 0.18)),
        forest_mat: materials.add(Color::srgb(0.12, 0.30, 0.13)),
        forest_mid_mat: materials.add(Color::srgb(0.15, 0.27, 0.14)),
        forest_low_mat: materials.add(Color::srgb(0.18, 0.24, 0.15)),
        water_crossing_mat: materials.add(Color::srgb(0.42, 0.63, 0.66)),
        water_shallow_mat: materials.add(Color::srgb(0.22, 0.54, 0.78)),
        water_mid_mat: materials.add(Color::srgb(0.13, 0.38, 0.68)),
        water_deep_mat: materials.add(Color::srgb(0.08, 0.25, 0.52)),
        oil_well_mat: materials.add(Color::srgb(0.11, 0.09, 0.15)),
        oil_well_low_mat: materials.add(Color::srgb(0.20, 0.18, 0.22)),
        ghost_blue_mat: materials.add(Color::srgba(0.25, 0.58, 0.96, 0.45)),
        ghost_red_mat: materials.add(Color::srgba(0.92, 0.30, 0.28, 0.45)),
        trench_mat: materials.add(Color::srgb(0.36, 0.28, 0.19)),
        transport_line_mat: materials.add(Color::srgb(0.18, 0.24, 0.32)),
        pipe_mat: materials.add(Color::srgb(0.20, 0.30, 0.40)),
        road_mat: materials.add(Color::srgb(0.24, 0.25, 0.28)),
        wire_on_mat: materials.add(Color::srgb(0.98, 0.88, 0.30)),
        wire_off_mat: materials.add(Color::srgb(0.38, 0.42, 0.48)),
        shrouded_red_mat: materials.add(Color::srgba(0.55, 0.28, 0.28, 0.65)),
        aerial_shadow_mat: materials.add(Color::srgba(0.02, 0.03, 0.06, 0.45)),
        pile_mats: std::array::from_fn(|i| {
            let base = resource_pile_color(ResourceKind::ALL[i]).to_srgba();
            materials.add(Color::srgb(
                base.red * 0.55,
                base.green * 0.55,
                base.blue * 0.55,
            ))
        }),
    };
    commands.insert_resource(assets);
}

pub fn faction_material(
    assets: &VisualAssets,
    faction: Faction,
    variant: u8,
) -> Handle<ColorMaterial> {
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
        DroneKind::Hub => (assets.rect.clone(), faction_material(assets, faction, 0)),
        DroneKind::Worker => (assets.diamond.clone(), faction_material(assets, faction, 2)),
        DroneKind::Constructor => (assets.rect.clone(), faction_material(assets, faction, 1)),
        DroneKind::Harvester => (assets.hex.clone(), faction_material(assets, faction, 1)),
        DroneKind::Miner => (assets.diamond.clone(), faction_material(assets, faction, 1)),
        DroneKind::Transport => (assets.circle.clone(), faction_material(assets, faction, 1)),
        DroneKind::Repair => (assets.rect.clone(), faction_material(assets, faction, 2)),
        DroneKind::Supply => (assets.diamond.clone(), faction_material(assets, faction, 2)),
        DroneKind::Hauler => (assets.rect.clone(), faction_material(assets, faction, 0)),
        DroneKind::Tanker => (assets.circle.clone(), faction_material(assets, faction, 2)),
        DroneKind::Apc => (assets.hex.clone(), faction_material(assets, faction, 1)),
        DroneKind::LightCombat => (
            assets.triangle.clone(),
            faction_material(assets, faction, 0),
        ),
        DroneKind::Ifv => (assets.hex.clone(), faction_material(assets, faction, 0)),
        DroneKind::HeavyCombat => (assets.rect.clone(), faction_material(assets, faction, 0)),
        DroneKind::Artillery => (assets.hex.clone(), faction_material(assets, faction, 2)),
        DroneKind::Commander => (assets.diamond.clone(), faction_material(assets, faction, 0)),
        DroneKind::Surveillance => (
            assets.triangle.clone(),
            faction_material(assets, faction, 1),
        ),
    }
}

pub fn building_mesh_and_mat(
    assets: &VisualAssets,
    faction: Faction,
    kind: BuildingKind,
) -> (Handle<Mesh>, Handle<ColorMaterial>) {
    match kind {
        BuildingKind::Trench => (assets.trench_rect.clone(), assets.trench_mat.clone()),
        BuildingKind::TransportLine => (assets.rect.clone(), assets.transport_line_mat.clone()),
        BuildingKind::Pipe => (assets.rect.clone(), assets.pipe_mat.clone()),
        BuildingKind::Road => (assets.rect.clone(), assets.road_mat.clone()),
        BuildingKind::PowerPole => (assets.circle.clone(), faction_material(assets, faction, 1)),
        BuildingKind::PowerPlant
        | BuildingKind::WaterPump
        | BuildingKind::Pumpjack
        | BuildingKind::ParkingStation => {
            (assets.rect.clone(), faction_material(assets, faction, 1))
        }
        BuildingKind::LaunchStation => (assets.rect.clone(), assets.transport_line_mat.clone()),
        BuildingKind::StorageTank => (assets.circle.clone(), faction_material(assets, faction, 2)),
        BuildingKind::RepairStation
        | BuildingKind::AmmoDepot
        | BuildingKind::SupplyCache
        | BuildingKind::Warehouse => (assets.rect.clone(), faction_material(assets, faction, 2)),
        BuildingKind::Smelter
        | BuildingKind::Factory
        | BuildingKind::RecyclingPlant
        | BuildingKind::OilRefinery
        | BuildingKind::ChemicalPlant
        | BuildingKind::FuelingStation
        | BuildingKind::DroneCenter => (assets.rect.clone(), faction_material(assets, faction, 0)),
    }
}

fn on_drone_added(
    trigger: On<Add<Drone>>,
    mut commands: Commands,
    assets: Res<VisualAssets>,
    q: Query<(&Faction, &Drone)>,
) {
    let entity = trigger.entity;
    if let Ok((faction, drone)) = q.get(entity) {
        let (mesh, mat) = drone_mesh_and_mat(&assets, *faction, drone.kind);
        commands.entity(entity).try_insert((
            Mesh2d(mesh.clone()),
            MeshMaterial2d(mat),
            Visibility::Visible,
        ));
        if drone.kind.is_aerial() {
            commands.entity(entity).with_children(|parent| {
                parent.spawn((
                    AerialShadow,
                    Mesh2d(mesh),
                    MeshMaterial2d(assets.aerial_shadow_mat.clone()),
                    Transform::from_xyz(0.0, 0.0, -0.5).with_scale(Vec3::splat(0.82)),
                    Visibility::Hidden,
                ));
            });
        }
    }
}

fn on_building_added(
    trigger: On<Add<Building>>,
    mut commands: Commands,
    assets: Res<VisualAssets>,
    q: Query<(&Faction, &Building)>,
) {
    let entity = trigger.entity;
    if let Ok((faction, bldg)) = q.get(entity) {
        if bldg.kind == BuildingKind::RecyclingPlant {
            let (_, solid_mat) = building_mesh_and_mat(&assets, *faction, bldg.kind);
            // Full 6x2 footprint uses a low-contrast open yard pad; left 2x2 child is the solid impassable structure.
            commands.entity(entity).try_insert((
                Mesh2d(assets.rect.clone()),
                MeshMaterial2d(assets.transport_line_mat.clone()),
                Visibility::Visible,
            ));
            commands.entity(entity).with_children(|parent| {
                parent.spawn((
                    Mesh2d(assets.rect.clone()),
                    MeshMaterial2d(solid_mat),
                    Transform::from_xyz(-2.0 / 3.0, 0.0, 0.2).with_scale(Vec3::new(
                        1.0 / 3.0,
                        1.0,
                        1.0,
                    )),
                ));
            });
        } else if bldg.kind == BuildingKind::LaunchStation {
            // Full 4x2 footprint uses dark slate pad apron; leftmost 1x2 child is the impassable structure.
            let solid_mat = faction_material(&assets, *faction, 1);
            commands.entity(entity).try_insert((
                Mesh2d(assets.rect.clone()),
                MeshMaterial2d(assets.transport_line_mat.clone()),
                Visibility::Visible,
            ));
            commands.entity(entity).with_children(|parent| {
                parent.spawn((
                    Mesh2d(assets.rect.clone()),
                    MeshMaterial2d(solid_mat),
                    Transform::from_xyz(-0.75, 0.0, 0.2).with_scale(Vec3::new(0.25, 1.0, 1.0)),
                ));
            });
        } else {
            let (mesh, mat) = building_mesh_and_mat(&assets, *faction, bldg.kind);
            commands.entity(entity).try_insert((
                Mesh2d(mesh),
                MeshMaterial2d(mat),
                Visibility::Visible,
            ));
        }
    }
}

fn on_construction_site_added(
    trigger: On<Add<ConstructionSite>>,
    mut commands: Commands,
    assets: Res<VisualAssets>,
    q: Query<(&Faction, &ConstructionSite)>,
) {
    let entity = trigger.entity;
    if let Ok((faction, site)) = q.get(entity) {
        let (mesh, _) = building_mesh_and_mat(&assets, *faction, site.kind);
        let ghost_mat = match faction {
            Faction::Blue => assets.ghost_blue_mat.clone(),
            Faction::Red => assets.ghost_red_mat.clone(),
        };
        commands.entity(entity).try_insert((
            Mesh2d(mesh),
            MeshMaterial2d(ghost_mat),
            Visibility::Visible,
        ));
    }
}

fn resource_density_material(
    frac: f32,
    high: &Handle<ColorMaterial>,
    mid: &Handle<ColorMaterial>,
    low: &Handle<ColorMaterial>,
) -> Handle<ColorMaterial> {
    if frac >= 0.65 {
        high.clone()
    } else if frac >= 0.30 {
        mid.clone()
    } else {
        low.clone()
    }
}

fn on_ore_deposit_added(
    trigger: On<Add<OreDeposit>>,
    mut commands: Commands,
    cfg: Res<GameConfig>,
    assets: Res<VisualAssets>,
    mut q: Query<(&OreDeposit, &mut Transform)>,
) {
    let half = cfg.map.build_grid_size * 0.5;
    let mat = if let Ok((ore, mut tf)) = q.get_mut(trigger.entity) {
        tf.scale = Vec3::splat(half);
        let frac = (ore.remaining / ore.max_ore.max(1.0)).clamp(0.0, 1.0);
        resource_density_material(
            frac,
            &assets.ore_mat,
            &assets.ore_mid_mat,
            &assets.ore_low_mat,
        )
    } else {
        assets.ore_mat.clone()
    };
    commands.entity(trigger.entity).try_insert((
        Mesh2d(assets.rect.clone()),
        MeshMaterial2d(mat),
        Visibility::Visible,
    ));
}

fn on_scrap_heap_added(
    trigger: On<Add<ScrapHeap>>,
    mut commands: Commands,
    cfg: Res<GameConfig>,
    assets: Res<VisualAssets>,
    mut q: Query<(&ScrapHeap, &mut Transform)>,
) {
    let half = cfg.map.build_grid_size * 0.5;
    let mat = if let Ok((scrap, mut tf)) = q.get_mut(trigger.entity) {
        tf.scale = Vec3::splat(half);
        let frac = (scrap.remaining / scrap.max_scrap.max(1.0)).clamp(0.0, 1.0);
        resource_density_material(
            frac,
            &assets.scrap_mat,
            &assets.scrap_mid_mat,
            &assets.scrap_low_mat,
        )
    } else {
        assets.scrap_mat.clone()
    };
    commands.entity(trigger.entity).try_insert((
        Mesh2d(assets.rect.clone()),
        MeshMaterial2d(mat),
        Visibility::Visible,
    ));
}

fn on_forest_tile_added(
    trigger: On<Add<ForestTile>>,
    mut commands: Commands,
    cfg: Res<GameConfig>,
    assets: Res<VisualAssets>,
    mut q: Query<(&ForestTile, &mut Transform)>,
) {
    let half = cfg.map.build_grid_size * 0.5;
    let mat = if let Ok((forest, mut tf)) = q.get_mut(trigger.entity) {
        tf.scale = Vec3::splat(half);
        let frac = (forest.remaining / forest.max_wood.max(1.0)).clamp(0.0, 1.0);
        resource_density_material(
            frac,
            &assets.forest_mat,
            &assets.forest_mid_mat,
            &assets.forest_low_mat,
        )
    } else {
        assets.forest_mat.clone()
    };
    commands.entity(trigger.entity).try_insert((
        Mesh2d(assets.rect.clone()),
        MeshMaterial2d(mat),
        Visibility::Visible,
    ));
}

type OreMatSyncQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static OreDeposit,
        &'static mut MeshMaterial2d<ColorMaterial>,
    ),
    (Changed<OreDeposit>, Without<ScrapHeap>, Without<ForestTile>),
>;
type ScrapMatSyncQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static ScrapHeap,
        &'static mut MeshMaterial2d<ColorMaterial>,
    ),
    (Changed<ScrapHeap>, Without<OreDeposit>, Without<ForestTile>),
>;
type ForestMatSyncQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static ForestTile,
        &'static mut MeshMaterial2d<ColorMaterial>,
    ),
    (Changed<ForestTile>, Without<OreDeposit>, Without<ScrapHeap>),
>;

fn sync_resource_tile_materials(
    assets: Res<VisualAssets>,
    perf: Option<Res<PerfCollector>>,
    mut ores_q: OreMatSyncQuery,
    mut scraps_q: ScrapMatSyncQuery,
    mut forests_q: ForestMatSyncQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::AppVisuals));
    for (ore, mut mat) in ores_q.iter_mut() {
        let frac = (ore.remaining / ore.max_ore.max(1.0)).clamp(0.0, 1.0);
        let desired = resource_density_material(
            frac,
            &assets.ore_mat,
            &assets.ore_mid_mat,
            &assets.ore_low_mat,
        );
        if mat.0 != desired {
            mat.0 = desired;
        }
    }
    for (scrap, mut mat) in scraps_q.iter_mut() {
        let frac = (scrap.remaining / scrap.max_scrap.max(1.0)).clamp(0.0, 1.0);
        let desired = resource_density_material(
            frac,
            &assets.scrap_mat,
            &assets.scrap_mid_mat,
            &assets.scrap_low_mat,
        );
        if mat.0 != desired {
            mat.0 = desired;
        }
    }
    for (forest, mut mat) in forests_q.iter_mut() {
        let frac = (forest.remaining / forest.max_wood.max(1.0)).clamp(0.0, 1.0);
        let desired = resource_density_material(
            frac,
            &assets.forest_mat,
            &assets.forest_mid_mat,
            &assets.forest_low_mat,
        );
        if mat.0 != desired {
            mat.0 = desired;
        }
    }
}

fn water_material_for_tile(assets: &VisualAssets, tile: &WaterTile) -> Handle<ColorMaterial> {
    if tile.is_shallow_crossing {
        assets.water_crossing_mat.clone()
    } else if tile.depth_fraction >= WATER_DEEP_DEPTH_MIN {
        assets.water_deep_mat.clone()
    } else if tile.depth_fraction >= WATER_SHALLOW_DEPTH_MAX {
        assets.water_mid_mat.clone()
    } else {
        assets.water_shallow_mat.clone()
    }
}

fn on_water_tile_added(
    trigger: On<Add<WaterTile>>,
    mut commands: Commands,
    assets: Res<VisualAssets>,
    q: Query<&WaterTile>,
) {
    let mat = q
        .get(trigger.entity)
        .map(|w| water_material_for_tile(&assets, w))
        .unwrap_or_else(|_| assets.water_mid_mat.clone());
    commands.entity(trigger.entity).try_insert((
        Mesh2d(assets.rect.clone()),
        MeshMaterial2d(mat),
        Visibility::Visible,
    ));
}

fn on_oil_well_added(
    trigger: On<Add<OilWell>>,
    mut commands: Commands,
    cfg: Res<GameConfig>,
    assets: Res<VisualAssets>,
    mut q: Query<&mut Transform, With<OilWell>>,
) {
    let half = cfg.map.build_grid_size * 0.5;
    if let Ok(mut tf) = q.get_mut(trigger.entity) {
        tf.scale = Vec3::splat(half);
    }
    commands.entity(trigger.entity).try_insert((
        Mesh2d(assets.rect.clone()),
        MeshMaterial2d(assets.oil_well_mat.clone()),
        Visibility::Visible,
    ));
}

fn sync_water_tile_materials(
    assets: Res<VisualAssets>,
    perf: Option<Res<PerfCollector>>,
    mut q: Query<(&WaterTile, &mut MeshMaterial2d<ColorMaterial>), Changed<WaterTile>>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::AppVisuals));
    for (tile, mut mat) in q.iter_mut() {
        let desired = water_material_for_tile(&assets, tile);
        if mat.0 != desired {
            mat.0 = desired;
        }
    }
}

fn sync_power_wire_visuals(
    mut commands: Commands,
    assets: Res<VisualAssets>,
    fog: Res<FogOfWar>,
    wire_graph: Res<PowerWireGraph>,
    perf: Option<Res<PerfCollector>>,
    mut tracker: ResMut<PowerWireVisualTracker>,
    mut existing_q: Query<(Entity, &PowerWireVisual, &mut Visibility)>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::AppVisuals));
    if tracker.last_version != wire_graph.version {
        tracker.last_version = wire_graph.version;
        for (e, _, _) in existing_q.iter() {
            commands.entity(e).try_despawn();
        }
        // Overhead wire layer at z = 6.5 (strictly above units z=3..4 and below Fog of War z=20)
        for seg in &wire_graph.segments {
            let delta = seg.b - seg.a;
            let len = delta.length();
            if len < 1.0 {
                continue;
            }
            let mid = (seg.a + seg.b) * 0.5;
            let angle = delta.y.atan2(delta.x);
            let mat = if seg.energized {
                assets.wire_on_mat.clone()
            } else {
                assets.wire_off_mat.clone()
            };
            let vis = if seg.faction == Faction::Blue || fog.is_revealed(Faction::Blue, mid) {
                Visibility::Visible
            } else {
                Visibility::Hidden
            };
            commands.spawn((
                PowerWireVisual {
                    faction: seg.faction,
                    mid,
                },
                Mesh2d(assets.rect.clone()),
                MeshMaterial2d(mat),
                vis,
                Transform::from_xyz(mid.x, mid.y, 6.5)
                    .with_rotation(Quat::from_rotation_z(angle))
                    .with_scale(Vec3::new(len * 0.5, 1.5, 1.0)),
            ));
        }
    } else {
        for (_, wv, mut vis) in existing_q.iter_mut() {
            let desired = if wv.faction == Faction::Blue || fog.is_revealed(Faction::Blue, wv.mid) {
                Visibility::Visible
            } else {
                Visibility::Hidden
            };
            if *vis != desired {
                *vis = desired;
            }
        }
    }
}

fn on_resource_pile_added(
    trigger: On<Add<ResourcePile>>,
    mut commands: Commands,
    assets: Res<VisualAssets>,
    piles_q: Query<&ResourcePile>,
) {
    if let Ok(pile) = piles_q.get(trigger.entity) {
        commands.entity(trigger.entity).try_insert((
            Mesh2d(assets.rect.clone()),
            MeshMaterial2d(assets.pile_mats[pile.kind.index()].clone()),
            Visibility::Visible,
        ));
    }
}

fn on_match_entity_removed(trigger: On<Remove<MatchEntity>>, mut control: ResMut<PlayerControl>) {
    let entity = trigger.entity;
    if control.selected == Some(entity) {
        control.selected = None;
    }
    if control.assigning_transport == Some(entity) {
        control.assigning_transport = None;
    }
    if control.assigning_miner == Some(entity) {
        control.assigning_miner = None;
    }
    if control.assigning_recycling == Some(entity) {
        control.assigning_recycling = None;
    }
    if control.targeting_surveil == Some(entity) {
        control.targeting_surveil = None;
    }
}

#[allow(clippy::too_many_arguments)]
fn on_match_reset_visuals(
    _trigger: On<MatchResetWorld>,
    mut commands: Commands,
    cfg: Res<GameConfig>,
    mut control: ResMut<PlayerControl>,
    mut overlay: ResMut<FogOverlayVisual>,
    mut terrain_overlay: Option<ResMut<TerrainOverlayVisual>>,
    mut wire_tracker: ResMut<PowerWireVisualTracker>,
    mut fog_vis_tracker: ResMut<FogVisibilityTracker>,
    mut images: ResMut<Assets<Image>>,
    mut fog_overlay_q: Query<&mut Sprite, With<FogOverlay>>,
    wires_q: Query<Entity, With<PowerWireVisual>>,
) {
    control.selected = None;
    control.placing = None;
    control.trench_start = None;
    control.transport_line_points.clear();
    control.extending_transport_line = None;
    control.pipe_points.clear();
    control.road_points.clear();
    control.power_pole_points.clear();
    control.power_pole_anchor_existing = None;
    control.assigning_transport = None;
    control.assigning_miner = None;
    control.assigning_recycling = None;
    control.targeting_surveil = None;
    wire_tracker.last_version = u64::MAX;
    fog_vis_tracker.last_version = u64::MAX;
    if let Some(ref mut tov) = terrain_overlay {
        tov.last_terrain_version = u64::MAX;
        tov.last_fog_version = u64::MAX;
    }
    for we in wires_q.iter() {
        commands.entity(we).try_despawn();
    }

    let cell = cfg.fog_of_war.cell_size;
    let cols = (cfg.map.width / cell).ceil() as usize;
    let rows = (cfg.map.height / cell).ceil() as usize;
    let new_img = create_fog_image(cols, rows, &mut images);
    overlay.image = new_img.clone();
    overlay.cols = cols;
    overlay.rows = rows;
    overlay.last_version = 0;
    for mut sprite in fog_overlay_q.iter_mut() {
        sprite.image = new_img.clone();
        sprite.custom_size = Some(Vec2::new(cfg.map.width, cfg.map.height));
    }
}

pub fn create_fog_image(cols: usize, rows: usize, images: &mut Assets<Image>) -> Handle<Image> {
    let total = cols * rows;
    let mut data = vec![0u8; total * 4];
    for px in data.as_chunks_mut::<4>().0 {
        px[0] = 16;
        px[1] = 14;
        px[2] = 12;
        px[3] = 215;
    }

    let image = Image::new(
        Extent3d {
            width: cols as u32,
            height: rows as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    );
    images.add(image)
}

fn setup_fog_overlay(
    mut commands: Commands,
    cfg: Res<GameConfig>,
    fog: Res<FogOfWar>,
    mut images: ResMut<Assets<Image>>,
) {
    let handle = create_fog_image(fog.cols, fog.rows, &mut images);

    commands.spawn((
        FogOverlay,
        Sprite {
            image: handle.clone(),
            custom_size: Some(Vec2::new(cfg.map.width, cfg.map.height)),
            ..default()
        },
        Transform::from_xyz(0.0, 0.0, 20.0),
    ));

    commands.insert_resource(FogOverlayVisual {
        image: handle,
        cols: fog.cols,
        rows: fog.rows,
        last_version: 0,
    });
}

fn create_terrain_image(cols: usize, rows: usize, images: &mut Assets<Image>) -> Handle<Image> {
    let w = cols.max(1);
    let h = rows.max(1);
    let data = vec![0u8; w * h * 4];
    let mut image = Image::new(
        Extent3d {
            width: w as u32,
            height: h as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::nearest();
    images.add(image)
}

fn setup_terrain_overlay(
    mut commands: Commands,
    terrain: Res<TerrainElevation>,
    mut images: ResMut<Assets<Image>>,
) {
    let cols = terrain.cols.max(1);
    let rows = terrain.rows.max(1);
    let handle = create_terrain_image(cols, rows, &mut images);
    let (center, size) = if terrain.cols > 0 && terrain.rows > 0 {
        terrain.world_bounds_rect()
    } else {
        (Vec2::ZERO, Vec2::ONE)
    };

    commands.spawn((
        TerrainOverlay,
        Sprite {
            image: handle.clone(),
            custom_size: Some(size),
            ..default()
        },
        Transform::from_xyz(center.x, center.y, 0.10),
    ));

    commands.insert_resource(TerrainOverlayVisual {
        image: handle,
        cols,
        rows,
        last_terrain_version: u64::MAX,
        last_fog_version: u64::MAX,
        last_reveal_all: false,
    });
}

#[allow(clippy::too_many_arguments)]
fn sync_terrain_overlay_image(
    terrain: Res<TerrainElevation>,
    fog: Res<FogOfWar>,
    perf: Option<Res<PerfCollector>>,
    mut overlay: ResMut<TerrainOverlayVisual>,
    mut images: ResMut<Assets<Image>>,
    mut sprite_q: Query<(&mut Sprite, &mut Transform), With<TerrainOverlay>>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::AppVisuals));
    if terrain.cols == 0 || terrain.rows == 0 {
        return;
    }

    let resized = overlay.cols != terrain.cols || overlay.rows != terrain.rows;
    if resized {
        let new_img = create_terrain_image(terrain.cols, terrain.rows, &mut images);
        overlay.image = new_img.clone();
        overlay.cols = terrain.cols;
        overlay.rows = terrain.rows;
        overlay.last_terrain_version = u64::MAX;
        let (center, size) = terrain.world_bounds_rect();
        for (mut sprite, mut tf) in sprite_q.iter_mut() {
            sprite.image = new_img.clone();
            sprite.custom_size = Some(size);
            tf.translation.x = center.x;
            tf.translation.y = center.y;
        }
    }

    if overlay.last_terrain_version == terrain.version
        && overlay.last_fog_version == fog.version
        && overlay.last_reveal_all == fog.debug_reveal_all
    {
        return;
    }
    overlay.last_terrain_version = terrain.version;
    overlay.last_fog_version = fog.version;
    overlay.last_reveal_all = fog.debug_reveal_all;

    let (center, size) = terrain.world_bounds_rect();
    for (mut sprite, mut tf) in sprite_q.iter_mut() {
        sprite.custom_size = Some(size);
        tf.translation.x = center.x;
        tf.translation.y = center.y;
    }

    let cols = terrain.cols;
    let rows = terrain.rows;
    let g = terrain.cell_size;
    if let Some(mut img) = images.get_mut(&overlay.image)
        && let Some(data) = img.data.as_mut()
    {
        for iy in 0..rows {
            let gy = terrain.min_gy + iy as i32;
            let wy = (gy as f32 + 0.5) * g;
            let img_y = rows - 1 - iy;
            let row_off = iy * cols;
            let img_row_off = img_y * cols;
            for ix in 0..cols {
                let idx = row_off + ix;
                let offset = (img_row_off + ix) * 4;
                let elev = terrain.elevation[idx];
                let kind = terrain.kind[idx];
                let rgba: [u8; 4] = if elev == 0 && kind == CliffTileKind::Flat {
                    [0, 0, 0, 0]
                } else {
                    let gx = terrain.min_gx + ix as i32;
                    let wx = (gx as f32 + 0.5) * g;
                    if !fog.is_revealed(Faction::Blue, Vec2::new(wx, wy)) {
                        [0, 0, 0, 0]
                    } else {
                        match kind {
                            CliffTileKind::CliffFace => {
                                if elev >= 2 {
                                    [38, 36, 40, 255]
                                } else {
                                    [29, 28, 32, 255]
                                }
                            }
                            CliffTileKind::Ramp => {
                                if elev >= 2 {
                                    [96, 92, 81, 255]
                                } else {
                                    [76, 73, 64, 255]
                                }
                            }
                            CliffTileKind::Flat => {
                                if elev >= 2 {
                                    [84, 85, 88, 255]
                                } else {
                                    [63, 65, 69, 255]
                                }
                            }
                        }
                    }
                };
                if offset + 3 < data.len() {
                    data[offset] = rgba[0];
                    data[offset + 1] = rgba[1];
                    data[offset + 2] = rgba[2];
                    data[offset + 3] = rgba[3];
                }
            }
        }
    }
}

fn toggle_fog_hotkey(
    keys: Res<ButtonInput<KeyCode>>,
    control: Option<Res<crate::PlayerControl>>,
    mut fog: ResMut<FogOfWar>,
) {
    if keys.just_pressed(KeyCode::KeyF) && control.is_none_or(|c| c.assigning_sector.is_none()) {
        fog.debug_reveal_all = !fog.debug_reveal_all;
        fog.timer = 999.0;
        fog.version = fog.version.wrapping_add(1);
    }
}

fn sync_fog_overlay_image(
    fog: Res<FogOfWar>,
    perf: Option<Res<PerfCollector>>,
    mut overlay: ResMut<FogOverlayVisual>,
    mut images: ResMut<Assets<Image>>,
    mut sprite_q: Query<&mut Sprite, With<FogOverlay>>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::AppFogOverlay));
    if overlay.cols != fog.cols || overlay.rows != fog.rows {
        let new_img = create_fog_image(fog.cols, fog.rows, &mut images);
        overlay.image = new_img.clone();
        overlay.cols = fog.cols;
        overlay.rows = fog.rows;
        overlay.last_version = 0;
        for mut sprite in sprite_q.iter_mut() {
            sprite.image = new_img.clone();
            sprite.custom_size = Some(Vec2::new(fog.map_width, fog.map_height));
        }
    }

    if overlay.last_version == fog.version {
        return;
    }
    overlay.last_version = fog.version;

    let cols = fog.cols;
    let rows = fog.rows;
    if let Some(mut img) = images.get_mut(&overlay.image)
        && let Some(data) = img.data.as_mut()
    {
        for cy in 0..rows {
            let img_y = rows - 1 - cy;
            for cx in 0..cols {
                let state = fog.blue[cy * cols + cx];
                let alpha = if fog.debug_reveal_all {
                    0u8
                } else {
                    match state {
                        FogCellState::Visible => 0u8,
                        FogCellState::Shrouded => 115u8,
                        FogCellState::Unexplored => 210u8,
                    }
                };
                let offset = (img_y * cols + cx) * 4;
                if offset + 3 < data.len() {
                    data[offset] = 18;
                    data[offset + 1] = 15;
                    data[offset + 2] = 12;
                    data[offset + 3] = alpha;
                }
            }
        }
    }
}

type FogOreQuery<'w, 's> = Query<
    'w,
    's,
    (&'static Transform, &'static mut Visibility),
    (
        With<OreDeposit>,
        Without<ScrapHeap>,
        Without<ForestTile>,
        Without<WaterTile>,
        Without<OilWell>,
        Without<ResourcePile>,
        Without<Faction>,
    ),
>;
type FogScrapQuery<'w, 's> = Query<
    'w,
    's,
    (&'static Transform, &'static mut Visibility),
    (
        With<ScrapHeap>,
        Without<OreDeposit>,
        Without<ForestTile>,
        Without<WaterTile>,
        Without<OilWell>,
        Without<ResourcePile>,
        Without<Faction>,
    ),
>;
type FogForestQuery<'w, 's> = Query<
    'w,
    's,
    (&'static Transform, &'static mut Visibility),
    (
        With<ForestTile>,
        Without<OreDeposit>,
        Without<ScrapHeap>,
        Without<WaterTile>,
        Without<OilWell>,
        Without<ResourcePile>,
        Without<Faction>,
    ),
>;
type FogWaterQuery<'w, 's> = Query<
    'w,
    's,
    (&'static Transform, &'static mut Visibility),
    (
        With<WaterTile>,
        Without<OreDeposit>,
        Without<ScrapHeap>,
        Without<ForestTile>,
        Without<OilWell>,
        Without<ResourcePile>,
        Without<Faction>,
    ),
>;
type FogOilWellQuery<'w, 's> = Query<
    'w,
    's,
    (&'static Transform, &'static mut Visibility),
    (
        With<OilWell>,
        Without<OreDeposit>,
        Without<ScrapHeap>,
        Without<ForestTile>,
        Without<WaterTile>,
        Without<ResourcePile>,
        Without<Faction>,
    ),
>;
type FogPileQuery<'w, 's> = Query<
    'w,
    's,
    (&'static Transform, &'static mut Visibility),
    (
        With<ResourcePile>,
        Without<OreDeposit>,
        Without<ScrapHeap>,
        Without<ForestTile>,
        Without<WaterTile>,
        Without<OilWell>,
        Without<Faction>,
    ),
>;
type FogDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Transform,
        &'static Drone,
        Option<&'static HubState>,
        Has<EmbarkedIn>,
        &'static mut Visibility,
    ),
    (
        Without<OreDeposit>,
        Without<ScrapHeap>,
        Without<ForestTile>,
        Without<WaterTile>,
        Without<OilWell>,
        Without<ResourcePile>,
        Without<Building>,
        Without<ConstructionSite>,
    ),
>;
type FogBuildingQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Transform,
        &'static Building,
        &'static mut Visibility,
        &'static mut MeshMaterial2d<ColorMaterial>,
    ),
    (
        Without<OreDeposit>,
        Without<ScrapHeap>,
        Without<ForestTile>,
        Without<WaterTile>,
        Without<OilWell>,
        Without<ResourcePile>,
        Without<Drone>,
        Without<ConstructionSite>,
    ),
>;
type FogSiteQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Transform,
        &'static mut Visibility,
    ),
    (
        With<ConstructionSite>,
        Without<OreDeposit>,
        Without<ScrapHeap>,
        Without<ForestTile>,
        Without<WaterTile>,
        Without<OilWell>,
        Without<ResourcePile>,
        Without<Drone>,
        Without<Building>,
    ),
>;

#[allow(clippy::too_many_arguments)]
fn apply_fog_visibility(
    mut fog: ResMut<FogOfWar>,
    assets: Res<VisualAssets>,
    perf: Option<Res<PerfCollector>>,
    mut fog_tracker: ResMut<FogVisibilityTracker>,
    mut ore_q: FogOreQuery,
    mut scrap_q: FogScrapQuery,
    mut forest_q: FogForestQuery,
    mut water_q: FogWaterQuery,
    mut oil_well_q: FogOilWellQuery,
    mut pile_q: FogPileQuery,
    mut drone_q: FogDroneQuery,
    mut bldg_q: FogBuildingQuery,
    mut site_q: FogSiteQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::AppVisuals));
    let fog_dirty = fog_tracker.last_version != fog.version
        || fog_tracker.last_reveal_all != fog.debug_reveal_all;
    fog_tracker.last_version = fog.version;
    fog_tracker.last_reveal_all = fog.debug_reveal_all;

    // Static world tiles (Ore, Scrap, Forest, Water, Oil Wells): only re-scan when fog actually
    // changed, and only write `Visibility` on actual transitions to avoid dirtying thousands of
    // static mesh entities every frame.
    if fog_dirty {
        for (tf, mut vis) in ore_q.iter_mut() {
            let desired = if fog.is_revealed(Faction::Blue, tf.translation.truncate()) {
                Visibility::Visible
            } else {
                Visibility::Hidden
            };
            vis.set_if_neq(desired);
        }
        for (tf, mut vis) in scrap_q.iter_mut() {
            let desired = if fog.is_revealed(Faction::Blue, tf.translation.truncate()) {
                Visibility::Visible
            } else {
                Visibility::Hidden
            };
            vis.set_if_neq(desired);
        }
        for (tf, mut vis) in forest_q.iter_mut() {
            let desired = if fog.is_revealed(Faction::Blue, tf.translation.truncate()) {
                Visibility::Visible
            } else {
                Visibility::Hidden
            };
            vis.set_if_neq(desired);
        }
        for (tf, mut vis) in water_q.iter_mut() {
            let desired = if fog.is_revealed(Faction::Blue, tf.translation.truncate()) {
                Visibility::Visible
            } else {
                Visibility::Hidden
            };
            vis.set_if_neq(desired);
        }
        for (tf, mut vis) in oil_well_q.iter_mut() {
            let desired = if fog.is_revealed(Faction::Blue, tf.translation.truncate()) {
                Visibility::Visible
            } else {
                Visibility::Hidden
            };
            vis.set_if_neq(desired);
        }
    }

    for (tf, mut vis) in pile_q.iter_mut() {
        let desired = if fog.is_revealed(Faction::Blue, tf.translation.truncate()) {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
        vis.set_if_neq(desired);
    }

    // Enemy drones (including Hub in vehicle mode; deployed Hub acts as structure)
    for (entity, faction, tf, _drone, hub_state, is_embarked, mut vis) in drone_q.iter_mut() {
        if is_embarked {
            vis.set_if_neq(Visibility::Hidden);
            continue;
        }
        if *faction == Faction::Blue {
            vis.set_if_neq(Visibility::Visible);
            continue;
        }
        let pos = tf.translation.truncate();
        let is_building_hub = hub_state.is_some_and(|h| h.mode == HubMode::Building);
        let desired = if fog.is_visible(Faction::Blue, pos) {
            if is_building_hub {
                fog.blue_seen_buildings.insert(entity);
            }
            Visibility::Visible
        } else if is_building_hub && fog.blue_seen_buildings.contains(&entity) {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
        vis.set_if_neq(desired);
    }

    // Enemy buildings: stay on map shrouded once ever seen
    for (entity, faction, tf, building, mut vis, mut mat) in bldg_q.iter_mut() {
        if *faction == Faction::Blue {
            vis.set_if_neq(Visibility::Visible);
            continue;
        }
        let pos = tf.translation.truncate();
        if fog.is_visible(Faction::Blue, pos) {
            fog.blue_seen_buildings.insert(entity);
            vis.set_if_neq(Visibility::Visible);
            let (_, normal_mat) = building_mesh_and_mat(&assets, *faction, building.kind);
            if mat.0 != normal_mat {
                mat.0 = normal_mat;
            }
        } else if fog.blue_seen_buildings.contains(&entity) {
            vis.set_if_neq(Visibility::Visible);
            let desired_mat = if building.kind == BuildingKind::Road {
                &assets.road_mat
            } else {
                &assets.shrouded_red_mat
            };
            if mat.0 != *desired_mat {
                mat.0 = desired_mat.clone();
            }
        } else {
            vis.set_if_neq(Visibility::Hidden);
        }
    }

    // Enemy construction sites: hidden unless visible
    for (faction, tf, mut vis) in site_q.iter_mut() {
        if *faction == Faction::Blue {
            vis.set_if_neq(Visibility::Visible);
            continue;
        }
        let desired = if fog.is_visible(Faction::Blue, tf.translation.truncate()) {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
        vis.set_if_neq(desired);
    }
}

/// Shared aerial drone visuals: smoothly scales airborne drones upward to convey altitude and
/// positions/shows a world-aligned ground shadow underneath every flying aerial drone.
fn sync_aerial_flight_visuals(
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    mut aerial_q: Query<
        (&Drone, &AerialFlight, &mut Transform, Option<&Children>),
        Without<AerialShadow>,
    >,
    mut shadow_q: Query<(&mut Transform, &mut Visibility), With<AerialShadow>>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::AppVisuals));
    for (drone, flight, mut tf, children_opt) in aerial_q.iter_mut() {
        if !drone.kind.is_aerial() {
            continue;
        }
        let base_r = drone.kind.stats(&cfg).body_radius;
        let cur_scale = base_r * flight.visual_scale_mult();
        tf.scale = Vec3::splat(cur_scale);
        tf.translation.z = flight.world_z();

        let Some(children) = children_opt else {
            continue;
        };
        let inv_rot = tf.rotation.inverse();
        let inv_scale = 1.0 / cur_scale.max(1.0);
        for child in children.iter() {
            let Ok((mut stf, mut svis)) = shadow_q.get_mut(child) else {
                continue;
            };
            if flight.altitude > 0.02 {
                *svis = Visibility::Inherited;
                let world_off = Vec3::new(14.0 * flight.altitude, -16.0 * flight.altitude, 0.0);
                let local_xy = (inv_rot * world_off) * inv_scale;
                // Place shadow at world z = 2.1 (above ground/buildings at 2.0, below units & flying drone)
                let local_z = (2.1 - tf.translation.z) * inv_scale;
                stf.translation = Vec3::new(local_xy.x, local_xy.y, local_z);
                stf.scale = Vec3::splat(0.84 - 0.12 * flight.altitude);
            } else {
                *svis = Visibility::Hidden;
            }
        }
    }
}
