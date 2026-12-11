use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use std::collections::HashSet;

use crate::config::GameConfig;
use crate::map::building_mesh_and_mat;
use crate::types::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FogCellState {
    Unexplored,
    Shrouded,
    Visible,
}

/// Marker for the world-space Fog of War overlay sprite.
#[derive(Component)]
pub struct FogOverlay;

#[derive(Resource)]
pub struct FogOfWar {
    pub cols: usize,
    pub rows: usize,
    pub cell_size: f32,
    pub map_width: f32,
    pub map_height: f32,
    pub blue: Vec<FogCellState>,
    pub red: Vec<FogCellState>,
    pub debug_reveal_all: bool,
    pub timer: f32,
    pub overlay_image: Handle<Image>,
    /// Enemy buildings ever seen by Blue (stay visible as shrouded silhouettes).
    pub blue_seen_buildings: HashSet<Entity>,
}

impl FogOfWar {
    pub fn world_to_cell(&self, pos: Vec2) -> (usize, usize) {
        let fx = ((pos.x + self.map_width * 0.5) / self.cell_size).floor() as isize;
        let fy = ((pos.y + self.map_height * 0.5) / self.cell_size).floor() as isize;
        let cx = fx.clamp(0, self.cols as isize - 1) as usize;
        let cy = fy.clamp(0, self.rows as isize - 1) as usize;
        (cx, cy)
    }

    pub fn state_at(&self, faction: Faction, pos: Vec2) -> FogCellState {
        let (cx, cy) = self.world_to_cell(pos);
        let idx = cy * self.cols + cx;
        match faction {
            Faction::Blue => self.blue[idx],
            Faction::Red => self.red[idx],
        }
    }

    pub fn is_visible(&self, faction: Faction, pos: Vec2) -> bool {
        if faction == Faction::Blue && self.debug_reveal_all {
            return true;
        }
        self.state_at(faction, pos) == FogCellState::Visible
    }

    pub fn is_revealed(&self, faction: Faction, pos: Vec2) -> bool {
        if faction == Faction::Blue && self.debug_reveal_all {
            return true;
        }
        self.state_at(faction, pos) != FogCellState::Unexplored
    }

    pub fn rebuild(&mut self, cfg: &GameConfig, images: &mut Assets<Image>) -> Handle<Image> {
        let cell = cfg.fog_of_war.cell_size;
        let cols = (cfg.map.width / cell).ceil() as usize;
        let rows = (cfg.map.height / cell).ceil() as usize;
        let total = cols * rows;

        let handle = create_fog_image(cols, rows, images);
        self.cols = cols;
        self.rows = rows;
        self.cell_size = cell;
        self.map_width = cfg.map.width;
        self.map_height = cfg.map.height;
        self.blue = vec![FogCellState::Unexplored; total];
        self.red = vec![FogCellState::Unexplored; total];
        self.blue_seen_buildings.clear();
        self.timer = 999.0;
        self.overlay_image = handle.clone();
        handle
    }

    fn grid_mut(&mut self, faction: Faction) -> &mut Vec<FogCellState> {
        match faction {
            Faction::Blue => &mut self.blue,
            Faction::Red => &mut self.red,
        }
    }
}

pub struct FogPlugin;

impl Plugin for FogPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setup_fog_of_war)
            .add_systems(Update, (toggle_fog_hotkey, update_fog_of_war, apply_fog_visibility));
    }
}

fn create_fog_image(cols: usize, rows: usize, images: &mut Assets<Image>) -> Handle<Image> {
    let total = cols * rows;
    let mut data = vec![0u8; total * 4];
    for px in data.chunks_exact_mut(4) {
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

fn setup_fog_of_war(
    mut commands: Commands,
    cfg: Res<GameConfig>,
    mut images: ResMut<Assets<Image>>,
) {
    let cell = cfg.fog_of_war.cell_size;
    let cols = (cfg.map.width / cell).ceil() as usize;
    let rows = (cfg.map.height / cell).ceil() as usize;
    let total = cols * rows;
    let handle = create_fog_image(cols, rows, &mut images);

    commands.spawn((
        FogOverlay,
        Sprite {
            image: handle.clone(),
            custom_size: Some(Vec2::new(cfg.map.width, cfg.map.height)),
            ..default()
        },
        Transform::from_xyz(0.0, 0.0, 20.0),
    ));

    commands.insert_resource(FogOfWar {
        cols,
        rows,
        cell_size: cell,
        map_width: cfg.map.width,
        map_height: cfg.map.height,
        blue: vec![FogCellState::Unexplored; total],
        red: vec![FogCellState::Unexplored; total],
        debug_reveal_all: false,
        timer: 999.0,
        overlay_image: handle,
        blue_seen_buildings: HashSet::new(),
    });
}

fn toggle_fog_hotkey(keys: Res<ButtonInput<KeyCode>>, mut fog: ResMut<FogOfWar>) {
    if keys.just_pressed(KeyCode::KeyF) {
        fog.debug_reveal_all = !fog.debug_reveal_all;
        fog.timer = 999.0; // force immediate texture refresh
    }
}

fn update_fog_of_war(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    mut fog: ResMut<FogOfWar>,
    mut images: ResMut<Assets<Image>>,
    sensors_q: Query<(&Faction, &Transform, &VisionRadius, Option<&Power>)>,
) {
    fog.timer += time.delta_secs();
    if fog.timer < cfg.fog_of_war.update_interval {
        return;
    }
    fog.timer = 0.0;

    // Demote previously visible cells to shrouded
    for cell in fog.blue.iter_mut() {
        if *cell == FogCellState::Visible {
            *cell = FogCellState::Shrouded;
        }
    }
    for cell in fog.red.iter_mut() {
        if *cell == FogCellState::Visible {
            *cell = FogCellState::Shrouded;
        }
    }

    let cols = fog.cols;
    let rows = fog.rows;
    let cell_size = fog.cell_size;
    let half_w = fog.map_width * 0.5;
    let half_h = fog.map_height * 0.5;

    for (faction, tf, vision, power) in sensors_q.iter() {
        // Offline drones cannot sense the environment (design.txt L92)
        if let Some(p) = power {
            if p.is_offline() {
                continue;
            }
        }
        let pos = tf.translation.truncate();
        let r = vision.0;
        let r2 = r * r;

        let min_cx = (((pos.x - r + half_w) / cell_size).floor() as isize).clamp(0, cols as isize - 1) as usize;
        let max_cx = (((pos.x + r + half_w) / cell_size).ceil() as isize).clamp(0, cols as isize - 1) as usize;
        let min_cy = (((pos.y - r + half_h) / cell_size).floor() as isize).clamp(0, rows as isize - 1) as usize;
        let max_cy = (((pos.y + r + half_h) / cell_size).ceil() as isize).clamp(0, rows as isize - 1) as usize;

        let grid = fog.grid_mut(*faction);
        for cy in min_cy..=max_cy {
            let wy = (cy as f32 + 0.5) * cell_size - half_h;
            let dy = wy - pos.y;
            let dy2 = dy * dy;
            for cx in min_cx..=max_cx {
                let wx = (cx as f32 + 0.5) * cell_size - half_w;
                let dx = wx - pos.x;
                if dx * dx + dy2 <= r2 {
                    grid[cy * cols + cx] = FogCellState::Visible;
                }
            }
        }
    }

    // Update overlay image for Blue player (note image Y=0 is top, world Y=+half_h is top)
    if let Some(mut img) = images.get_mut(&fog.overlay_image) {
        if let Some(data) = img.data.as_mut() {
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
}

fn apply_fog_visibility(
    mut fog: ResMut<FogOfWar>,
    assets: Res<VisualAssets>,
    mut ore_q: Query<(&Transform, &mut Visibility), (With<OreDeposit>, Without<ScrapHeap>, Without<Faction>)>,
    mut scrap_q: Query<(&Transform, &mut Visibility), (With<ScrapHeap>, Without<OreDeposit>, Without<Faction>)>,
    mut drone_q: Query<
        (Entity, &Faction, &Transform, &Drone, Option<&HubState>, &mut Visibility),
        (Without<OreDeposit>, Without<ScrapHeap>, Without<Building>, Without<ConstructionSite>),
    >,
    mut bldg_q: Query<
        (
            Entity,
            &Faction,
            &Transform,
            &Building,
            &mut Visibility,
            &mut MeshMaterial2d<ColorMaterial>,
        ),
        (Without<OreDeposit>, Without<ScrapHeap>, Without<Drone>, Without<ConstructionSite>),
    >,
    mut site_q: Query<
        (&Faction, &Transform, &mut Visibility),
        (
            With<ConstructionSite>,
            Without<OreDeposit>,
            Without<ScrapHeap>,
            Without<Drone>,
            Without<Building>,
        ),
    >,
) {
    // Ore deposits & Scrap heaps: hidden until revealed by Blue
    for (tf, mut vis) in ore_q.iter_mut() {
        let revealed = fog.is_revealed(Faction::Blue, tf.translation.truncate());
        *vis = if revealed {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
    }
    for (tf, mut vis) in scrap_q.iter_mut() {
        let revealed = fog.is_revealed(Faction::Blue, tf.translation.truncate());
        *vis = if revealed {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
    }

    // Enemy drones (including Hub in vehicle mode; deployed Hub acts as structure)
    for (entity, faction, tf, _drone, hub_state, mut vis) in drone_q.iter_mut() {
        if *faction == Faction::Blue {
            *vis = Visibility::Visible;
            continue;
        }
        let pos = tf.translation.truncate();
        let is_building_hub = hub_state.is_some_and(|h| h.mode == HubMode::Building);
        if fog.is_visible(Faction::Blue, pos) {
            *vis = Visibility::Visible;
            if is_building_hub {
                fog.blue_seen_buildings.insert(entity);
            }
        } else if is_building_hub && fog.blue_seen_buildings.contains(&entity) {
            *vis = Visibility::Visible;
        } else {
            *vis = Visibility::Hidden;
        }
    }

    // Enemy buildings: stay on map shrouded once ever seen
    for (entity, faction, tf, building, mut vis, mut mat) in bldg_q.iter_mut() {
        if *faction == Faction::Blue {
            *vis = Visibility::Visible;
            continue;
        }
        let pos = tf.translation.truncate();
        if fog.is_visible(Faction::Blue, pos) {
            fog.blue_seen_buildings.insert(entity);
            *vis = Visibility::Visible;
            let (_, normal_mat) = building_mesh_and_mat(&assets, *faction, building.kind);
            mat.0 = normal_mat;
        } else if fog.blue_seen_buildings.contains(&entity) {
            *vis = Visibility::Visible;
            mat.0 = assets.shrouded_red_mat.clone();
        } else {
            *vis = Visibility::Hidden;
        }
    }

    // Enemy construction sites: hidden unless visible
    for (faction, tf, mut vis) in site_q.iter_mut() {
        if *faction == Faction::Blue {
            *vis = Visibility::Visible;
            continue;
        }
        *vis = if fog.is_visible(Faction::Blue, tf.translation.truncate()) {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
    }
}
