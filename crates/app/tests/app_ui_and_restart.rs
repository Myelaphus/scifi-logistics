use bevy::gizmos::config::{DefaultGizmoConfigGroup, GizmoConfig, GizmoConfigStore};
use bevy::gizmos::gizmos::GizmoStorage;
use bevy::input::mouse::{MouseMotion, MouseWheel};
use bevy::prelude::*;
use scifi_logistics::AppPlugins;
use scifi_logistics::PlayerControl;
use scifi_logistics::camera::CameraZoomTarget;
use scifi_logistics::ui::{MatchClock, MatchRestartRequest};
use scifi_logistics::visuals::FogOverlay;
use sim::SimPlugins;
use sim::config::GameConfig;
use sim::types::{
    BuildQueueCounter, BuildingKind, Drone, DroneKind, Faction, MatchOutcome, SimSpeed,
};

fn build_app_headless() -> App {
    let mut cfg = GameConfig::load_from_disk();
    cfg.perf.write_log_file = false;
    let mut gizmo_store = GizmoConfigStore::default();
    gizmo_store.insert(GizmoConfig::default(), DefaultGizmoConfigGroup);
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .init_resource::<Assets<Mesh>>()
        .init_resource::<Assets<ColorMaterial>>()
        .init_resource::<Assets<Image>>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .add_message::<MouseWheel>()
        .add_message::<MouseMotion>()
        .insert_resource(gizmo_store)
        .init_resource::<GizmoStorage<DefaultGizmoConfigGroup, ()>>()
        .insert_resource(cfg)
        .add_plugins((SimPlugins, AppPlugins));
    app
}

#[test]
fn grid_based_building_and_interactive_trench_drawing_work() {
    let mut app = build_app_headless();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;

    // 1. Verify grid snapping aligns arbitrary coordinates to build-grid cell centers
    let snapped = sim::map::snap_to_build_grid(Vec2::new(13.7, -91.2), &cfg);
    assert_eq!(snapped, Vec2::new(0.5 * g, -2.5 * g));

    // 2. Verify compute_trench_line creates continuous grid-aligned oriented segments
    let diag = sim::map::compute_trench_line(Vec2::new(0.0, 0.0), Vec2::new(160.0, 160.0), &cfg);
    assert_eq!(diag.len(), 5);
    for i in 1..diag.len() {
        let step = diag[i].0 - diag[i - 1].0;
        assert!(
            step.x.abs() <= g + 0.01 && step.y.abs() <= g + 0.01,
            "Trench cells must be 8-connected on the build grid"
        );
    }
    assert!((diag[0].1 - std::f32::consts::FRAC_PI_4).abs() < 0.01);

    // 3. Verify interactive Trench mouse controls in UiPlugin:
    //    Left-click start -> Move -> Right-click cancels; then Left-click start -> Move -> Left-click finalizes!
    app.world_mut().resource_mut::<PlayerControl>().placing = Some(BuildingKind::Trench);
    app.world_mut()
        .resource_mut::<PlayerControl>()
        .pointer_over_ui = false;
    app.world_mut().resource_mut::<PlayerControl>().cursor_world = Some(Vec2::new(-800.0, 600.0));

    // Left-click #1: start trench
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .clear_just_pressed(MouseButton::Left);
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .release(MouseButton::Left);
    assert!(
        app.world()
            .resource::<PlayerControl>()
            .trench_start
            .is_some(),
        "First left-click should start drawing a trench"
    );

    // Right-click in between: cancels active trench draw without placing sites
    app.world_mut().resource_mut::<PlayerControl>().cursor_world = Some(Vec2::new(-640.0, 600.0));
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Right);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .clear_just_pressed(MouseButton::Right);
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .release(MouseButton::Right);
    assert!(
        app.world()
            .resource::<PlayerControl>()
            .trench_start
            .is_none(),
        "Right-click in between should cancel the active trench"
    );
    let sites_after_cancel = app
        .world_mut()
        .query::<&sim::types::ConstructionSite>()
        .iter(app.world())
        .filter(|s| s.kind == BuildingKind::Trench)
        .count();
    assert_eq!(sites_after_cancel, 0);

    // Now Left-click #1 at (-800, 600), move to (-640, 600), Left-click #2 to finalize!
    // Clear any randomly generated terrain along the test trench segment first.
    let clear_trench: Vec<Entity> = app
        .world_mut()
        .query_filtered::<(Entity, &Transform), Or<(
            With<sim::types::WaterTile>,
            With<sim::types::ForestTile>,
            With<sim::types::OreDeposit>,
            With<sim::types::ScrapHeap>,
        )>>()
        .iter(app.world())
        .filter(|(_, tf)| tf.translation.truncate().distance(Vec2::new(-720.0, 600.0)) < 260.0)
        .map(|(e, _)| e)
        .collect();
    for e in clear_trench {
        app.world_mut().entity_mut(e).despawn();
    }
    app.world_mut()
        .resource_mut::<sim::cliffs::TerrainElevation>()
        .clear_near(Vec2::new(-720.0, 600.0), 260.0);
    app.update();

    app.world_mut().resource_mut::<PlayerControl>().cursor_world = Some(Vec2::new(-800.0, 600.0));
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .clear_just_pressed(MouseButton::Left);
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .release(MouseButton::Left);

    app.world_mut().resource_mut::<PlayerControl>().cursor_world = Some(Vec2::new(-640.0, 600.0));
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.update();

    let sites_after_finalize = app
        .world_mut()
        .query::<&sim::types::ConstructionSite>()
        .iter(app.world())
        .filter(|s| s.kind == BuildingKind::Trench)
        .count();
    assert_eq!(
        sites_after_finalize, 5,
        "Left-click finalize should queue all 5 grid-aligned trench segments"
    );
    assert!(
        app.world()
            .resource::<PlayerControl>()
            .trench_start
            .is_none()
    );
}

#[test]
fn play_again_restart_rebuilds_world_size_and_config_settings() {
    assert!(
        GameConfig::try_load_from_disk().is_ok(),
        "try_load_from_disk must succeed on config.toml"
    );

    let mut app = build_app_headless();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    // Simulate post-victory state + modified world size / config settings
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.map.width = 4800.0;
        cfg.map.height = 2400.0;
        cfg.map.start_x_offset = 800.0;
        cfg.map.starting_scrap_amount = 7777.0;
        cfg.camera.initial_zoom = 2.0;
        cfg.fog_of_war.cell_size = 60.0;
        cfg.territory.cell_size = 80.0;
        cfg.buildings.warehouse.metal_cost = 99.0;
    }
    *app.world_mut().resource_mut::<MatchOutcome>() = MatchOutcome::Victory(Faction::Blue);
    app.world_mut().resource_mut::<SimSpeed>().paused = true;
    app.world_mut()
        .resource_mut::<sim::enemy_ai::EnemyAiState>()
        .elapsed = 123.0;
    app.world_mut().resource_mut::<MatchClock>().elapsed_secs = 245.0;
    app.world_mut()
        .resource_mut::<BuildQueueCounter>()
        .next_order = 42;
    {
        let mut cam_q = app
            .world_mut()
            .query_filtered::<(&mut Transform, &mut CameraZoomTarget), With<Camera2d>>();
        for (mut tf, mut z) in cam_q.iter_mut(app.world_mut()) {
            tf.translation = Vec3::new(3500.0, 1200.0, 999.0);
            z.target_scale = 4.5;
        }
    }

    // Trigger restart (using the modified in-memory GameConfig)
    {
        let mut req = app.world_mut().resource_mut::<MatchRestartRequest>();
        req.requested = true;
        req.reload_config_from_disk = false;
    }
    app.update();
    app.update();

    assert_eq!(
        *app.world().resource::<MatchOutcome>(),
        MatchOutcome::Playing
    );
    assert!(!app.world().resource::<SimSpeed>().paused);
    assert_eq!(app.world().resource::<BuildQueueCounter>().next_order, 0);
    assert!(
        app.world().resource::<MatchClock>().elapsed_secs < 1.0,
        "MatchClock should reset to 0 on restart"
    );

    // Fog of War & overlay sprite rebuilt to 4800x2400 @ cell_size 60
    let fog = app.world().resource::<sim::fog::FogOfWar>();
    assert!((fog.map_width - 4800.0).abs() < 0.01);
    assert!((fog.map_height - 2400.0).abs() < 0.01);
    assert_eq!(fog.cols, 80);
    assert_eq!(fog.rows, 40);
    let fog_size = app
        .world_mut()
        .query_filtered::<&Sprite, With<FogOverlay>>()
        .iter(app.world())
        .next()
        .and_then(|s| s.custom_size)
        .expect("FogOverlay sprite should exist");
    assert_eq!(fog_size, Vec2::new(4800.0, 2400.0));

    // Territory & NavGrid rebuilt to 4800x2400
    let terr = app.world().resource::<sim::territory::TerritoryState>();
    assert!((terr.map_width - 4800.0).abs() < 0.01);
    assert!((terr.map_height - 2400.0).abs() < 0.01);
    assert_eq!(terr.cols, 60);
    assert_eq!(terr.rows, 30);

    let nav = app.world().resource::<sim::nav::NavGrid>();
    assert!((nav.map_width - 4800.0).abs() < 0.01);
    assert!((nav.map_height - 2400.0).abs() < 0.01);

    // Camera re-centered on Blue Hub with initial_zoom = 2.0
    let (cam_pos, cam_target_zoom, cam_ortho_scale) = {
        let mut cam_q = app
            .world_mut()
            .query_filtered::<(&Transform, &CameraZoomTarget, &Projection), With<Camera2d>>();
        let (tf, z, p) = cam_q
            .iter(app.world())
            .next()
            .expect("Camera2d should exist");
        let s = match p {
            Projection::Orthographic(o) => o.scale,
            _ => 0.0,
        };
        (tf.translation.truncate(), z.target_scale, s)
    };
    assert!(
        (cam_pos.x - (-800.0 + 120.0)).abs() < 1.0,
        "cam_pos={cam_pos:?}"
    );
    assert!(cam_pos.y.abs() < 1.0);
    assert!((cam_target_zoom - 2.0).abs() < 0.01);
    assert!((cam_ortho_scale - 2.0).abs() < 0.01);

    // Hubs respawned at +/-800 and starting ores have 7777 ore
    let hubs: Vec<(Faction, Vec2)> = app
        .world_mut()
        .query::<(&Faction, &Drone, &Transform)>()
        .iter(app.world())
        .filter(|(_, d, _)| d.kind == DroneKind::Hub)
        .map(|(f, _, tf)| (*f, tf.translation.truncate()))
        .collect();
    assert_eq!(hubs.len(), 2);
    let blue_hub = hubs.iter().find(|(f, _)| *f == Faction::Blue).unwrap().1;
    let red_hub = hubs.iter().find(|(f, _)| *f == Faction::Red).unwrap().1;
    assert!((blue_hub.x + 800.0).abs() < 1.0, "blue_hub={blue_hub:?}");
    assert!((red_hub.x - 800.0).abs() < 1.0, "red_hub={red_hub:?}");

    let (starting_scrap_tiles, starting_patch_ids) = {
        let mut tiles = 0usize;
        let mut pids = std::collections::HashSet::new();
        for s in app
            .world_mut()
            .query::<&sim::types::ScrapHeap>()
            .iter(app.world())
        {
            if (s.max_scrap - 7777.0).abs() < 0.01 {
                tiles += 1;
                pids.insert(s.patch_id);
            }
        }
        (tiles, pids)
    };
    let cfg_now = app.world().resource::<GameConfig>();
    assert_eq!(
        starting_patch_ids.len(),
        2,
        "Both starting scrap patches should use updated starting_scrap_amount"
    );
    assert!(
        starting_scrap_tiles >= 2 * cfg_now.map.starting_scrap_tiles_min
            && starting_scrap_tiles <= 2 * cfg_now.map.starting_scrap_tiles_max,
        "Expected 2 starting scrap patches within configured tile range, got {starting_scrap_tiles} tiles"
    );
}

#[test]
fn camera_pan_and_zoom_continue_working_while_paused() {
    use bevy::input::mouse::MouseScrollUnit;

    let mut app = build_app_headless();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    app.update();

    // Pause the simulation so Time<Virtual> advances by 0
    app.world_mut().resource_mut::<SimSpeed>().paused = true;
    app.update();
    assert!(
        app.world().resource::<Time<Virtual>>().is_paused(),
        "Virtual time should be paused when SimSpeed.paused is true"
    );

    let (start_pos, start_scale) = {
        let mut q = app
            .world_mut()
            .query_filtered::<(&Transform, &Projection), With<Camera2d>>();
        let (tf, proj) = q.single(app.world()).expect("Camera2d should exist");
        let scale = match proj {
            Projection::Orthographic(o) => o.scale,
            _ => panic!("Expected orthographic projection"),
        };
        (tf.translation.truncate(), scale)
    };

    // Hold D + W to pan and emit a scroll wheel tick to zoom in while paused
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyD);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyW);
    app.world_mut().write_message(MouseWheel {
        unit: MouseScrollUnit::Line,
        x: 0.0,
        y: 2.0,
        window: Entity::PLACEHOLDER,
        phase: bevy::input::touch::TouchPhase::Moved,
    });

    for _ in 0..5 {
        app.update();
    }

    let (end_pos, end_scale) = {
        let mut q = app
            .world_mut()
            .query_filtered::<(&Transform, &Projection), With<Camera2d>>();
        let (tf, proj) = q.single(app.world()).expect("Camera2d should exist");
        let scale = match proj {
            Projection::Orthographic(o) => o.scale,
            _ => panic!("Expected orthographic projection"),
        };
        (tf.translation.truncate(), scale)
    };

    assert!(
        end_pos.x > start_pos.x + 10.0 && end_pos.y > start_pos.y + 10.0,
        "Camera should pan while paused (start={start_pos:?}, end={end_pos:?})"
    );
    assert!(
        end_scale < start_scale - 0.05,
        "Camera should zoom smoothly while paused (start={start_scale:.3}, end={end_scale:.3})"
    );
}

#[test]
fn restart_with_next_seed_generates_new_map_and_updates_hud_seed() {
    use scifi_logistics::fresh_random_seed;
    use sim::core::SimRng;

    let mut app = build_app_headless();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let seed1 = app.world().resource::<SimRng>().seed;
    let scrap_before: Vec<(i32, i32)> = {
        let cfg = app.world().resource::<GameConfig>().clone();
        let mut cells: Vec<(i32, i32)> = app
            .world_mut()
            .query_filtered::<&Transform, With<sim::types::ScrapHeap>>()
            .iter(app.world())
            .map(|tf| sim::map::world_to_build_grid(tf.translation.truncate(), &cfg))
            .collect();
        cells.sort();
        cells
    };

    let seed2 = fresh_random_seed();
    assert_ne!(seed1, seed2);
    {
        let mut req = app.world_mut().resource_mut::<MatchRestartRequest>();
        req.requested = true;
        req.reload_config_from_disk = false;
        req.next_seed = Some(seed2);
    }
    app.update();
    app.update();

    assert_eq!(app.world().resource::<SimRng>().seed, seed2);
    let scrap_after: Vec<(i32, i32)> = {
        let cfg = app.world().resource::<GameConfig>().clone();
        let mut cells: Vec<(i32, i32)> = app
            .world_mut()
            .query_filtered::<&Transform, With<sim::types::ScrapHeap>>()
            .iter(app.world())
            .map(|tf| sim::map::world_to_build_grid(tf.translation.truncate(), &cfg))
            .collect();
        cells.sort();
        cells
    };
    assert_ne!(
        scrap_before, scrap_after,
        "Restarting with a new seed should generate a different scrap patch layout"
    );

    // Top HUD text should display the current seed
    let has_seed_in_hud = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .any(|t| t.0.contains(&format!("Seed: {seed2}")));
    assert!(
        has_seed_in_hud,
        "Top HUD should display the active match seed ({seed2})"
    );
}

#[test]
fn bottom_taskbar_opens_right_side_buildings_and_army_menus() {
    use bevy::picking::hover::Hovered;
    use scifi_logistics::RightMenu;
    use scifi_logistics::ui::{RightMenuPanelRoot, TaskbarMenuButton};

    let mut app = build_app_headless();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let click_button_with_text = |app: &mut App, needle: &str| {
        let mut target_btn = None;
        let mut btn_q = app.world_mut().query::<(Entity, &Children, &Hovered)>();
        let candidates: Vec<(Entity, Vec<Entity>)> = btn_q
            .iter(app.world())
            .map(|(e, kids, _)| (e, kids.iter().collect()))
            .collect();
        for (btn_e, kids) in candidates {
            for kid in kids {
                if let Some(t) = app.world().get::<Text>(kid)
                    && t.0.contains(needle)
                {
                    target_btn = Some(btn_e);
                    break;
                }
            }
            if target_btn.is_some() {
                break;
            }
        }
        let btn_e = target_btn.unwrap_or_else(|| panic!("Button containing '{needle}' not found"));
        app.world_mut().entity_mut(btn_e).insert(Hovered(true));
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .clear_just_pressed(MouseButton::Left);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(MouseButton::Left);
        if let Ok(mut ent) = app.world_mut().get_entity_mut(btn_e) {
            ent.insert(Hovered(false));
        }
        app.update();
    };

    // 1. Right-side popup starts hidden; taskbar has both Buildings and Army buttons
    assert_eq!(app.world().resource::<PlayerControl>().open_menu, None);
    let panel_display = app
        .world_mut()
        .query_filtered::<&Node, With<RightMenuPanelRoot>>()
        .single(app.world())
        .unwrap()
        .display;
    assert_eq!(panel_display, Display::None);
    let taskbar_menus: Vec<RightMenu> = app
        .world_mut()
        .query::<&TaskbarMenuButton>()
        .iter(app.world())
        .map(|b| b.0)
        .collect();
    assert!(taskbar_menus.contains(&RightMenu::Buildings));
    assert!(taskbar_menus.contains(&RightMenu::Army));

    // 2. Click "Buildings [B]" -> right-side panel opens with full structure names
    click_button_with_text(&mut app, "Buildings [B]");
    assert_eq!(
        app.world().resource::<PlayerControl>().open_menu,
        Some(RightMenu::Buildings)
    );
    let panel_node = app
        .world_mut()
        .query_filtered::<&Node, With<RightMenuPanelRoot>>()
        .single(app.world())
        .unwrap();
    assert_eq!(panel_node.display, Display::Flex);
    assert_eq!(panel_node.right, Val::Px(8.0));

    let all_texts: Vec<String> = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .map(|t| t.0.clone())
        .collect();
    for kind in BuildingKind::ALL {
        assert!(
            all_texts.iter().any(|t| t.contains(kind.label())),
            "Buildings menu should display full name '{}'",
            kind.label()
        );
    }

    // Clicking a building entry selects it for placement (and Recharge Station is no longer offered)
    assert!(
        !all_texts.iter().any(|t| t.contains("Recharge Station")),
        "Buildings menu must not list removed Recharge Station"
    );
    click_button_with_text(&mut app, "Fueling Station");
    assert_eq!(
        app.world().resource::<PlayerControl>().placing,
        Some(BuildingKind::FuelingStation)
    );

    // 3. Click "Army [G]" -> switches right-side panel to Army Controls (no Formation buttons,
    //    and Movement Stance buttons stay hidden until a Battle Group is selected)
    click_button_with_text(&mut app, "Army [G]");
    assert_eq!(
        app.world().resource::<PlayerControl>().open_menu,
        Some(RightMenu::Army)
    );
    let army_texts: Vec<String> = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .map(|t| t.0.clone())
        .collect();
    assert!(
        army_texts.iter().any(|t| t.contains("Army Controls")),
        "Army menu should show Army Controls header"
    );
    for removed_label in [
        "Circle",
        "Arc",
        "Line",
        "Rapid Advance",
        "Slow Advance",
        "Hold",
        "Retreat",
    ] {
        assert!(
            !army_texts.iter().any(|t| t == removed_label),
            "Army menu must not show '{removed_label}' when no battle group is selected"
        );
    }

    // 4. Clicking "Army [G]" again closes the right-side popup panel
    click_button_with_text(&mut app, "Army [G]");
    assert_eq!(app.world().resource::<PlayerControl>().open_menu, None);
    let panel_display_after = app
        .world_mut()
        .query_filtered::<&Node, With<RightMenuPanelRoot>>()
        .single(app.world())
        .unwrap()
        .display;
    assert_eq!(panel_display_after, Display::None);
}

#[test]
fn transport_line_multi_waypoint_drawing_cancel_and_exclusive_assignment() {
    use sim::map::{build_grid_to_world, spawn_drone};
    use sim::types::{ConstructionSite, TransportAssignment, TransportLineTile};

    let mut app = build_app_headless();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();
    let cfg = app.world().resource::<GameConfig>().clone();
    // Clear any randomly generated cliffs around the test transport-line cells (-10..=-7, 10..=14)
    app.world_mut()
        .resource_mut::<sim::cliffs::TerrainElevation>()
        .clear_near(build_grid_to_world(-8, 12, &cfg), 360.0);
    app.update();

    let click_world = |app: &mut App, cell: (i32, i32), button: MouseButton| {
        let pos = build_grid_to_world(cell.0, cell.1, &cfg);
        {
            let mut ctrl = app.world_mut().resource_mut::<PlayerControl>();
            ctrl.pointer_over_ui = false;
            ctrl.cursor_world = Some(pos);
        }
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(button);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .clear_just_pressed(button);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(button);
    };

    // 1. Start drawing a multi-waypoint Transport Line, then right-click -> cancels build completely
    app.world_mut().resource_mut::<PlayerControl>().placing = Some(BuildingKind::TransportLine);
    click_world(&mut app, (-10, 10), MouseButton::Left); // start
    click_world(&mut app, (-7, 10), MouseButton::Left); // lock corner 1
    assert_eq!(
        app.world()
            .resource::<PlayerControl>()
            .transport_line_points,
        vec![(-10, 10), (-7, 10)]
    );
    click_world(&mut app, (-7, 12), MouseButton::Right); // cancel at any point
    assert_eq!(app.world().resource::<PlayerControl>().placing, None);
    assert!(
        app.world()
            .resource::<PlayerControl>()
            .transport_line_points
            .is_empty()
    );
    let sites_after_cancel = app
        .world_mut()
        .query::<&ConstructionSite>()
        .iter(app.world())
        .filter(|s| s.kind == BuildingKind::TransportLine)
        .count();
    assert_eq!(sites_after_cancel, 0);

    // 2. Draw L-shaped path (-10,10) -> (-8,10) -> (-8,12) and left-click terminus (-8,12) to queue
    app.world_mut().resource_mut::<PlayerControl>().placing = Some(BuildingKind::TransportLine);
    click_world(&mut app, (-10, 10), MouseButton::Left);
    click_world(&mut app, (-8, 10), MouseButton::Left);
    click_world(&mut app, (-8, 12), MouseButton::Left);
    click_world(&mut app, (-8, 12), MouseButton::Left); // click terminus -> queues line #1!
    assert_eq!(app.world().resource::<PlayerControl>().placing, None);

    let line1_sites: Vec<(u64, usize)> = app
        .world_mut()
        .query::<(&ConstructionSite, &TransportLineTile)>()
        .iter(app.world())
        .filter(|(s, _)| s.kind == BuildingKind::TransportLine)
        .map(|(_, t)| (t.line_id, t.order))
        .collect();
    assert_eq!(line1_sites.len(), 5, "L-path should queue 5 1x1 tiles");
    assert!(line1_sites.iter().all(|&(lid, _)| lid == 1));

    // 3. Draw a second line (-5,10) -> (-5,12) and press Enter to queue line #2
    app.world_mut().resource_mut::<PlayerControl>().placing = Some(BuildingKind::TransportLine);
    click_world(&mut app, (-5, 10), MouseButton::Left);
    click_world(&mut app, (-5, 12), MouseButton::Left);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Enter);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .clear_just_pressed(KeyCode::Enter);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .release(KeyCode::Enter);

    let line2_count = app
        .world_mut()
        .query::<&TransportLineTile>()
        .iter(app.world())
        .filter(|t| t.line_id == 2)
        .count();
    assert_eq!(line2_count, 3, "Enter should queue 3 tiles for line #2");

    // 4. Assign Transporter 1 to line #1 -> succeeds; Transporter 2 clicking same line #1 -> blocked (max 1/line)
    let (d1, d2) = {
        let mut commands = app.world_mut().commands();
        let d1 = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Transport,
            build_grid_to_world(-11, 10, &cfg),
        );
        let d2 = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Transport,
            build_grid_to_world(-11, 11, &cfg),
        );
        (d1, d2)
    };
    app.world_mut().flush();

    app.world_mut()
        .resource_mut::<PlayerControl>()
        .assigning_transport = Some(d1);
    click_world(&mut app, (-10, 10), MouseButton::Left);
    assert_eq!(
        app.world().entity(d1).get::<TransportAssignment>(),
        Some(&TransportAssignment { line_id: 1 })
    );
    assert_eq!(
        app.world().resource::<PlayerControl>().assigning_transport,
        None
    );

    // Attempt to assign d2 to already-occupied line #1 -> rejected!
    app.world_mut()
        .resource_mut::<PlayerControl>()
        .assigning_transport = Some(d2);
    click_world(&mut app, (-10, 10), MouseButton::Left);
    assert_eq!(
        app.world().entity(d2).get::<TransportAssignment>(),
        None,
        "Second Transport Drone must not be assigned to an already-occupied Transport Line"
    );

    // Assigning d2 to unoccupied line #2 succeeds!
    click_world(&mut app, (-5, 10), MouseButton::Left);
    assert_eq!(
        app.world().entity(d2).get::<TransportAssignment>(),
        Some(&TransportAssignment { line_id: 2 })
    );

    // 5. Clicking a Transporter sitting directly on top of a completed Transport Line tile
    //    must select the Transporter (not the underlying rail tile), while clicking an empty
    //    tile selects the Transport Line tile.
    let (completed_tile, empty_tile) = {
        let mut commands = app.world_mut().commands();
        let t_a = sim::map::spawn_completed_transport_line_tile(
            &mut commands,
            &cfg,
            Faction::Blue,
            9,
            0,
            (2, 10),
        );
        let t_b = sim::map::spawn_completed_transport_line_tile(
            &mut commands,
            &cfg,
            Faction::Blue,
            9,
            1,
            (3, 10),
        );
        (t_a, t_b)
    };
    app.world_mut().flush();
    let tile_a_pos = build_grid_to_world(2, 10, &cfg);
    app.world_mut()
        .get_mut::<Transform>(d1)
        .unwrap()
        .translation = tile_a_pos.extend(2.0);
    app.world_mut().resource_mut::<PlayerControl>().selected = None;

    // Click right on tile (2, 10) where d1 is sitting -> selects d1!
    click_world(&mut app, (2, 10), MouseButton::Left);
    assert_eq!(
        app.world().resource::<PlayerControl>().selected,
        Some(d1),
        "Clicking a Transporter sitting on a Transport Line must select the Transporter"
    );

    // Click on empty tile (3, 10) -> selects the Transport Line tile!
    click_world(&mut app, (3, 10), MouseButton::Left);
    assert_eq!(
        app.world().resource::<PlayerControl>().selected,
        Some(empty_tile),
        "Clicking an unoccupied Transport Line tile should select the Transport Line"
    );
    let _ = completed_tile;
}

fn button_labels(app: &mut App) -> Vec<String> {
    use bevy::picking::hover::Hovered;
    let mut labels = Vec::new();
    let btns: Vec<Entity> = app
        .world_mut()
        .query_filtered::<Entity, With<Hovered>>()
        .iter(app.world())
        .collect();
    for b in btns {
        if let Some(children) = app.world().entity(b).get::<Children>() {
            for child in children.iter() {
                if let Some(t) = app.world().entity(child).get::<Text>() {
                    labels.push(t.0.clone());
                }
            }
        }
    }
    labels
}

fn click_button(app: &mut App, label: &str) {
    use bevy::picking::hover::Hovered;
    let btn_e = {
        let mut found = None;
        let btns: Vec<Entity> = app
            .world_mut()
            .query_filtered::<Entity, With<Hovered>>()
            .iter(app.world())
            .collect();
        for b in btns {
            if let Some(children) = app.world().entity(b).get::<Children>() {
                for child in children.iter() {
                    if let Some(t) = app.world().entity(child).get::<Text>()
                        && t.0 == label
                    {
                        found = Some(b);
                    }
                }
            }
        }
        found.unwrap_or_else(|| panic!("Expected button with label '{label}'"))
    };
    app.world_mut().entity_mut(btn_e).insert(Hovered(true));
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .clear_just_pressed(MouseButton::Left);
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .release(MouseButton::Left);
    if let Ok(mut ent) = app.world_mut().get_entity_mut(btn_e) {
        ent.insert(Hovered(false));
    }
    app.update();
}

#[test]
fn warehouse_whitelist_checkbox_defaults_empty_and_toggles_resource_buttons() {
    use sim::map::spawn_completed_building;
    use sim::types::{BuildingKind, Faction, Inventory, ResourceKind};

    let mut app = build_app_headless();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();
    let cfg = app.world().resource::<GameConfig>().clone();
    let wh = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            Vec2::new(-320.0, 200.0),
        )
    };
    app.world_mut().flush();
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(wh);
    app.update();

    // 1. By default, Whitelist is unchecked, resource buttons are hidden, and all resources are accepted
    let labels_off = button_labels(&mut app);
    assert!(labels_off.contains(&"[ ] Whitelist".to_string()));
    assert!(!labels_off.contains(&"Metal".to_string()));
    {
        let inv = app.world().entity(wh).get::<Inventory>().unwrap();
        assert!(!inv.is_whitelist_enabled());
        for &rk in &ResourceKind::ALL {
            assert!(inv.accepts(rk), "Unchecked whitelist should accept {rk:?}");
        }
    }

    // 2. Checking Whitelist reveals resource buttons, all deselected -> nothing accepted by default
    click_button(&mut app, "[ ] Whitelist");
    let labels_on = button_labels(&mut app);
    assert!(labels_on.contains(&"[x] Whitelist".to_string()));
    for &rk in &[
        ResourceKind::Ore,
        ResourceKind::Scrap,
        ResourceKind::Metal,
        ResourceKind::ArmorPlate,
        ResourceKind::BatteryPack,
        ResourceKind::LightAmmo,
        ResourceKind::LightShell,
        ResourceKind::ExplodingShell,
    ] {
        assert!(
            labels_on.contains(&rk.label().to_string()),
            "Checked whitelist should show resource button '{}'",
            rk.label()
        );
    }
    {
        let inv = app.world().entity(wh).get::<Inventory>().unwrap();
        assert!(inv.is_whitelist_enabled());
        for &rk in &ResourceKind::ALL {
            assert!(
                !inv.accepts(rk),
                "Newly enabled whitelist must reject {rk:?} by default"
            );
        }
    }

    // 3. Selecting "Metal" and "Battery Pack" accepts ONLY those two resources
    click_button(&mut app, "Metal");
    click_button(&mut app, "Battery Pack");
    {
        let inv = app.world().entity(wh).get::<Inventory>().unwrap();
        assert!(inv.accepts(ResourceKind::Metal));
        assert!(inv.accepts(ResourceKind::BatteryPack));
        assert!(!inv.accepts(ResourceKind::Ore));
        assert!(!inv.accepts(ResourceKind::Scrap));
        assert!(!inv.accepts(ResourceKind::LightAmmo));
    }

    // 4. Unchecking Whitelist hides resource buttons and accepts all resources again
    click_button(&mut app, "[x] Whitelist");
    let labels_off2 = button_labels(&mut app);
    assert!(labels_off2.contains(&"[ ] Whitelist".to_string()));
    assert!(!labels_off2.contains(&"Metal".to_string()));
    {
        let inv = app.world().entity(wh).get::<Inventory>().unwrap();
        assert!(!inv.is_whitelist_enabled());
        for &rk in &ResourceKind::ALL {
            assert!(inv.accepts(rk));
        }
    }

    // 5. Transport Drone has the exact same whitelist checkbox behavior
    let tr = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            sim::types::DroneKind::Transport,
            Vec2::new(-280.0, 200.0),
        )
    };
    app.world_mut().flush();
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(tr);
    app.update();

    let tr_off = button_labels(&mut app);
    assert!(tr_off.contains(&"[ ] Whitelist".to_string()));
    assert!(!tr_off.contains(&"Battery Pack".to_string()));
    assert!(
        !app.world()
            .entity(tr)
            .get::<Inventory>()
            .unwrap()
            .is_whitelist_enabled()
    );

    click_button(&mut app, "[ ] Whitelist");
    let tr_on = button_labels(&mut app);
    assert!(tr_on.contains(&"[x] Whitelist".to_string()));
    assert!(tr_on.contains(&"Battery Pack".to_string()));
    {
        let inv = app.world().entity(tr).get::<Inventory>().unwrap();
        assert!(inv.is_whitelist_enabled());
        for &rk in &ResourceKind::ALL {
            assert!(
                !inv.accepts(rk),
                "Transport whitelist should reject {rk:?} by default"
            );
        }
    }

    click_button(&mut app, "Battery Pack");
    {
        let inv = app.world().entity(tr).get::<Inventory>().unwrap();
        assert!(inv.accepts(ResourceKind::BatteryPack));
        assert!(!inv.accepts(ResourceKind::Metal));
    }

    click_button(&mut app, "[x] Whitelist");
    let tr_off2 = button_labels(&mut app);
    assert!(tr_off2.contains(&"[ ] Whitelist".to_string()));
    assert!(!tr_off2.contains(&"Battery Pack".to_string()));
    assert!(
        !app.world()
            .entity(tr)
            .get::<Inventory>()
            .unwrap()
            .is_whitelist_enabled()
    );

    // 6. Ammo Depot shares the exact same whitelist system, bounded to AMMO_TYPES
    let depot = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::AmmoDepot,
            Vec2::new(-240.0, 200.0),
        )
    };
    app.world_mut().flush();
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(depot);
    app.update();

    let ad_off = button_labels(&mut app);
    assert!(ad_off.contains(&"[ ] Whitelist".to_string()));
    assert!(!ad_off.contains(&"Light Ammo".to_string()));
    {
        let inv = app.world().entity(depot).get::<Inventory>().unwrap();
        assert!(!inv.is_whitelist_enabled());
        for &ak in &ResourceKind::AMMO_TYPES {
            assert!(
                inv.accepts(ak),
                "Unchecked Ammo Depot whitelist should accept {ak:?}"
            );
        }
        assert!(
            !inv.accepts(ResourceKind::Metal),
            "Ammo Depot must still reject non-ammo even with whitelist unchecked"
        );
    }

    click_button(&mut app, "[ ] Whitelist");
    let ad_on = button_labels(&mut app);
    assert!(ad_on.contains(&"[x] Whitelist".to_string()));
    for &ak in &ResourceKind::AMMO_TYPES {
        assert!(ad_on.contains(&ak.label().to_string()));
    }
    assert!(!ad_on.contains(&"Metal".to_string()));
    {
        let inv = app.world().entity(depot).get::<Inventory>().unwrap();
        assert!(inv.is_whitelist_enabled());
        for &ak in &ResourceKind::AMMO_TYPES {
            assert!(
                !inv.accepts(ak),
                "Newly enabled Ammo Depot whitelist must reject {ak:?} by default"
            );
        }
    }

    click_button(&mut app, "Light Shell");
    {
        let inv = app.world().entity(depot).get::<Inventory>().unwrap();
        assert!(inv.accepts(ResourceKind::LightShell));
        assert!(!inv.accepts(ResourceKind::LightAmmo));
        assert!(!inv.accepts(ResourceKind::ExplodingShell));
    }

    click_button(&mut app, "[x] Whitelist");
    let ad_off2 = button_labels(&mut app);
    assert!(ad_off2.contains(&"[ ] Whitelist".to_string()));
    assert!(!ad_off2.contains(&"Light Shell".to_string()));
    {
        let inv = app.world().entity(depot).get::<Inventory>().unwrap();
        assert!(!inv.is_whitelist_enabled());
        assert!(inv.accepts(ResourceKind::LightAmmo));
        assert!(inv.accepts(ResourceKind::LightShell));
        assert!(!inv.accepts(ResourceKind::Metal));
    }
}

#[test]
fn hub_worker_only_factory_three_drone_categories_worker_focus_and_removal_marks_ui() {
    use sim::map::{spawn_completed_building, spawn_drone};
    use sim::types::{FactoryRecipe, FactoryState, HubState, Inventory, ResourceKind, WorkerFocus};

    let mut app = build_app_headless();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();

    // 1. Blue starts with 1 Worker Drone, and Hub has split Metal + BatteryPack bays and 0 LightAmmo
    let blue_hub = app
        .world_mut()
        .query::<(Entity, &Faction, &Drone)>()
        .iter(app.world())
        .find(|(_, f, d)| **f == Faction::Blue && d.kind == DroneKind::Hub)
        .map(|(e, _, _)| e)
        .expect("Blue Hub should exist");
    let starting_worker = app
        .world_mut()
        .query::<(Entity, &Faction, &Drone)>()
        .iter(app.world())
        .find(|(_, f, d)| **f == Faction::Blue && d.kind == DroneKind::Worker)
        .map(|(e, _, _)| e)
        .expect("Blue should start with 1 Worker Drone");

    {
        let hinv = app.world().entity(blue_hub).get::<Inventory>().unwrap();
        assert!((hinv.amount(ResourceKind::Metal) - cfg.drones.hub.starting_metal).abs() < 0.01);
        assert!(
            (hinv.amount(ResourceKind::BatteryPack) - cfg.drones.hub.starting_battery_packs).abs()
                < 0.01
        );
        assert!(hinv.amount(ResourceKind::LightAmmo) < 0.01);
        assert!(
            (hinv.dedicated_capacity(ResourceKind::BatteryPack)
                - cfg.drones.hub.battery_pack_capacity)
                .abs()
                < 0.01
        );
    }

    // Select Blue Hub -> only Worker Drone build button appears, plus Mark for Removal buttons
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(blue_hub);
    app.update();
    let hub_labels = button_labels(&mut app);
    assert!(
        hub_labels.iter().any(|l| l.starts_with("+ Worker Drone")),
        "Hub menu should have + Worker Drone button, got {hub_labels:?}"
    );
    assert!(
        !hub_labels.iter().any(|l| l.contains("Harvester")
            || l.contains("Constructor")
            || l.contains("Transport")),
        "Hub menu must NOT list specialized workers, got {hub_labels:?}"
    );
    let worker_btn = hub_labels
        .iter()
        .find(|l| l.starts_with("+ Worker Drone"))
        .unwrap()
        .clone();
    click_button(&mut app, &worker_btn);
    assert_eq!(
        app.world()
            .entity(blue_hub)
            .get::<HubState>()
            .unwrap()
            .build_queue
            .front(),
        Some(&DroneKind::Worker)
    );

    // Hub must NOT show Mark for Removal buttons
    assert!(
        !hub_labels.iter().any(|l| l.contains("Remove")),
        "Hub menu must NOT expose Mark for Removal buttons, got {hub_labels:?}"
    );

    // 2. Select starting Worker Drone -> verify Harvest / Transport / Construction focus toggles
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(starting_worker);
    app.update();
    let w_labels = button_labels(&mut app);
    assert!(w_labels.contains(&"Harvest".to_string()));
    assert!(w_labels.contains(&"Transport".to_string()));
    assert!(w_labels.contains(&"Construction".to_string()));
    click_button(&mut app, "Harvest");
    {
        let focus = app
            .world()
            .entity(starting_worker)
            .get::<WorkerFocus>()
            .unwrap();
        assert!(focus.harvest && !focus.transport && !focus.construction);
        assert!(
            focus.allows_harvest() && !focus.allows_transport() && !focus.allows_construction()
        );
    }

    // 3. Factory menu has 3 Drone categories (Worker Drones, Support Drones, Combat Drones) + Ammo + Metals
    let fac = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            Vec2::new(-400.0, -300.0),
        )
    };
    app.world_mut().flush();
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(fac);
    app.update();
    let all_texts: Vec<String> = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .map(|t| t.0.clone())
        .collect();
    for cat in [
        "Worker Drones:",
        "Support Drones:",
        "Combat Drones:",
        "Ammo:",
        "Metals:",
    ] {
        assert!(
            all_texts.contains(&cat.to_string()),
            "Factory menu should display category header '{cat}'"
        );
    }
    let fac_labels = button_labels(&mut app);
    let harv_btn = fac_labels
        .iter()
        .find(|l| l.starts_with("Harvester"))
        .expect("Factory Worker Drones section should contain Harvester")
        .clone();
    click_button(&mut app, &harv_btn);
    assert_eq!(
        app.world()
            .entity(fac)
            .get::<FactoryState>()
            .unwrap()
            .selected,
        Some(FactoryRecipe::Drone(DroneKind::Harvester))
    );

    // 4. Transport Drone inventory Mark for Removal button works via UI
    let tr = {
        let mut commands = app.world_mut().commands();
        spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Transport,
            Vec2::new(-300.0, -300.0),
        )
    };
    app.world_mut().flush();
    app.world_mut()
        .get_mut::<Inventory>(tr)
        .unwrap()
        .add_unfiltered(ResourceKind::Ore, 15.0);
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(tr);
    app.update();
    let tr_labels = button_labels(&mut app);
    assert!(
        tr_labels.contains(&"Remove Ore".to_string()),
        "Transport Drone carrying Ore should expose 'Remove Ore' button, got {tr_labels:?}"
    );
    click_button(&mut app, "Remove Ore");
    assert!(
        app.world()
            .entity(tr)
            .get::<Inventory>()
            .unwrap()
            .is_marked_for_removal(ResourceKind::Ore)
    );

    // 5. Jettisoned ResourcePile receives visual Mesh2d/Material via observer and renders selection info
    let pile = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_resource_pile(&mut commands, &cfg, ResourceKind::Scrap, 20.0, (-8, 4))
    };
    app.world_mut().flush();
    app.update();
    assert!(
        app.world().entity(pile).get::<Mesh2d>().is_some()
            && app
                .world()
                .entity(pile)
                .get::<MeshMaterial2d<ColorMaterial>>()
                .is_some(),
        "ResourcePile must receive visual mesh & material via On<Add<ResourcePile>> observer"
    );
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(pile);
    app.update();
    let texts: Vec<String> = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .map(|t| t.0.clone())
        .collect();
    assert!(
        texts.contains(&"Resource Pile".to_string()),
        "Selecting a ResourcePile should display 'Resource Pile' header"
    );

    // 6. Procedural ForestTiles receive visual mesh/material via observer and display 'Forest' when selected
    let forest_e = app
        .world_mut()
        .query_filtered::<Entity, With<sim::types::ForestTile>>()
        .iter(app.world())
        .next()
        .expect("Procedural ForestTiles should exist on match startup");
    assert!(
        app.world().entity(forest_e).get::<Mesh2d>().is_some()
            && app
                .world()
                .entity(forest_e)
                .get::<MeshMaterial2d<ColorMaterial>>()
                .is_some(),
        "ForestTile must receive visual mesh & material via On<Add<ForestTile>> observer"
    );
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(forest_e);
    app.update();
    let forest_texts: Vec<String> = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .map(|t| t.0.clone())
        .collect();
    assert!(
        forest_texts.contains(&"Forest".to_string()),
        "Selecting a ForestTile should display 'Forest' header"
    );

    // 7. Procedural WaterTiles receive visual mesh/material via observer, block placement on water,
    //    display 'Water Body #...' when selected, and update depth shading as water drains
    let (water_e, water_body_id, water_cell) = app
        .world_mut()
        .query::<(Entity, &sim::types::WaterTile)>()
        .iter(app.world())
        .next()
        .map(|(e, w)| (e, w.body_id, w.cell))
        .expect("Procedural WaterTiles should exist on match startup");
    assert!(
        app.world().entity(water_e).get::<Mesh2d>().is_some()
            && app
                .world()
                .entity(water_e)
                .get::<MeshMaterial2d<ColorMaterial>>()
                .is_some(),
        "WaterTile must receive visual mesh & material via On<Add<WaterTile>> observer"
    );
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(water_e);
    app.update();
    let water_texts: Vec<String> = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .map(|t| t.0.clone())
        .collect();
    assert!(
        water_texts.contains(&format!("Water Body #{water_body_id}")),
        "Selecting a WaterTile should display 'Water Body #{water_body_id}' header"
    );

    // Trying to place a SupplyCache directly on an active water cell is blocked
    let before_sites = app
        .world_mut()
        .query::<&sim::types::ConstructionSite>()
        .iter(app.world())
        .count();
    let water_pos = sim::map::build_grid_to_world(water_cell.0, water_cell.1, &cfg);
    app.world_mut().resource_mut::<PlayerControl>().placing = Some(BuildingKind::SupplyCache);
    app.world_mut().resource_mut::<PlayerControl>().cursor_world = Some(water_pos);
    app.world_mut()
        .resource_mut::<PlayerControl>()
        .pointer_over_ui = false;
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .clear_just_pressed(MouseButton::Left);
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .release(MouseButton::Left);
    app.update();
    let after_sites = app
        .world_mut()
        .query::<&sim::types::ConstructionSite>()
        .iter(app.world())
        .count();
    assert_eq!(
        before_sites, after_sites,
        "Placing a building directly onto an active WaterTile must be blocked"
    );
}

#[test]
fn transport_lines_can_be_extended_from_end_and_start_around_buildings() {
    use scifi_logistics::{TransportLineExtend, TransportLineExtendEnd};
    use sim::map::{
        build_grid_to_world, spawn_completed_building, spawn_completed_transport_line_tile,
    };
    use sim::types::{ConstructionSite, TransportLineTile};

    let mut app = build_app_headless();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();
    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;

    // Spawn a completed 3-tile Transport Line #1 running North: (-10, 6) -> (-10, 7) -> (-10, 8)
    // terminating against the bottom face of a 3x2 Warehouse occupying cells (-10..-7, 9..11).
    let wh_pos = Vec2::new(-8.5 * g, 10.0 * g);
    let (tile0, tile1, tile2) = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            wh_pos,
        );
        let t0 =
            spawn_completed_transport_line_tile(&mut commands, &cfg, Faction::Blue, 1, 0, (-10, 6));
        let t1 =
            spawn_completed_transport_line_tile(&mut commands, &cfg, Faction::Blue, 1, 1, (-10, 7));
        let t2 =
            spawn_completed_transport_line_tile(&mut commands, &cfg, Faction::Blue, 1, 2, (-10, 8));
        (t0, t1, t2)
    };
    app.world_mut().flush();

    let click_world = |app: &mut App, cell: (i32, i32)| {
        let wp = build_grid_to_world(cell.0, cell.1, &cfg);
        app.world_mut().resource_mut::<PlayerControl>().cursor_world = Some(wp);
        app.world_mut()
            .resource_mut::<PlayerControl>()
            .pointer_over_ui = false;
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .clear_just_pressed(MouseButton::Left);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(MouseButton::Left);
        app.update();
    };

    // 1. Clicking middle tile (-10, 7) in TransportLine placement mode must NOT start extending
    app.world_mut().resource_mut::<PlayerControl>().placing = Some(BuildingKind::TransportLine);
    click_world(&mut app, (-10, 7));
    assert!(
        app.world()
            .resource::<PlayerControl>()
            .transport_line_points
            .is_empty(),
        "Middle tile of an existing Transport Line must not start an extension"
    );

    // 2. Clicking the End tile (-10, 8) enters End-extension mode on line #1,
    //    then clicking diagonally left-and-up (-11, 10) bends left around the Warehouse!
    click_world(&mut app, (-10, 8));
    assert_eq!(
        app.world()
            .resource::<PlayerControl>()
            .extending_transport_line,
        Some(TransportLineExtend {
            line_id: 1,
            end: TransportLineExtendEnd::End,
        })
    );
    click_world(&mut app, (-11, 10));
    // Finalize by clicking terminus again
    click_world(&mut app, (-11, 10));

    // Verify 3 new sites queued on line #1 with orders 3, 4, 5 at (-11, 8), (-11, 9), (-11, 10)
    let mut line1_sites: Vec<(usize, (i32, i32))> = app
        .world_mut()
        .query::<(&ConstructionSite, &TransportLineTile)>()
        .iter(app.world())
        .filter(|(_, lt)| lt.line_id == 1)
        .map(|(_, lt)| (lt.order, lt.cell))
        .collect();
    line1_sites.sort_by_key(|&(ord, _)| ord);
    assert_eq!(
        line1_sites,
        vec![(3, (-11, 8)), (4, (-11, 9)), (5, (-11, 10))],
        "Extending from End should bend left around the Warehouse on the same line_id=1"
    );

    // 3. Select tile1 and click 'Extend from Start' button to extend 2 tiles right from (-10, 6)
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(tile1);
    app.update();
    click_button(&mut app, "Extend from Start");
    assert_eq!(
        app.world()
            .resource::<PlayerControl>()
            .extending_transport_line,
        Some(TransportLineExtend {
            line_id: 1,
            end: TransportLineExtendEnd::Start,
        })
    );
    click_world(&mut app, (-8, 6));
    click_world(&mut app, (-8, 6));

    // Collect ALL tiles (completed + sites) on line #1 and verify contiguous orders 0..=7
    let mut all_tiles: Vec<(usize, (i32, i32))> = app
        .world_mut()
        .query::<&TransportLineTile>()
        .iter(app.world())
        .filter(|lt| lt.line_id == 1)
        .map(|lt| (lt.order, lt.cell))
        .collect();
    all_tiles.sort_by_key(|&(ord, _)| ord);
    assert_eq!(
        all_tiles,
        vec![
            (0, (-8, 6)),
            (1, (-9, 6)),
            (2, (-10, 6)),
            (3, (-10, 7)),
            (4, (-10, 8)),
            (5, (-11, 8)),
            (6, (-11, 9)),
            (7, (-11, 10)),
        ],
        "Extending from Start should shift existing orders up and prepend contiguous new Start tiles"
    );
    assert_eq!(
        app.world()
            .entity(tile0)
            .get::<TransportLineTile>()
            .unwrap()
            .order,
        2
    );
    assert_eq!(
        app.world()
            .entity(tile2)
            .get::<TransportLineTile>()
            .unwrap()
            .order,
        4
    );
}

#[test]
fn water_pump_pipe_and_power_line_interactive_drawing_and_overhead_wire_layer() {
    use scifi_logistics::visuals::PowerWireVisual;
    use sim::map::{build_grid_to_world, spawn_completed_power_pole};
    use sim::types::{ConstructionSite, PipeTile, PowerPoleNode, WaterBodies, WaterPumpState};
    use sim::water::spawn_water_body;

    let mut app = build_app_headless();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();
    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;

    // Clear a clean arena around grid cells (0..20, -25..-15) and spawn a small 3x3 lake
    let arena_center = build_grid_to_world(8, -20, &cfg);
    let clear_entities: Vec<Entity> = app
        .world_mut()
        .query_filtered::<(Entity, &Transform), Or<(
            With<sim::types::WaterTile>,
            With<sim::types::ForestTile>,
            With<sim::types::OreDeposit>,
            With<sim::types::ScrapHeap>,
            With<sim::types::OilWell>,
        )>>()
        .iter(app.world())
        .filter(|(_, tf)| tf.translation.truncate().distance(arena_center) < 700.0)
        .map(|(e, _)| e)
        .collect();
    for e in clear_entities {
        app.world_mut().entity_mut(e).despawn();
    }
    if let Some(mut terrain) = app
        .world_mut()
        .get_resource_mut::<sim::cliffs::TerrainElevation>()
    {
        terrain.clear_near(arena_center, 700.0);
    }
    let mut lake_cells = Vec::new();
    for gx in 1..=3 {
        for gy in -21..=-19 {
            lake_cells.push((gx, gy));
        }
    }
    {
        let mut wb = app.world().resource::<WaterBodies>().clone();
        let mut commands = app.world_mut().commands();
        spawn_water_body(&mut commands, &cfg, &mut wb, &lake_cells, 400.0);
        *app.world_mut().resource_mut::<WaterBodies>() = wb;
    }
    app.world_mut().flush();
    app.update();

    let click_cell = |app: &mut App, cell: (i32, i32)| {
        let wp = build_grid_to_world(cell.0, cell.1, &cfg);
        app.world_mut().resource_mut::<PlayerControl>().cursor_world = Some(wp);
        app.world_mut()
            .resource_mut::<PlayerControl>()
            .pointer_over_ui = false;
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .clear_just_pressed(MouseButton::Left);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(MouseButton::Left);
        app.update();
    };

    // 1. WaterPump placement rejects pure land (8, -20) and accepts shoreline (4, -20) straddling (3, -20)
    app.world_mut().resource_mut::<PlayerControl>().placing = Some(BuildingKind::WaterPump);
    click_cell(&mut app, (8, -20));
    let pumps_on_land = app
        .world_mut()
        .query::<(&ConstructionSite, &WaterPumpState)>()
        .iter(app.world())
        .count();
    assert_eq!(pumps_on_land, 0, "WaterPump must reject pure-land clicks");

    click_cell(&mut app, (4, -20));
    let pump_sites: Vec<WaterPumpState> = app
        .world_mut()
        .query::<(&ConstructionSite, &WaterPumpState)>()
        .iter(app.world())
        .map(|(_, wp)| *wp)
        .collect();
    assert_eq!(pump_sites.len(), 1);
    assert_eq!(pump_sites[0].land_cell, (4, -20));
    assert_eq!(pump_sites[0].water_cell, (3, -20));

    // 2. Interactive Pipe drawing from (5, -20) -> (7, -20) -> click terminus to build 3 pipe sites
    app.world_mut().resource_mut::<PlayerControl>().placing = Some(BuildingKind::Pipe);
    click_cell(&mut app, (5, -20));
    click_cell(&mut app, (7, -20));
    click_cell(&mut app, (7, -20));
    let pipe_cells: Vec<(i32, i32)> = app
        .world_mut()
        .query::<(&ConstructionSite, &PipeTile)>()
        .iter(app.world())
        .map(|(_, pt)| pt.cell)
        .collect();
    assert_eq!(pipe_cells.len(), 3);
    assert!(pipe_cells.contains(&(5, -20)));
    assert!(pipe_cells.contains(&(6, -20)));
    assert!(pipe_cells.contains(&(7, -20)));

    // 3. Interactive Power Line (PowerPole) drawing enforces `wire_max_distance`
    app.world_mut().resource_mut::<PlayerControl>().placing = Some(BuildingKind::PowerPole);
    click_cell(&mut app, (6, -18));
    // Attempt to click 12 cells away (480px > wire_max_distance=280px) -> rejected!
    click_cell(&mut app, (18, -18));
    assert_eq!(
        app.world()
            .resource::<PlayerControl>()
            .power_pole_points
            .len(),
        1,
        "PowerPole click beyond wire_max_distance must be rejected"
    );
    // Click 5 cells away (200px <= 280px) -> accepted, then click terminus to finalize!
    click_cell(&mut app, (11, -18));
    click_cell(&mut app, (11, -18));
    let pole_sites: Vec<PowerPoleNode> = app
        .world_mut()
        .query::<(&ConstructionSite, &PowerPoleNode)>()
        .iter(app.world())
        .map(|(_, pn)| pn.clone())
        .collect();
    assert_eq!(pole_sites.len(), 2);
    assert!(
        pole_sites
            .iter()
            .any(|p| p.cell == (6, -18) && p.linked_cells.contains(&(11, -18))),
        "First PowerPole must link bidirectionally to second PowerPole"
    );
    assert!(
        pole_sites
            .iter()
            .any(|p| p.cell == (11, -18) && p.linked_cells.contains(&(6, -18))),
        "Second PowerPole must link bidirectionally to first PowerPole"
    );

    // 4. Completed linked PowerPoles spawn non-colliding overhead wire visuals above unit z-layer (`z > 4.0`)
    {
        let mut commands = app.world_mut().commands();
        spawn_completed_power_pole(
            &mut commands,
            &cfg,
            Faction::Blue,
            PowerPoleNode::new((6, -15), vec![(10, -15)]),
        );
        spawn_completed_power_pole(
            &mut commands,
            &cfg,
            Faction::Blue,
            PowerPoleNode::new((10, -15), vec![(6, -15)]),
        );
    }
    app.world_mut().flush();
    app.update();
    app.update();

    let wire_zs: Vec<f32> = app
        .world_mut()
        .query_filtered::<&Transform, With<PowerWireVisual>>()
        .iter(app.world())
        .map(|tf| tf.translation.z)
        .collect();
    assert!(
        !wire_zs.is_empty(),
        "Completed linked PowerPoles must spawn visual PowerWireVisual segments"
    );
    for z in wire_zs {
        assert!(
            z > 4.0 && z < 20.0,
            "Power wires must render above units (z > 4.0) and below Fog of War (z < 20.0), got z={z}"
        );
    }
    let _ = g;
}

#[test]
fn oil_well_pumpjack_chemical_plant_tanker_and_factory_battery_ui_work() {
    use sim::map::spawn_completed_building;
    use sim::types::{
        ChemicalPlantState, ChemicalRecipe, ConstructionSite, FactoryRecipe, FactoryState,
        FluidKind, FluidStorage, OilReservoirs, OilWell, PumpjackState,
    };

    let mut app = build_app_headless();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();
    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;

    // 1. Procedural OilWells receive visual mesh/material via observer and display shared reservoir info
    let well_e = app
        .world_mut()
        .query_filtered::<Entity, With<OilWell>>()
        .iter(app.world())
        .next()
        .expect("Procedural OilWells should exist on match startup");
    assert!(
        app.world().entity(well_e).get::<Mesh2d>().is_some()
            && app
                .world()
                .entity(well_e)
                .get::<MeshMaterial2d<ColorMaterial>>()
                .is_some(),
        "OilWell must receive visual mesh & material via observer"
    );
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(well_e);
    app.update();
    let well_texts: Vec<String> = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .map(|t| t.0.clone())
        .collect();
    assert!(
        well_texts
            .iter()
            .any(|t| t.starts_with("Oil Well (Reservoir #")),
        "Selecting an OilWell should display reservoir header, got {well_texts:?}"
    );

    // 2. Pumpjack placement succeeds on an OilWell cell and is rejected on empty ground
    let mut oil_res = app.world().resource::<OilReservoirs>().clone();
    let test_cell = (-16, -20);
    let res_id = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_oil_field(&mut commands, &cfg, &mut oil_res, &[test_cell], 1500.0)
    };
    *app.world_mut().resource_mut::<OilReservoirs>() = oil_res;
    app.world_mut().flush();
    app.update();

    let click_cell = |app: &mut App, cell: (i32, i32)| {
        let wp = sim::map::build_grid_to_world(cell.0, cell.1, &cfg);
        {
            let mut ctrl = app.world_mut().resource_mut::<PlayerControl>();
            ctrl.pointer_over_ui = false;
            ctrl.cursor_world = Some(wp);
        }
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .clear_just_pressed(MouseButton::Left);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(MouseButton::Left);
        app.update();
    };

    app.world_mut().resource_mut::<PlayerControl>().placing = Some(BuildingKind::Pumpjack);
    click_cell(&mut app, (-15, -20)); // not an OilWell -> rejected
    assert_eq!(
        app.world_mut()
            .query::<(&ConstructionSite, &PumpjackState)>()
            .iter(app.world())
            .count(),
        0,
        "Pumpjack placement on empty ground must be rejected"
    );
    click_cell(&mut app, test_cell); // valid OilWell -> accepted!
    let pj_sites: Vec<PumpjackState> = app
        .world_mut()
        .query::<(&ConstructionSite, &PumpjackState)>()
        .iter(app.world())
        .map(|(_, pj)| *pj)
        .collect();
    assert_eq!(pj_sites.len(), 1);
    assert_eq!(pj_sites[0].cell, test_cell);
    assert_eq!(pj_sites[0].reservoir_id, res_id);

    // 3. Factory menu exposes Tanker Drone (Support Drones) and Battery Pack (Components)
    let fac_e = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            Vec2::new(-12.0 * g, -14.0 * g),
        )
    };
    app.world_mut().flush();
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(fac_e);
    app.update();
    let fac_labels = button_labels(&mut app);
    let tanker_btn = fac_labels
        .iter()
        .find(|l| l.starts_with("Tanker Drone"))
        .expect("Factory menu must include Tanker Drone under Support Drones")
        .clone();
    click_button(&mut app, &tanker_btn);
    assert_eq!(
        app.world()
            .entity(fac_e)
            .get::<FactoryState>()
            .unwrap()
            .selected,
        Some(FactoryRecipe::Drone(DroneKind::Tanker))
    );
    click_button(&mut app, "Battery Pack (Lead+Acid)");
    assert_eq!(
        app.world()
            .entity(fac_e)
            .get::<FactoryState>()
            .unwrap()
            .selected,
        Some(FactoryRecipe::BatteryPack)
    );

    // 4. ChemicalPlant menu switches between Sulfuric Acid and Idle
    let chem_e = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::ChemicalPlant,
            Vec2::new(-8.0 * g, -14.0 * g),
        )
    };
    app.world_mut().flush();
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(chem_e);
    app.update();
    assert_eq!(
        app.world()
            .entity(chem_e)
            .get::<ChemicalPlantState>()
            .unwrap()
            .selected,
        Some(ChemicalRecipe::SulfuricAcid)
    );
    click_button(&mut app, "Idle");
    assert_eq!(
        app.world()
            .entity(chem_e)
            .get::<ChemicalPlantState>()
            .unwrap()
            .selected,
        None
    );
    click_button(&mut app, "Sulfuric Acid");
    assert_eq!(
        app.world()
            .entity(chem_e)
            .get::<ChemicalPlantState>()
            .unwrap()
            .selected,
        Some(ChemicalRecipe::SulfuricAcid)
    );

    // 5. StorageTank filter and Flush Tank controls work via UI
    let tank_e = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::StorageTank,
            Vec2::new(-4.0 * g, -14.0 * g),
        )
    };
    app.world_mut().flush();
    app.world_mut()
        .get_mut::<FluidStorage>(tank_e)
        .unwrap()
        .add(FluidKind::Diesel, 50.0);
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(tank_e);
    app.update();
    click_button(&mut app, "Diesel");
    assert_eq!(
        app.world()
            .entity(tank_e)
            .get::<FluidStorage>()
            .unwrap()
            .filter,
        Some(FluidKind::Diesel)
    );
    click_button(&mut app, "Flush Tank");
    assert!(
        app.world()
            .entity(tank_e)
            .get::<FluidStorage>()
            .unwrap()
            .is_empty(),
        "Flush Tank button should empty the StorageTank"
    );

    // 6. Recharge Drone is removed from Factory Support Drones, FuelingStation displays 4-bay Diesel UI,
    //    and Tanker Drone displays separate Own Fuel (Diesel) + Cargo Fluid Tank.
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(fac_e);
    app.update();
    let fac_labels2 = button_labels(&mut app);
    assert!(
        !fac_labels2.iter().any(|l| l.starts_with("Recharge Drone")),
        "Recharge Drone must be removed from Factory menu, got {fac_labels2:?}"
    );

    let fuel_st_e = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::FuelingStation,
            Vec2::new(4.0 * g, -14.0 * g),
        )
    };
    let tanker_e = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Tanker,
            Vec2::new(8.0 * g, -14.0 * g),
        )
    };
    app.world_mut().flush();
    app.update();
    assert!(
        app.world().entity(fuel_st_e).get::<Mesh2d>().is_some(),
        "FuelingStation must receive visual mesh via observer"
    );
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(fuel_st_e);
    app.update();
    let fs_texts: Vec<String> = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .map(|t| t.0.clone())
        .collect();
    assert!(
        fs_texts.iter().any(|t| t.contains("Refueling Bays: 0/4")),
        "Selecting FuelingStation should display 4-bay refueling status, got {fs_texts:?}"
    );
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(tanker_e);
    app.update();
    let tk_texts: Vec<String> = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .map(|t| t.0.clone())
        .collect();
    assert!(
        tk_texts
            .iter()
            .any(|t| t.contains("Own Fuel (Diesel):") && t.contains("Cargo Fluid Tank:")),
        "Selecting Tanker Drone should display separate Own Fuel and Cargo Fluid Tank, got {tk_texts:?}"
    );

    // 7. ChemicalPlant UI lists all 6 chemical recipes (including Sodium Hydroxide, Wood Pulp, Ammonia,
    //    Nitric Acid, Single-Base Gunpowder) and switching triggers long retooling display.
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(chem_e);
    app.update();
    let chem_texts: Vec<String> = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .map(|t| t.0.clone())
        .collect();
    for rec in ChemicalRecipe::ALL {
        assert!(
            chem_texts.iter().any(|t| t.contains(rec.label())),
            "ChemicalPlant UI must list recipe '{}', got {chem_texts:?}",
            rec.label()
        );
    }
    click_button(&mut app, "Single-Base Gunpowder");
    assert_eq!(
        app.world()
            .entity(chem_e)
            .get::<ChemicalPlantState>()
            .unwrap()
            .selected,
        Some(ChemicalRecipe::SingleBaseGunpowder)
    );
}

#[test]
fn launch_station_factory_aerial_section_and_surveil_targeting_ui_work() {
    use sim::types::{
        AerialBehavior, AerialFlight, AerialTask, BuildingKind, DroneKind, Faction, FactoryRecipe,
        FactoryState,
    };

    let mut app = build_app_headless();
    app.update();
    let cfg = app.world().resource::<GameConfig>().clone();

    // 1. Buildings menu includes Launch Station [L]
    click_button(&mut app, "Buildings [B]");
    let bldg_labels = button_labels(&mut app);
    assert!(
        bldg_labels.iter().any(|l| l.contains("Launch Station")),
        "Buildings menu should include Launch Station, got {bldg_labels:?}"
    );

    // 2. Factory menu lists the new "Aerial Drones:" section and Surveillance Drone recipe
    let fac_e = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            Vec2::new(-3600.0, 200.0),
        )
    };
    let ls_e = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::LaunchStation,
            Vec2::new(-3360.0, 200.0),
        )
    };
    let pad0 = BuildingKind::launch_pad_slots(Vec2::new(-3360.0, 200.0), &cfg)[0];
    let surv_e = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Surveillance,
            pad0,
        )
    };
    app.update();
    app.update();

    app.world_mut().resource_mut::<PlayerControl>().selected = Some(fac_e);
    app.update();
    let fac_texts: Vec<String> = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .map(|t| t.0.clone())
        .collect();
    assert!(
        fac_texts.iter().any(|t| t.contains("Aerial Drones:")),
        "Factory UI must include Aerial Drones section, got {fac_texts:?}"
    );
    let fac_btns = button_labels(&mut app);
    let surv_btn = fac_btns
        .iter()
        .find(|l| l.contains("Surveillance Drone"))
        .cloned()
        .expect("Factory UI must list Surveillance Drone button");
    click_button(&mut app, &surv_btn);
    assert_eq!(
        app.world()
            .entity(fac_e)
            .get::<FactoryState>()
            .unwrap()
            .selected,
        Some(FactoryRecipe::Drone(DroneKind::Surveillance))
    );

    // Pressing Escape while a building menu (e.g. Factory) is open closes the menu
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Escape);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .clear();
    app.update();
    assert_eq!(
        app.world().resource::<PlayerControl>().selected,
        None,
        "Pressing Escape should close open building menus (deselecting Factory)"
    );

    // 3. Selecting Launch Station shows 6-pad status
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(ls_e);
    app.update();
    let ls_texts: Vec<String> = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .map(|t| t.0.clone())
        .collect();
    assert!(
        ls_texts
            .iter()
            .any(|t| t.contains("Launch Pads:") && t.contains("/6")),
        "Launch Station panel should display 6-pad status, got {ls_texts:?}"
    );

    // 4. Selecting Surveillance Drone shows "Surveil" button and toggles targeting mode
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(surv_e);
    app.update();
    let surv_btns = button_labels(&mut app);
    assert!(
        surv_btns.iter().any(|l| l == "Surveil"),
        "Surveillance Drone panel must include 'Surveil' button, got {surv_btns:?}"
    );
    click_button(&mut app, "Surveil");
    assert_eq!(
        app.world().resource::<PlayerControl>().targeting_surveil,
        Some(surv_e),
        "Clicking Surveil should enter Surveil targeting mode"
    );

    // 5. Clicking an out-of-range point keeps targeting active without launching;
    //    clicking an in-range point launches the Surveillance mission and exits targeting mode
    {
        let mut ctrl = app.world_mut().resource_mut::<PlayerControl>();
        ctrl.pointer_over_ui = false;
        ctrl.cursor_world = Some(pad0 + Vec2::new(8000.0, 0.0));
    }
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .release(MouseButton::Left);
    app.update();
    assert_eq!(
        app.world().resource::<PlayerControl>().targeting_surveil,
        Some(surv_e),
        "Clicking out-of-range location should not dispatch or cancel Surveil targeting"
    );
    assert!(
        matches!(
            app.world()
                .entity(surv_e)
                .get::<AerialTask>()
                .unwrap()
                .state,
            AerialBehavior::IdleGround
        ),
        "Drone should remain idle after clicking out-of-range target"
    );

    let viable = pad0 + Vec2::new(1100.0, 0.0);
    {
        let mut ctrl = app.world_mut().resource_mut::<PlayerControl>();
        ctrl.pointer_over_ui = false;
        ctrl.cursor_world = Some(viable);
    }
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .release(MouseButton::Left);
    app.update();

    assert_eq!(
        app.world().resource::<PlayerControl>().targeting_surveil,
        None,
        "Clicking a viable target should clear Surveil targeting mode"
    );
    assert!(
        app.world()
            .entity(surv_e)
            .get::<AerialFlight>()
            .unwrap()
            .is_flying,
        "Surveillance Drone should launch into flight on viable target click"
    );
    assert!(
        matches!(
            app.world()
                .entity(surv_e)
                .get::<AerialTask>()
                .unwrap()
                .state,
            AerialBehavior::Surveilling { .. }
        ),
        "Surveillance Drone should enter Surveilling mission state"
    );
}

#[test]
fn pipe_placement_rejects_connecting_different_fluid_networks() {
    use sim::map::{
        build_grid_to_world, spawn_completed_pipe, spawn_completed_pumpjack,
        spawn_completed_water_pump, spawn_oil_field,
    };
    use sim::types::{
        ConstructionSite, OilReservoirs, PipeTile, PumpjackState, WaterBodies, WaterPumpState,
    };
    use sim::water::spawn_water_body;

    let mut app = build_app_headless();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    app.update();
    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;

    // Clear terrain around our test arena (-24..=-10, 10..=18)
    let arena = build_grid_to_world(-17, 14, &cfg);
    let clear_entities: Vec<Entity> = app
        .world_mut()
        .query_filtered::<(Entity, &Transform), Or<(
            With<sim::types::WaterTile>,
            With<sim::types::ForestTile>,
            With<sim::types::OreDeposit>,
            With<sim::types::ScrapHeap>,
            With<sim::types::OilWell>,
        )>>()
        .iter(app.world())
        .filter(|(_, tf)| tf.translation.truncate().distance(arena) < 12.0 * g)
        .map(|(e, _)| e)
        .collect();
    for e in clear_entities {
        app.world_mut().entity_mut(e).despawn();
    }

    // Spawn two REAL Blue pipe networks with DIFFERENT fluids:
    // - Water network: WaterTile(-22,14) + WaterPump(-21,14) -> Pipe(-20,14) -> Pipe(-19,14)
    // - CrudeOil network: OilWell/Pumpjack(-15,14) -> Pipe(-16,14) -> Pipe(-17,14)
    // Leaving (-18, 14) as a 1-tile gap between them, and (-19, 15)..(-17, 15) as a 3-tile detour above.
    let mut wb = app.world().resource::<WaterBodies>().clone();
    let mut oil_res = app.world().resource::<OilReservoirs>().clone();
    {
        let mut commands = app.world_mut().commands();
        let body_id = spawn_water_body(&mut commands, &cfg, &mut wb, &[(-22, 14)], 10_000.0);
        spawn_completed_water_pump(
            &mut commands,
            &cfg,
            Faction::Blue,
            WaterPumpState::new((-21, 14), (-22, 14), body_id),
        );
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (-20, 14));
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (-19, 14));

        let res_id = spawn_oil_field(&mut commands, &cfg, &mut oil_res, &[(-15, 14)], 2_000.0);
        spawn_completed_pumpjack(
            &mut commands,
            &cfg,
            Faction::Blue,
            PumpjackState::new((-15, 14), res_id),
        );
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (-16, 14));
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (-17, 14));
    }
    *app.world_mut().resource_mut::<WaterBodies>() = wb;
    *app.world_mut().resource_mut::<OilReservoirs>() = oil_res;
    app.world_mut().flush();
    for _ in 0..5 {
        app.update();
    }

    let click_cell = |app: &mut App, cell: (i32, i32)| {
        let wp = build_grid_to_world(cell.0, cell.1, &cfg);
        {
            let mut ctrl = app.world_mut().resource_mut::<PlayerControl>();
            ctrl.pointer_over_ui = false;
            ctrl.cursor_world = Some(wp);
        }
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .clear_just_pressed(MouseButton::Left);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(MouseButton::Left);
        app.update();
    };

    // 1. Clicking the 1-tile bridge cell (-18, 14) between Water and CrudeOil MUST be rejected
    app.world_mut().resource_mut::<PlayerControl>().placing = Some(BuildingKind::Pipe);
    click_cell(&mut app, (-18, 14));
    assert!(
        app.world()
            .resource::<PlayerControl>()
            .pipe_points
            .is_empty(),
        "Bridge pipe cell between Water and CrudeOil networks must be rejected on first click"
    );

    // 2. Starting on Water at (-19, 15) and trying to run across to CrudeOil at (-17, 15) MUST be rejected
    click_cell(&mut app, (-19, 15));
    assert_eq!(
        app.world().resource::<PlayerControl>().pipe_points,
        vec![(-19, 15)],
        "Extending Water network into empty cell (-19, 15) should succeed"
    );
    click_cell(&mut app, (-17, 15));
    assert_eq!(
        app.world().resource::<PlayerControl>().pipe_points,
        vec![(-19, 15)],
        "Pipe segment connecting Water run to CrudeOil network must be rejected"
    );

    // 3. Extending Water run safely north to (-19, 16) and finalizing succeeds
    click_cell(&mut app, (-19, 16));
    assert_eq!(
        app.world().resource::<PlayerControl>().pipe_points,
        vec![(-19, 15), (-19, 16)]
    );
    click_cell(&mut app, (-19, 16)); // finalize
    let queued_pipes: Vec<(i32, i32)> = app
        .world_mut()
        .query::<(&ConstructionSite, &PipeTile)>()
        .iter(app.world())
        .map(|(_, pt)| pt.cell)
        .collect();
    assert!(
        queued_pipes.contains(&(-19, 15)) && queued_pipes.contains(&(-19, 16)),
        "Safe Water pipe extension should queue normally, got {queued_pipes:?}"
    );
    assert!(
        !queued_pipes.contains(&(-18, 14)) && !queued_pipes.contains(&(-17, 15)),
        "Conflicting bridge cells must never be queued, got {queued_pipes:?}"
    );

    // 4. Attempting to place a FuelingStation (Diesel) directly adjacent to the Water pipe MUST be rejected
    app.world_mut().resource_mut::<PlayerControl>().placing = Some(BuildingKind::FuelingStation);
    {
        let mut ctrl = app.world_mut().resource_mut::<PlayerControl>();
        ctrl.pointer_over_ui = false;
        ctrl.cursor_world = Some(Vec2::new(-20.0 * g, 13.0 * g));
    }
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .clear_just_pressed(MouseButton::Left);
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .release(MouseButton::Left);
    app.update();
    let fs_sites = app
        .world_mut()
        .query::<&ConstructionSite>()
        .iter(app.world())
        .filter(|s| s.kind == BuildingKind::FuelingStation)
        .count();
    assert_eq!(
        fs_sites, 0,
        "FuelingStation (Diesel) must be rejected when placed adjacent to a Water pipe network"
    );
}

#[test]
fn drone_decommission_button_toggles_mark_and_recycling_bay_status_renders() {
    use sim::types::MarkedForDecommission;

    let mut app = build_app_headless();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;

    let (worker, enemy, rp) = {
        let mut commands = app.world_mut().commands();
        let worker = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            sim::types::DroneKind::Worker,
            Vec2::new(-10.0 * g, 0.0),
        );
        let enemy = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Red,
            sim::types::DroneKind::LightCombat,
            Vec2::new(10.0 * g, 0.0),
        );
        let rp = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::RecyclingPlant,
            Vec2::new(-14.0 * g, -8.0 * g),
        );
        (worker, enemy, rp)
    };
    app.world_mut().flush();

    // 1. Selecting friendly Worker shows "Decommission" button and toggles MarkedForDecommission
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(worker);
    app.update();
    assert!(
        button_labels(&mut app).contains(&"Decommission".to_string()),
        "Friendly drone menu must show 'Decommission' button"
    );
    assert!(
        app.world()
            .entity(worker)
            .get::<MarkedForDecommission>()
            .is_none()
    );

    click_button(&mut app, "Decommission");
    assert!(
        app.world()
            .entity(worker)
            .get::<MarkedForDecommission>()
            .is_some(),
        "Clicking 'Decommission' must mark the drone for decommissioning"
    );
    assert!(
        button_labels(&mut app).contains(&"Cancel Decommission".to_string()),
        "Marked drone menu must flip button to 'Cancel Decommission'"
    );

    click_button(&mut app, "Cancel Decommission");
    assert!(
        app.world()
            .entity(worker)
            .get::<MarkedForDecommission>()
            .is_none(),
        "Clicking 'Cancel Decommission' must remove MarkedForDecommission"
    );

    // 2. Selecting enemy drone does NOT show "Decommission" button
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(enemy);
    app.update();
    assert!(
        !button_labels(&mut app).contains(&"Decommission".to_string()),
        "Enemy drone menu must not expose player's 'Decommission' button"
    );

    // 3. Selecting RecyclingPlant displays Decommission Bay status
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(rp);
    app.update();
    let has_bay_text = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .any(|t| t.0.contains("Decommission Bay: Ready"));
    assert!(
        has_bay_text,
        "RecyclingPlant selection panel must show bay readiness text"
    );
}

#[test]
fn drone_center_build_menu_module_buttons_and_hud_caps_work() {
    use sim::types::{DroneCategory, DroneCenterModuleSlot, DroneCenterState};

    let mut app = build_app_headless();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();
    app.update();

    // 1. Top HUD displays live per-category drone caps
    let has_caps_hud = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .any(|t| t.0.contains("Caps W:") && t.0.contains("/10") && t.0.contains("C:0/20"));
    assert!(
        has_caps_hud,
        "Top HUD must display per-category drone counts and caps"
    );

    // 2. Buildings menu includes Drone Center with hotkey [N] and Metal + Copper Wire cost
    click_button(&mut app, "Buildings [B]");
    let bldg_labels = button_labels(&mut app);
    assert!(
        bldg_labels
            .iter()
            .any(|l| l.contains("[N]") && l.contains("Drone Center") && l.contains("w)")),
        "Buildings menu must list Drone Center with [N] hotkey and metal+wire cost, got {bldg_labels:?}"
    );

    // 3. Selecting a completed DroneCenter exposes module slot controls and transitions slot state
    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;
    let dc = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::DroneCenter,
            Vec2::new(-12.0 * g, -8.0 * g),
        )
    };
    app.world_mut().flush();
    app.world_mut().resource_mut::<PlayerControl>().selected = Some(dc);
    app.update();

    let dc_buttons = button_labels(&mut app);
    assert!(dc_buttons.contains(&"S1: Worker (+10)".to_string()));
    assert!(dc_buttons.contains(&"S1: Support (+10)".to_string()));
    assert!(dc_buttons.contains(&"S1: Aerial (+10)".to_string()));
    assert!(dc_buttons.contains(&"S1: Combat (+20)".to_string()));

    click_button(&mut app, "S1: Worker (+10)");
    assert_eq!(
        app.world()
            .entity(dc)
            .get::<DroneCenterState>()
            .unwrap()
            .slots[0],
        DroneCenterModuleSlot::WaitingResources {
            category: DroneCategory::Worker
        }
    );
    assert!(button_labels(&mut app).contains(&"Cancel S1 (Worker)".to_string()));

    click_button(&mut app, "Cancel S1 (Worker)");
    assert_eq!(
        app.world()
            .entity(dc)
            .get::<DroneCenterState>()
            .unwrap()
            .slots[0],
        DroneCenterModuleSlot::Empty
    );

    // Set slot 0 Active and verify Demolish button initiates Demolishing
    app.world_mut()
        .get_mut::<DroneCenterState>(dc)
        .unwrap()
        .slots[0] = DroneCenterModuleSlot::Active {
        category: DroneCategory::Combat,
    };
    app.update();
    assert!(button_labels(&mut app).contains(&"Demolish S1 (Combat)".to_string()));
    click_button(&mut app, "Demolish S1 (Combat)");
    assert!(matches!(
        app.world()
            .entity(dc)
            .get::<DroneCenterState>()
            .unwrap()
            .slots[0],
        DroneCenterModuleSlot::Demolishing {
            category: DroneCategory::Combat,
            ..
        }
    ));
}

#[test]
fn army_menu_sector_grid_hold_retreat_assignment_and_blue_spawner_toggle() {
    use scifi_logistics::SectorAssignMode;
    use sim::battle_groups::{
        BattleGroupsState, is_contiguous_sector_line, sector_cell_center, sector_cell_for_pos,
    };

    let mut app = build_app_headless();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let blue_hub_pos = Vec2::new(-sim::map::effective_start_x_offset(&cfg), 0.0);
    let (hub_col, hub_row) = sector_cell_for_pos(blue_hub_pos, &cfg);
    let hold_col = hub_col + 5;
    let retreat_col = hub_col + 2;

    // Spawn 2 Commanders + 14 Lights + 3 Heavies + 1 Artillery (20 total <= hub_combat cap)
    // so both BG 1 and BG 2 are created with active, unlocked Commanders.
    {
        let mut commands = app.world_mut().commands();
        for i in 0..2 {
            sim::map::spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::Commander,
                blue_hub_pos + Vec2::new(40.0, -40.0 + i as f32 * 80.0),
            );
        }
        for i in 0..14 {
            sim::map::spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::LightCombat,
                blue_hub_pos + Vec2::new(120.0 + (i % 5) as f32 * 20.0, (i / 5) as f32 * 20.0),
            );
        }
        for i in 0..3 {
            sim::map::spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::HeavyCombat,
                blue_hub_pos + Vec2::new(80.0, 120.0 + i as f32 * 25.0),
            );
        }
        sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Artillery,
            blue_hub_pos + Vec2::new(60.0, -100.0),
        );
    }
    app.world_mut().flush();
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(
        app.world()
            .resource::<BattleGroupsState>()
            .blue_groups
            .len(),
        2,
        "2 Commander drones should automatically create BG 1 and BG 2"
    );

    // Simulates pressing LMB on the first sector, dragging across `cells`, and releasing LMB.
    let drag_sectors = |app: &mut App, cells: &[(usize, usize)]| {
        assert!(!cells.is_empty());
        {
            let mut ctrl = app.world_mut().resource_mut::<PlayerControl>();
            ctrl.pointer_over_ui = false;
            ctrl.cursor_world = Some(sector_cell_center(cells[0], &cfg));
        }
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .clear_just_pressed(MouseButton::Left);

        for &cell in &cells[1..] {
            {
                let mut ctrl = app.world_mut().resource_mut::<PlayerControl>();
                ctrl.pointer_over_ui = false;
                ctrl.cursor_world = Some(sector_cell_center(cell, &cfg));
            }
            app.update();
        }

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(MouseButton::Left);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .clear_just_released(MouseButton::Left);
        app.update();
    };

    // 1. Open Army menu: BG 1 and BG 2 buttons appear; Hold/Retreat buttons stay hidden until a BG is clicked
    click_button(&mut app, "Army [G]");
    let bg1_btn = {
        let g1 = &app.world().resource::<BattleGroupsState>().blue_groups[0];
        format!(
            "BG {} ({}/{})",
            g1.id,
            g1.total_alive(),
            cfg.battle_groups.total_capacity()
        )
    };
    let bg2_btn = {
        let g2 = &app.world().resource::<BattleGroupsState>().blue_groups[1];
        format!(
            "BG {} ({}/{})",
            g2.id,
            g2.total_alive(),
            cfg.battle_groups.total_capacity()
        )
    };
    let labels_init = button_labels(&mut app);
    assert!(labels_init.contains(&bg1_btn));
    assert!(labels_init.contains(&bg2_btn));
    assert!(
        !labels_init.contains(&"Set Hold Location".to_string()),
        "Set Hold Location must only appear after clicking a battle group button"
    );
    assert!(
        !labels_init.contains(&"Hold".to_string()) && !labels_init.contains(&"Retreat".to_string()),
        "Movement Stance buttons must only appear when a battle group is selected"
    );

    // 2. Click BG 1 -> reveals per-BG Movement Stance buttons (Hold & Retreat only) + Set Hold Location
    //    BG 1 starts auto-staged to a nearby open sector, so Clear Hold & Set Retreat Location appear
    //    immediately; clearing Hold hides Set Retreat Location until a new Hold line is set.
    click_button(&mut app, &bg1_btn);
    let labels_bg1 = button_labels(&mut app);
    assert!(labels_bg1.contains(&"Hold".to_string()));
    assert!(labels_bg1.contains(&"Retreat".to_string()));
    assert!(
        !labels_bg1.contains(&"Slow Advance".to_string())
            && !labels_bg1.contains(&"Rapid Advance".to_string()),
        "Slow Advance and Rapid Advance stances must be removed"
    );
    assert!(labels_bg1.contains(&"Set Hold Location".to_string()));
    assert!(
        labels_bg1.contains(&"Set Retreat Location".to_string()),
        "Auto-staged BG 1 should expose Set Retreat Location immediately"
    );
    click_button(&mut app, "Clear Hold");
    let labels_bg1_cleared = button_labels(&mut app);
    assert!(
        !labels_bg1_cleared.contains(&"Set Retreat Location".to_string()),
        "Set Retreat Location must not be clickable once BG 1 Hold line is cleared"
    );

    // Setting stance on BG 1 changes ONLY BG 1 (leaving BG 2 in Hold)
    click_button(&mut app, "Retreat");
    {
        let bgs = app.world().resource::<BattleGroupsState>();
        assert_eq!(
            bgs.group(Faction::Blue, 1).unwrap().stance,
            sim::types::MovementStance::Retreat
        );
        assert_eq!(
            bgs.group(Faction::Blue, 2).unwrap().stance,
            sim::types::MovementStance::Hold
        );
    }
    click_button(&mut app, "Hold");
    assert_eq!(
        app.world()
            .resource::<BattleGroupsState>()
            .group(Faction::Blue, 1)
            .unwrap()
            .stance,
        sim::types::MovementStance::Hold
    );

    // 3. Click Set Hold Location for BG 1 -> drag diagonally + attempt 4th sector ->
    //    strictly 4-connected, capped at 3 sectors!
    click_button(&mut app, "Set Hold Location");
    assert_eq!(
        app.world().resource::<PlayerControl>().assigning_sector,
        Some((1, SectorAssignMode::Hold))
    );
    let hold_drag = [
        (hold_col, hub_row.saturating_sub(1)),
        (hold_col + 1, hub_row), // diagonal -> bridged orthogonally (3 sectors total)
        (hold_col + 2, hub_row), // 4th sector -> rejected by 3-sector cap
    ];
    drag_sectors(&mut app, &hold_drag);
    let bg1_hold = app
        .world()
        .resource::<BattleGroupsState>()
        .group(Faction::Blue, 1)
        .unwrap()
        .hold_sector_line
        .clone();
    assert_eq!(
        bg1_hold.len(),
        3,
        "Battle group Hold line must cap at 3 sectors, got {bg1_hold:?}"
    );
    assert!(is_contiguous_sector_line(&bg1_hold, &cfg));
    assert!(
        app.world()
            .resource::<PlayerControl>()
            .assigning_sector
            .is_none()
    );
    assert!(
        button_labels(&mut app).contains(&"Set Retreat Location".to_string()),
        "Set Retreat Location must unlock once BG 1 Hold line is set"
    );

    // 4. Click Set Retreat Location for BG 1 -> Hold/beyond Hold rejected; 2-sector Retreat line accepted
    click_button(&mut app, "Set Retreat Location");
    assert_eq!(
        app.world().resource::<PlayerControl>().assigning_sector,
        Some((1, SectorAssignMode::Retreat))
    );
    drag_sectors(&mut app, &[bg1_hold[0]]);
    assert!(
        !app.world()
            .resource::<BattleGroupsState>()
            .group(Faction::Blue, 1)
            .unwrap()
            .has_retreat_sector_line(),
        "Retreat line cannot overlap BG 1 Hold sectors"
    );
    let bg1_retreat_drag = [
        (retreat_col, hub_row.saturating_sub(1)),
        (retreat_col, hub_row),
    ];
    drag_sectors(&mut app, &bg1_retreat_drag);
    assert_eq!(
        app.world()
            .resource::<BattleGroupsState>()
            .group(Faction::Blue, 1)
            .unwrap()
            .retreat_sector_line,
        bg1_retreat_drag.to_vec()
    );

    // 5. Select BG 2 -> cannot claim sectors already assigned to BG 1; free sectors commit cleanly!
    click_button(&mut app, &bg2_btn);
    let bg2_prev_hold = app
        .world()
        .resource::<BattleGroupsState>()
        .group(Faction::Blue, 2)
        .unwrap()
        .hold_sector_line
        .clone();
    click_button(&mut app, "Set Hold Location");
    assert_eq!(
        app.world().resource::<PlayerControl>().assigning_sector,
        Some((2, SectorAssignMode::Hold))
    );
    drag_sectors(&mut app, &[bg1_hold[0]]);
    assert_eq!(
        app.world()
            .resource::<BattleGroupsState>()
            .group(Faction::Blue, 2)
            .unwrap()
            .hold_sector_line,
        bg2_prev_hold,
        "BG 2 must not be assignable to sectors already assigned to BG 1"
    );
    let bg2_hold_drag = [(hold_col, hub_row + 1)];
    // Press [R] while assigning BG 2 to rotate single-sector orientation to E/W before placing
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyR);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .clear_just_pressed(KeyCode::KeyR);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .release(KeyCode::KeyR);
    drag_sectors(&mut app, &bg2_hold_drag);
    assert_eq!(
        app.world()
            .resource::<BattleGroupsState>()
            .group(Faction::Blue, 2)
            .unwrap()
            .hold_sector_line,
        bg2_hold_drag.to_vec()
    );
    assert_eq!(
        app.world()
            .resource::<BattleGroupsState>()
            .group(Faction::Blue, 2)
            .unwrap()
            .hold_single_orientation,
        sim::battle_groups::SectorLineOrientation::EastWest,
        "Pressing [R] while drawing single-sector Hold line must commit E/W orientation"
    );
    // Army menu exposes clickable 'Hold: E/W' and 'Hold Face: N/S' buttons for E/W Hold lines
    let labels = button_labels(&mut app);
    assert!(labels.contains(&"Hold: E/W".to_string()));
    let face_btn = if labels.contains(&"Hold Face: N".to_string()) {
        "Hold Face: N"
    } else {
        "Hold Face: S"
    };
    assert!(
        labels.contains(&face_btn.to_string()),
        "E/W Hold line must expose Hold Face button, got {labels:?}"
    );
    click_button(&mut app, face_btn);
    assert!(
        app.world()
            .resource::<BattleGroupsState>()
            .group(Faction::Blue, 2)
            .unwrap()
            .hold_flip_facing,
        "Clicking Hold Face button must flip hold_flip_facing"
    );
    click_button(&mut app, "Hold: E/W");
    assert_eq!(
        app.world()
            .resource::<BattleGroupsState>()
            .group(Faction::Blue, 2)
            .unwrap()
            .hold_single_orientation,
        sim::battle_groups::SectorLineOrientation::NorthSouth
    );
    assert!(button_labels(&mut app).contains(&"Hold: N/S".to_string()));

    // 6. Pressing [F] while assigning a sector flips E/W facing on commit without toggling Fog
    let fog_before = app
        .world()
        .resource::<sim::fog::FogOfWar>()
        .debug_reveal_all;
    click_button(&mut app, "Set Hold Location");
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyR);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyF);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .clear_just_pressed(KeyCode::KeyR);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .clear_just_pressed(KeyCode::KeyF);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .release(KeyCode::KeyR);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .release(KeyCode::KeyF);
    assert!(
        app.world().resource::<PlayerControl>().sector_flip_facing,
        "Pressing [F] during sector assignment must toggle sector_flip_facing"
    );
    assert_eq!(
        app.world()
            .resource::<sim::fog::FogOfWar>()
            .debug_reveal_all,
        fog_before,
        "Pressing [F] during sector assignment must not toggle debug Fog of War"
    );
    drag_sectors(&mut app, &bg2_hold_drag);
    {
        let g2 = app
            .world()
            .resource::<BattleGroupsState>()
            .group(Faction::Blue, 2)
            .unwrap();
        assert!(
            g2.hold_ew_face_north.is_some(),
            "Committing Hold line must snapshot territory-aware hold_ew_face_north"
        );
        assert!(
            g2.hold_flip_facing,
            "Pressing [F] before committing Hold line must persist hold_flip_facing = true"
        );
        assert!(!app.world().resource::<PlayerControl>().sector_flip_facing);
    }

    // 7. Switching back to BG 1 and clicking Clear Hold also clears BG 1 Retreat
    click_button(&mut app, &bg1_btn);
    click_button(&mut app, "Clear Hold");
    {
        let g1 = app
            .world()
            .resource::<BattleGroupsState>()
            .group(Faction::Blue, 1)
            .unwrap();
        assert!(!g1.has_hold_sector_line());
        assert!(!g1.has_retreat_sector_line());
    }

    // 7. Blue Spawner toggle flips GameConfig flag regardless of initial config.toml value
    let initial_blue_spawner = app
        .world()
        .resource::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled;
    let diff_lbl = app
        .world()
        .resource::<GameConfig>()
        .enemy_ai
        .difficulty
        .label();
    let before_lbl = format!(
        "Blue Spawner: {} ({diff_lbl})",
        if initial_blue_spawner { "ON" } else { "OFF" }
    );
    let after_lbl = format!(
        "Blue Spawner: {} ({diff_lbl})",
        if initial_blue_spawner { "OFF" } else { "ON" }
    );
    click_button(&mut app, &before_lbl);
    assert_eq!(
        app.world()
            .resource::<GameConfig>()
            .enemy_ai
            .spawner
            .blue_spawner_enabled,
        !initial_blue_spawner
    );
    assert!(button_labels(&mut app).contains(&after_lbl));
}

#[test]
fn perf_profiler_instruments_modules_detects_fps_drops_and_writes_log_file() {
    use sim::perf::{PerfCollector, PerfRollingStats, PerfScope};
    use std::time::Duration;

    let mut log_path = std::env::temp_dir();
    log_path.push(format!(
        "scifi_logistics_perf_test_{}_{}.log",
        std::process::id(),
        scifi_logistics::fresh_random_seed()
    ));
    // Pre-populate stale content to verify perf.log is truncated/replaced on game start
    std::fs::write(&log_path, "STALE_PREVIOUS_SESSION_LINE\n").unwrap();

    let mut cfg = GameConfig::load_from_disk();
    cfg.perf.enabled = true;
    cfg.perf.write_log_file = true;
    cfg.perf.log_file = log_path.to_string_lossy().to_string();
    cfg.perf.warmup_secs = 0.05;
    cfg.perf.log_cooldown_secs = 0.05;
    cfg.perf.fps_drop_threshold = 45.0;
    cfg.perf.spike_frame_ms = 33.3;
    cfg.perf.min_cpu_ms_for_spike = 40.0;
    cfg.perf.rolling_window_frames = 12;

    let mut gizmo_store = GizmoConfigStore::default();
    gizmo_store.insert(GizmoConfig::default(), DefaultGizmoConfigGroup);
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .init_resource::<Assets<Mesh>>()
        .init_resource::<Assets<ColorMaterial>>()
        .init_resource::<Assets<Image>>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .add_message::<MouseWheel>()
        .add_message::<MouseMotion>()
        .insert_resource(gizmo_store)
        .init_resource::<GizmoStorage<DefaultGizmoConfigGroup, ()>>()
        .insert_resource(cfg)
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            Duration::from_millis(16),
        ))
        .add_plugins((SimPlugins, AppPlugins));

    // Warmup at healthy ~62.5 FPS (16ms/frame) across enough frames to run FixedUpdate ticks too
    for _ in 0..8 {
        app.update();
    }

    // Verify both sim and app modules were instrumented automatically at startup
    {
        let stats = app.world().resource::<PerfRollingStats>();
        assert!(
            stats.total_frames >= 6,
            "Perf must run by default from game start"
        );
        let last = stats
            .last_sample
            .as_ref()
            .expect("PerfRollingStats must record frame samples");
        assert!(
            last.scope_calls[PerfScope::AppRenderOverlays.index()] >= 1,
            "RenderOverlayPlugin must be instrumented"
        );
        assert!(
            last.scope_calls[PerfScope::AppUiPanels.index()] >= 1,
            "UiPlugin must be instrumented"
        );
        assert!(
            last.scope_calls[PerfScope::AppCamera.index()] >= 1,
            "CameraPlugin must be instrumented"
        );
        assert!(
            last.scope_calls[PerfScope::AppVisuals.index()] >= 1,
            "VisualsPlugin must be instrumented"
        );
    }

    // An external OS/VSync 50ms frame with low game CPU (< min_cpu_ms_for_spike) must NOT log as a SPIKE
    let spikes_before = app.world().resource::<PerfRollingStats>().spike_events;
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        Duration::from_millis(50),
    ));
    app.update();
    assert_eq!(
        app.world().resource::<PerfRollingStats>().spike_events,
        spikes_before,
        "External VSync/OS 50ms hitch with low game CPU must be filtered out by min_cpu_ms_for_spike"
    );

    // Inject a genuine 55ms CPU frame spike and record slow SimTotal + SimLogistics duration (>= 40ms)
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        Duration::from_millis(55),
    ));
    {
        let collector = app.world().resource::<PerfCollector>();
        collector.record_ns(PerfScope::SimTotal, 45_000_000);
        collector.record_ns(PerfScope::SimLogistics, 42_500_000);
    }
    app.update();

    // Sustain 28ms frames (~35.7 FPS < 45.0 threshold, below 33.3ms spike) to trigger SUSTAINED drop
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        Duration::from_millis(28),
    ));
    for _ in 0..14 {
        app.update();
    }

    // Recover back to 16ms frames (~62.5 FPS >= 50 FPS) to trigger RECOVERED entry
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        Duration::from_millis(16),
    ));
    for _ in 0..16 {
        app.update();
    }

    // Trigger match restart to confirm restart summary is logged
    app.world_mut()
        .resource_mut::<MatchRestartRequest>()
        .requested = true;
    app.update();

    let stats = app.world().resource::<PerfRollingStats>();
    assert!(
        stats.spike_events >= 1,
        "50ms frame must be detected as an FPS spike"
    );
    assert!(
        stats.sustained_events >= 1,
        "28ms sustained frames must be detected as a sustained FPS drop"
    );

    let log_contents = std::fs::read_to_string(&log_path)
        .expect("Perf logger must create and write to configured log file");
    let _ = std::fs::remove_file(&log_path);

    assert!(
        !log_contents.contains("STALE_PREVIOUS_SESSION_LINE"),
        "Perf log file must be truncated/replaced on every game start:\n{log_contents}"
    );
    assert!(
        log_contents.contains("PERF SESSION START"),
        "Log file must contain startup header:\n{log_contents}"
    );
    assert!(
        log_contents.contains("SPIKE"),
        "Log file must record frame spike:\n{log_contents}"
    );
    assert!(
        log_contents.contains("cpu="),
        "Log file must report exclusive CPU ms alongside frame ms:\n{log_contents}"
    );
    assert!(
        log_contents.contains("SimLogistics"),
        "Log file must report top culprit modules:\n{log_contents}"
    );
    assert!(
        log_contents.contains("SUSTAINED"),
        "Log file must record sustained FPS drop:\n{log_contents}"
    );
    assert!(
        log_contents.contains("RECOVERED"),
        "Log file must record FPS recovery:\n{log_contents}"
    );
    // Verify no orphaned RECOVERED lines (recovery count must not exceed logged sustained drops)
    let recovered_count = log_contents.matches("RECOVERED").count();
    let sustained_count =
        log_contents.matches("SUSTAINED").count() + log_contents.matches("SPIKE+LOW").count();
    assert!(
        recovered_count <= sustained_count,
        "Must not emit orphaned RECOVERED lines (recovered={recovered_count}, sustained={sustained_count}):\n{log_contents}"
    );
    assert!(
        log_contents.contains("MATCH RESTART"),
        "Log file must record match restart summary:\n{log_contents}"
    );
}

#[test]
fn interactive_road_2x2_and_4x4_chunk_placement_and_seamless_join_work() {
    use sim::map::build_grid_to_world;
    use sim::types::{ConstructionSite, RoadChunkSize};

    let mut app = build_app_headless();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    // Clear any procedural terrain near (0, 0) so our road clicks are guaranteed clear
    let mut to_despawn = Vec::new();
    for e in app
        .world_mut()
        .query_filtered::<(Entity, &Transform), Or<(
            With<sim::types::WaterTile>,
            With<sim::types::ForestTile>,
            With<sim::types::OreDeposit>,
            With<sim::types::ScrapHeap>,
            With<sim::types::OilWell>,
        )>>()
        .iter(app.world())
        .filter(|(_, tf)| tf.translation.truncate().length() < 900.0)
        .map(|(e, _)| e)
    {
        to_despawn.push(e);
    }
    for e in to_despawn {
        app.world_mut().entity_mut(e).despawn();
    }
    if let Some(mut terrain) = app
        .world_mut()
        .get_resource_mut::<sim::cliffs::TerrainElevation>()
    {
        terrain.clear_near(Vec2::ZERO, 900.0);
    }
    app.update();

    let left_click = |app: &mut App, world_pos: Vec2| {
        {
            let mut ctrl = app.world_mut().resource_mut::<PlayerControl>();
            ctrl.pointer_over_ui = false;
            ctrl.cursor_world = Some(world_pos);
        }
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        let mut mb = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
        mb.clear_just_pressed(MouseButton::Left);
        mb.release(MouseButton::Left);
        app.update();
    };

    // 1. Select Road via hotkey [K], verify default 2x2 chunk size, and draw 2 adjacent 2x2 chunks
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyK);
    app.update();
    {
        let mut kb = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        kb.clear_just_pressed(KeyCode::KeyK);
        kb.release(KeyCode::KeyK);
    }
    assert_eq!(
        app.world().resource::<PlayerControl>().placing,
        Some(BuildingKind::Road)
    );
    assert_eq!(
        app.world().resource::<PlayerControl>().road_chunk_size,
        RoadChunkSize::TwoByTwo
    );

    // Click chunk origin (0, 0), then chunk origin (2, 0), then terminus (2, 0) to commit -> 2 chunks = 8 tiles
    left_click(&mut app, build_grid_to_world(0, 0, &cfg));
    left_click(&mut app, build_grid_to_world(2, 0, &cfg));
    left_click(&mut app, build_grid_to_world(2, 0, &cfg));

    let road_sites_2x2 = app
        .world_mut()
        .query::<&ConstructionSite>()
        .iter(app.world())
        .filter(|s| s.kind == BuildingKind::Road)
        .count();
    assert_eq!(
        road_sites_2x2, 8,
        "2 adjacent 2x2 road chunks must queue exactly 8 Road construction sites"
    );

    // 2. Select Road again, press [R] at start of build process to toggle to 4x4, and draw 1 chunk
    //    overlapping the existing 2x2 road at (0, 0) -> 16 - 8 = 8 NEW tiles (no duplicates!)
    app.world_mut().resource_mut::<PlayerControl>().placing = Some(BuildingKind::Road);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyR);
    app.update();
    {
        let mut kb = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        kb.clear_just_pressed(KeyCode::KeyR);
        kb.release(KeyCode::KeyR);
    }
    assert_eq!(
        app.world().resource::<PlayerControl>().road_chunk_size,
        RoadChunkSize::FourByFour,
        "Pressing [R] at start of Road build must toggle chunk size to 4x4"
    );

    left_click(&mut app, build_grid_to_world(0, 0, &cfg));
    left_click(&mut app, build_grid_to_world(0, 0, &cfg));

    let total_road_sites = app
        .world_mut()
        .query::<&ConstructionSite>()
        .iter(app.world())
        .filter(|s| s.kind == BuildingKind::Road)
        .count();
    assert_eq!(
        total_road_sites, 16,
        "4x4 chunk overlapping existing 8-tile 2x2 road must seamlessly add only the 8 missing tiles (total 16)"
    );
}
