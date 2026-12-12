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
    let cfg = GameConfig::load_from_disk();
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
    use sim::territory::TerritoryState;
    use sim::types::{MovementStance, PerimeterFormation};

    let mut app = build_app_headless();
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

    // Clicking a building entry selects it for placement
    click_button_with_text(&mut app, "Recharge Station");
    assert_eq!(
        app.world().resource::<PlayerControl>().placing,
        Some(BuildingKind::RechargeStation)
    );

    // 3. Click "Army [G]" -> switches right-side panel to Army Controls (Formation + Stance)
    click_button_with_text(&mut app, "Army [G]");
    assert_eq!(
        app.world().resource::<PlayerControl>().open_menu,
        Some(RightMenu::Army)
    );
    {
        let terr = app.world().resource::<TerritoryState>();
        assert_eq!(terr.blue_front.formation, PerimeterFormation::Arc);
        assert_eq!(terr.blue_front.stance, MovementStance::Hold);
    }

    // Click "Line" and "Rapid Advance" -> updates Blue's formation & stance independently
    click_button_with_text(&mut app, "Line");
    click_button_with_text(&mut app, "Rapid Advance");
    {
        let terr = app.world().resource::<TerritoryState>();
        assert_eq!(terr.blue_front.formation, PerimeterFormation::Line);
        assert_eq!(terr.blue_front.stance, MovementStance::RapidAdvance);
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
