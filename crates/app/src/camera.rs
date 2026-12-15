use bevy::input::mouse::{MouseMotion, MouseScrollUnit, MouseWheel};
use bevy::prelude::*;

use sim::config::GameConfig;
use sim::core::MatchResetWorld;
use sim::map::effective_start_x_offset;
use sim::perf::{PerfCollector, PerfScope};

use crate::PlayerControl;

/// Marker for the ground plane.
#[derive(Component)]
pub struct MapGround;

/// Tracks the smoothed target zoom level for the 2D camera.
#[derive(Component)]
pub struct CameraZoomTarget {
    pub target_scale: f32,
}

pub struct CameraPlugin;

impl Plugin for CameraPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setup_camera_and_ground)
            .add_observer(on_match_reset_camera)
            .add_systems(Update, (camera_pan_and_zoom, update_cursor_world));
    }
}

fn on_match_reset_camera(
    _trigger: On<MatchResetWorld>,
    cfg: Res<GameConfig>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    mut ground_q: Query<(&mut Mesh2d, &mut MeshMaterial2d<ColorMaterial>), With<MapGround>>,
    mut cam_q: Query<(&mut Transform, &mut CameraZoomTarget, &mut Projection), With<Camera2d>>,
) {
    let [r, g, b] = cfg.map.ground_color;
    for (mut mesh, mut mat) in ground_q.iter_mut() {
        mesh.0 = meshes.add(Rectangle::new(cfg.map.width, cfg.map.height));
        mat.0 = materials.add(Color::srgb(r, g, b));
    }

    let start_x = effective_start_x_offset(&cfg);
    for (mut tf, mut zoom_target, mut proj) in cam_q.iter_mut() {
        tf.translation.x = -start_x + 120.0;
        tf.translation.y = 0.0;
        zoom_target.target_scale = cfg.camera.initial_zoom;
        if let Projection::Orthographic(ref mut ortho) = *proj {
            ortho.scale = cfg.camera.initial_zoom;
        }
    }
}

fn setup_camera_and_ground(
    mut commands: Commands,
    cfg: Res<GameConfig>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<ColorMaterial>>,
) {
    let start_x = effective_start_x_offset(&cfg);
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

    let [r, g, b] = cfg.map.ground_color;
    commands.spawn((
        MapGround,
        Mesh2d(meshes.add(Rectangle::new(cfg.map.width, cfg.map.height))),
        MeshMaterial2d(materials.add(Color::srgb(r, g, b))),
        Transform::from_xyz(0.0, 0.0, -10.0),
    ));
}

#[allow(clippy::too_many_arguments)]
fn camera_pan_and_zoom(
    time: Res<Time<Real>>,
    cfg: Res<GameConfig>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    mut wheel: MessageReader<MouseWheel>,
    mut motion: MessageReader<MouseMotion>,
    perf: Option<Res<PerfCollector>>,
    mut cam_q: Query<(&mut Transform, &mut Projection, &mut CameraZoomTarget), With<Camera2d>>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::AppCamera));
    let Ok((mut tf, mut proj, mut zoom_target)) = cam_q.single_mut() else {
        return;
    };

    let scale = match &*proj {
        Projection::Orthographic(ortho) => ortho.scale,
        _ => 1.0,
    };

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

    if mouse_buttons.pressed(MouseButton::Middle) {
        for ev in motion.read() {
            tf.translation.x -= ev.delta.x * scale;
            tf.translation.y += ev.delta.y * scale;
        }
    } else {
        motion.clear();
    }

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
        zoom_target.target_scale =
            (zoom_target.target_scale * factor).clamp(cfg.camera.min_zoom, cfg.camera.max_zoom);
    }

    if let Projection::Orthographic(ref mut ortho) = *proj {
        let alpha = 1.0 - (-cfg.camera.zoom_smoothing * time.delta_secs()).exp();
        ortho.scale += (zoom_target.target_scale - ortho.scale) * alpha;
        if (zoom_target.target_scale - ortho.scale).abs() < 0.0005 {
            ortho.scale = zoom_target.target_scale;
        }
    }

    let hw = cfg.map.width * 0.55;
    let hh = cfg.map.height * 0.55;
    tf.translation.x = tf.translation.x.clamp(-hw, hw);
    tf.translation.y = tf.translation.y.clamp(-hh, hh);
}

fn update_cursor_world(
    window_q: Query<&Window>,
    cam_q: Query<(&Camera, &GlobalTransform), With<Camera2d>>,
    perf: Option<Res<PerfCollector>>,
    mut control: ResMut<PlayerControl>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::AppCamera));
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
