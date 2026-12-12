use bevy::diagnostic::{DiagnosticsStore, FrameTimeDiagnosticsPlugin};
use bevy::ecs::system::SystemParam;
use bevy::picking::hover::Hovered;
use bevy::prelude::*;

use crate::config::GameConfig;
use crate::enemy_ai::EnemyAiState;
use crate::fog::{FogOfWar, FogOverlay};
use crate::map::{
    compute_trench_line, effective_start_x_offset, is_trench_cell_blocked, overlaps_any_obstacle,
    overlaps_box_footprint, snap_building_to_grid, snap_to_build_grid, spawn_construction_site,
    spawn_construction_site_with_rotation, spawn_initial_match_entities, CameraZoomTarget,
    MapGround, MatchEntity,
};
use crate::nav::NavGrid;
use crate::power::PowerSummary;
use crate::territory::TerritoryState;
use crate::types::*;

pub struct UiPlugin;

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SelectionUiTracker>()
            .init_resource::<PendingUiActions>()
            .init_resource::<MatchRestartRequest>()
            .init_resource::<MatchClock>()
            .add_systems(Startup, setup_hud_ui)
            .add_systems(
                Update,
                (
                    update_pointer_over_ui,
                    highlight_hovered_buttons,
                    poll_ui_button_clicks,
                    handle_hotkeys,
                    handle_world_mouse_input,
                    process_pending_ui_actions,
                    handle_match_restart,
                    update_top_hud_text,
                    sync_selection_panel,
                    sync_victory_banner,
                )
                    .chain(),
            );
    }
}

#[derive(Resource, Default)]
pub struct MatchRestartRequest {
    pub requested: bool,
    /// When true, reloads `config.toml` from disk before rebuilding the match world.
    pub reload_config_from_disk: bool,
}

#[derive(Resource, Default)]
pub struct MatchClock {
    pub elapsed_secs: f64,
}

impl MatchClock {
    pub fn formatted(&self) -> String {
        let total = self.elapsed_secs.max(0.0) as u64;
        let hours = total / 3600;
        let mins = (total % 3600) / 60;
        let secs = total % 60;
        if hours > 0 {
            format!("{}:{:02}:{:02}", hours, mins, secs)
        } else {
            format!("{:02}:{:02}", mins, secs)
        }
    }
}

#[derive(Component)]
struct BuildToolbarLabel {
    hotkey: &'static str,
    kind: BuildingKind,
}

#[derive(Resource, Default)]
struct PendingUiActions {
    queue: Vec<UiAction>,
}

#[derive(Component)]
struct TopHudText;

#[derive(Component)]
struct SelectionPanelRoot;

#[derive(Component)]
struct SelectionHeaderText;

#[derive(Component)]
struct SelectionBodyText;

#[derive(Component)]
struct SelectionActionsRoot;

#[derive(Component)]
struct VictoryBannerRoot;

#[derive(Component)]
struct VictoryBannerText;

#[derive(Component)]
struct ButtonBaseColor(Color);

#[derive(Component, Clone, Debug)]
enum UiAction {
    SelectBuild(BuildingKind),
    CancelPlacement,
    TogglePause,
    CycleSpeed,
    ToggleFogDebug,
    RestartMatch,
    DeployHub,
    QueueHubDrone(DroneKind),
    CancelHubLast,
    ClearHubQueue,
    SetPerimeterFormation(PerimeterFormation),
    SetFactoryRecipe(Option<FactoryRecipe>),
    ToggleBuildingPause,
    ToggleWarehouseFilter(ResourceKind),
    ToggleAmmoDepotFilter(ResourceKind),
    ToggleSupplyCacheFilter(ResourceKind),
    ToggleParkingFilter(DroneKind),
    ToggleSupplyDroneFilter(ResourceKind),
    ToggleArtilleryContinuous,
    StartAssignTransport,
    SetTransportFocus(TransportFocus),
    ClearTransportAssignment,
    StartAssignMiner,
    ClearMinerAssignment,
    QueueDemolition,
    CancelConstruction,
}

#[derive(Resource, Default)]
struct SelectionUiTracker {
    last_selected: Option<Entity>,
    last_signature: u64,
    refresh_timer: f32,
}

fn poll_ui_button_clicks(
    mouse: Res<ButtonInput<MouseButton>>,
    btn_q: Query<(&Hovered, &UiAction)>,
    mut pending: ResMut<PendingUiActions>,
) {
    if !mouse.just_pressed(MouseButton::Left) {
        return;
    }
    for (hovered, action) in btn_q.iter() {
        if hovered.get() {
            pending.queue.push(action.clone());
        }
    }
}

fn setup_hud_ui(mut commands: Commands, cfg: Res<GameConfig>) {
    // 1. Top HUD Bar
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(8.0),
                left: Val::Px(8.0),
                right: Val::Px(8.0),
                padding: UiRect::axes(Val::Px(10.0), Val::Px(6.0)),
                column_gap: Val::Px(10.0),
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                ..default()
            },
            Hovered::default(),
            BackgroundColor(Color::srgba(0.08, 0.10, 0.14, 0.88)),
        ))
        .with_children(|parent| {
            parent.spawn((
                TopHudText,
                Text::new("Loading..."),
                TextFont {
                    font_size: FontSize::Px(13.0),
                    ..default()
                },
                TextColor(Color::srgb(0.92, 0.95, 1.0)),
            ));

            parent
                .spawn(Node {
                    column_gap: Val::Px(6.0),
                    align_items: AlignItems::Center,
                    ..default()
                })
                .with_children(|btns| {
                    spawn_small_button(btns, "Pause [Space]", UiAction::TogglePause);
                    spawn_small_button(btns, "Speed [Tab]", UiAction::CycleSpeed);
                    spawn_small_button(btns, "FoW [F]", UiAction::ToggleFogDebug);
                    spawn_small_button(btns, "Restart", UiAction::RestartMatch);
                });
        });

    // 2. Bottom-Left Build Toolbar
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                bottom: Val::Px(8.0),
                left: Val::Px(8.0),
                max_width: Val::Px(640.0),
                flex_wrap: FlexWrap::Wrap,
                row_gap: Val::Px(4.0),
                column_gap: Val::Px(4.0),
                padding: UiRect::all(Val::Px(6.0)),
                ..default()
            },
            Hovered::default(),
            BackgroundColor(Color::srgba(0.08, 0.10, 0.14, 0.88)),
        ))
        .with_children(|bar| {
            let hotkeys = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "-"];
            for (idx, &kind) in BuildingKind::ALL.iter().enumerate() {
                let hotkey = hotkeys.get(idx).copied().unwrap_or("?");
                let cost = kind.stats(&cfg).metal_cost as i32;
                let label = format!("[{}] {} ({}m)", hotkey, kind.short_tag(), cost);
                let bg = Color::srgb(0.18, 0.22, 0.30);
                bar.spawn((
                    UiAction::SelectBuild(kind),
                    ButtonBaseColor(bg),
                    Hovered::default(),
                    Node {
                        padding: UiRect::axes(Val::Px(7.0), Val::Px(4.0)),
                        ..default()
                    },
                    BackgroundColor(bg),
                ))
                .with_children(|b| {
                    b.spawn((
                        BuildToolbarLabel { hotkey, kind },
                        Text::new(label),
                        TextFont {
                            font_size: FontSize::Px(11.5),
                            ..default()
                        },
                        TextColor(Color::WHITE),
                    ));
                });
            }
            spawn_small_button(bar, "[Esc] Cancel", UiAction::CancelPlacement);
        });

    // 3. Bottom-Right Context Selection Panel
    commands
        .spawn((
            SelectionPanelRoot,
            Node {
                position_type: PositionType::Absolute,
                bottom: Val::Px(8.0),
                right: Val::Px(8.0),
                width: Val::Px(310.0),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(6.0),
                padding: UiRect::all(Val::Px(10.0)),
                ..default()
            },
            Hovered::default(),
            BackgroundColor(Color::srgba(0.08, 0.10, 0.14, 0.90)),
        ))
        .with_children(|panel| {
            panel.spawn((
                SelectionHeaderText,
                Text::new("No Selection"),
                TextFont {
                    font_size: FontSize::Px(15.0),
                    ..default()
                },
                TextColor(Color::srgb(0.55, 0.82, 1.0)),
            ));
            panel.spawn((
                SelectionBodyText,
                Text::new("Click your Blue Hub to move or deploy.\nWASD/Arrows: Pan | Scroll: Zoom"),
                TextFont {
                    font_size: FontSize::Px(12.0),
                    ..default()
                },
                TextColor(Color::srgb(0.86, 0.89, 0.94)),
            ));
            panel.spawn((
                SelectionActionsRoot,
                Node {
                    flex_wrap: FlexWrap::Wrap,
                    row_gap: Val::Px(4.0),
                    column_gap: Val::Px(4.0),
                    ..default()
                },
            ));
        });

    // 4. Victory / Defeat Overlay (hidden while playing)
    commands
        .spawn((
            VictoryBannerRoot,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Percent(38.0),
                left: Val::Percent(35.0),
                width: Val::Percent(30.0),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                row_gap: Val::Px(12.0),
                padding: UiRect::all(Val::Px(20.0)),
                display: Display::None,
                ..default()
            },
            Hovered::default(),
            BackgroundColor(Color::srgba(0.06, 0.08, 0.12, 0.94)),
        ))
        .with_children(|banner| {
            banner.spawn((
                VictoryBannerText,
                Text::new("VICTORY"),
                TextFont {
                    font_size: FontSize::Px(28.0),
                    ..default()
                },
                TextColor(Color::srgb(1.0, 0.92, 0.35)),
            ));
            spawn_small_button(banner, "Play Again", UiAction::RestartMatch);
        });
}

fn spawn_small_button(parent: &mut ChildSpawnerCommands, label: &str, action: UiAction) {
    spawn_styled_button(parent, label, action, false);
}

fn spawn_styled_button(
    parent: &mut ChildSpawnerCommands,
    label: &str,
    action: UiAction,
    active: bool,
) {
    let bg = if active {
        Color::srgb(0.22, 0.52, 0.84)
    } else {
        Color::srgb(0.18, 0.22, 0.30)
    };
    parent
        .spawn((
            action,
            ButtonBaseColor(bg),
            Hovered::default(),
            Node {
                padding: UiRect::axes(Val::Px(7.0), Val::Px(4.0)),
                ..default()
            },
            BackgroundColor(bg),
        ))
        .with_children(|b| {
            b.spawn((
                Text::new(label.to_string()),
                TextFont {
                    font_size: FontSize::Px(11.5),
                    ..default()
                },
                TextColor(Color::WHITE),
            ));
        });
}

fn update_pointer_over_ui(
    hovered_q: Query<&Hovered, With<Node>>,
    mut control: ResMut<PlayerControl>,
) {
    control.pointer_over_ui = hovered_q.iter().any(|h| h.get());
}

fn highlight_hovered_buttons(
    mut btn_q: Query<(&Hovered, &ButtonBaseColor, &mut BackgroundColor), Changed<Hovered>>,
) {
    for (hovered, base, mut bg) in btn_q.iter_mut() {
        if hovered.get() {
            let srgba = base.0.to_srgba();
            bg.0 = Color::srgb(
                (srgba.red + 0.14).min(1.0),
                (srgba.green + 0.14).min(1.0),
                (srgba.blue + 0.14).min(1.0),
            );
        } else {
            bg.0 = base.0;
        }
    }
}

fn handle_hotkeys(
    keys: Res<ButtonInput<KeyCode>>,
    mut control: ResMut<PlayerControl>,
    mut sim: ResMut<SimSpeed>,
) {
    if keys.just_pressed(KeyCode::Escape) {
        control.placing = None;
        control.trench_start = None;
        control.assigning_transport = None;
        control.assigning_miner = None;
    }
    if keys.just_pressed(KeyCode::Space) {
        sim.paused = !sim.paused;
    }
    if keys.just_pressed(KeyCode::Tab) {
        sim.multiplier = if sim.multiplier < 1.5 {
            2.0
        } else if sim.multiplier < 3.0 {
            4.0
        } else {
            1.0
        };
    }

    let build_keys = [
        (KeyCode::Digit1, BuildingKind::Warehouse),
        (KeyCode::Digit2, BuildingKind::Smelter),
        (KeyCode::Digit3, BuildingKind::Factory),
        (KeyCode::Digit4, BuildingKind::PowerPlant),
        (KeyCode::Digit5, BuildingKind::RechargeStation),
        (KeyCode::Digit6, BuildingKind::RepairStation),
        (KeyCode::Digit7, BuildingKind::AmmoDepot),
        (KeyCode::Digit8, BuildingKind::ParkingStation),
        (KeyCode::Digit9, BuildingKind::RecyclingPlant),
        (KeyCode::Digit0, BuildingKind::Trench),
        (KeyCode::Minus, BuildingKind::SupplyCache),
    ];
    for (kc, kind) in build_keys {
        if keys.just_pressed(kc) {
            control.placing = Some(kind);
            control.trench_start = None;
            control.assigning_transport = None;
            control.assigning_miner = None;
        }
    }
}

fn handle_world_mouse_input(
    mut commands: Commands,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    cfg: Res<GameConfig>,
    assets: Res<VisualAssets>,
    fog: Res<FogOfWar>,
    mut control: ResMut<PlayerControl>,
    mut queue_counter: ResMut<BuildQueueCounter>,
    mut hubs_q: Query<(Entity, &Faction, &Transform, &BodyRadius, &mut HubState), With<Drone>>,
    bldgs_q: Query<(Entity, &Faction, &Building, &Transform, &BodyRadius)>,
    sites_q: Query<(Entity, &Faction, &ConstructionSite, &Transform, &BodyRadius)>,
    mut drones_q: Query<
        (Entity, &Faction, &Drone, &Transform, &BodyRadius, Option<&mut WorkerTask>),
        (With<Drone>, Without<HubState>),
    >,
    ores_q: Query<(Entity, &Transform, &BodyRadius), With<OreDeposit>>,
    scraps_q: Query<(Entity, &Transform, &BodyRadius), With<ScrapHeap>>,
) {
    if control.pointer_over_ui {
        return;
    }
    let Some(wpos) = control.cursor_world else {
        return;
    };

    // Interactive Trench drawing controls:
    // - Left-click once: start trench at snapped grid cell
    // - Move cursor: extends trench live from start to cursor
    // - Left-click again: finalize trench shape (spawning sites for each valid segment)
    // - Right-click in between: cancel active trench (or exit trench placement)
    if control.placing == Some(BuildingKind::Trench) {
        let snapped = snap_to_build_grid(wpos, &cfg);
        if mouse.just_pressed(MouseButton::Right) {
            if control.trench_start.is_some() {
                control.trench_start = None;
            } else {
                control.placing = None;
            }
            return;
        }
        if mouse.just_pressed(MouseButton::Left) {
            if let Some(start) = control.trench_start.take() {
                let solid_obstacles: Vec<(Vec2, f32)> = ores_q
                    .iter()
                    .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
                    .chain(
                        scraps_q
                            .iter()
                            .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.scrap_heap_radius)),
                    )
                    .chain(bldgs_q.iter().filter_map(|(_, _, b, tf, br)| {
                        if b.kind != BuildingKind::Trench {
                            Some((tf.translation.truncate(), br.0))
                        } else {
                            None
                        }
                    }))
                    .chain(sites_q.iter().filter_map(|(_, _, s, tf, br)| {
                        if s.kind != BuildingKind::Trench {
                            Some((tf.translation.truncate(), br.0))
                        } else {
                            None
                        }
                    }))
                    .chain(hubs_q.iter().filter_map(|(_, _, tf, br, hs)| {
                        if hs.mode == HubMode::Building {
                            Some((tf.translation.truncate(), br.0))
                        } else {
                            None
                        }
                    }))
                    .collect();

                let mut existing_trenches: Vec<Vec2> = bldgs_q
                    .iter()
                    .filter_map(|(_, _, b, tf, _)| {
                        if b.kind == BuildingKind::Trench {
                            Some(tf.translation.truncate())
                        } else {
                            None
                        }
                    })
                    .chain(sites_q.iter().filter_map(|(_, _, s, tf, _)| {
                        if s.kind == BuildingKind::Trench {
                            Some(tf.translation.truncate())
                        } else {
                            None
                        }
                    }))
                    .collect();

                let cells = compute_trench_line(start, snapped, &cfg);
                for (cpos, rot) in cells {
                    if !is_trench_cell_blocked(
                        cpos,
                        &cfg,
                        solid_obstacles.iter().copied(),
                        existing_trenches.iter().copied(),
                    ) {
                        spawn_construction_site_with_rotation(
                            &mut commands,
                            &cfg,
                            &assets,
                            &mut queue_counter,
                            Faction::Blue,
                            BuildingKind::Trench,
                            cpos,
                            rot,
                        );
                        existing_trenches.push(cpos);
                    }
                }
                let keep_placing =
                    keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
                if !keep_placing {
                    control.placing = None;
                }
            } else {
                control.trench_start = Some(snapped);
            }
            return;
        }
        return;
    }

    // Right click: cancel non-trench placement/assignment OR move selected Blue Hub (vehicle mode)
    if mouse.just_pressed(MouseButton::Right) {
        if control.placing.is_some()
            || control.assigning_transport.is_some()
            || control.assigning_miner.is_some()
        {
            control.placing = None;
            control.trench_start = None;
            control.assigning_transport = None;
            control.assigning_miner = None;
            return;
        }
        if let Some(sel) = control.selected {
            if let Ok((_, faction, _, _, mut hub)) = hubs_q.get_mut(sel) {
                if *faction == Faction::Blue && hub.mode == HubMode::Vehicle {
                    hub.move_target = Some(wpos);
                }
            }
        }
        return;
    }

    // Left click: assign transport, place grid-snapped structure, OR select Blue entity
    if mouse.just_pressed(MouseButton::Left) {
        if let Some(transport_e) = control.assigning_transport {
            // Find clicked Blue building, queued construction site, or deployed Blue Hub
            let mut best_target: Option<(Entity, f32)> = None;
            for (e, f, b, tf, br) in bldgs_q.iter() {
                if *f == Faction::Blue {
                    let bpos = tf.translation.truncate();
                    let d = if b.kind == BuildingKind::Trench {
                        bpos.distance(wpos) - br.0
                    } else {
                        box_signed_distance(wpos, bpos, b.kind.half_extents(&cfg))
                    };
                    if d <= 12.0 && best_target.is_none_or(|best| d < best.1) {
                        best_target = Some((e, d));
                    }
                }
            }
            for (e, f, site, tf, br) in sites_q.iter() {
                if *f == Faction::Blue {
                    let spos = tf.translation.truncate();
                    let d = if site.kind == BuildingKind::Trench {
                        spos.distance(wpos) - br.0
                    } else {
                        box_signed_distance(wpos, spos, site.kind.half_extents(&cfg))
                    };
                    if d <= 12.0 && best_target.is_none_or(|best| d < best.1) {
                        best_target = Some((e, d));
                    }
                }
            }
            for (e, f, tf, br, hs) in hubs_q.iter() {
                if *f == Faction::Blue && hs.mode == HubMode::Building {
                    let d = tf.translation.truncate().distance(wpos) - br.0;
                    if d <= 12.0 && best_target.is_none_or(|best| d < best.1) {
                        best_target = Some((e, d));
                    }
                }
            }
            if let Some((target_bldg, _)) = best_target {
                if drones_q.get(transport_e).is_ok() {
                    commands.entity(transport_e).try_insert(TransportAssignment {
                        building: target_bldg,
                        focus: TransportFocus::Both,
                    });
                    control.selected = Some(transport_e);
                }
                control.assigning_transport = None;
            }
            return;
        }

        if let Some(miner_e) = control.assigning_miner {
            let is_harvester = drones_q
                .get(miner_e)
                .is_ok_and(|(_, _, d, ..)| d.kind == DroneKind::Harvester);
            let mut best_node: Option<(Entity, f32)> = None;
            for (e, tf, br) in ores_q.iter() {
                let opos = tf.translation.truncate();
                if fog.is_revealed(Faction::Blue, opos) {
                    let d = opos.distance(wpos);
                    if d <= br.0 + 14.0 && best_node.is_none_or(|b| d < b.1) {
                        best_node = Some((e, d));
                    }
                }
            }
            if is_harvester {
                for (e, tf, br) in scraps_q.iter() {
                    let spos = tf.translation.truncate();
                    if fog.is_revealed(Faction::Blue, spos) {
                        let d = spos.distance(wpos);
                        if d <= br.0 + 14.0 && best_node.is_none_or(|b| d < b.1) {
                            best_node = Some((e, d));
                        }
                    }
                }
            }
            if let Some((target_node, _)) = best_node {
                if let Ok((_, _, _, _, _, Some(mut wt))) = drones_q.get_mut(miner_e) {
                    commands.entity(miner_e).try_insert(MinerAssignment {
                        ore_deposit: target_node,
                    });
                    if matches!(
                        wt.state,
                        WorkerBehavior::Mining(_) | WorkerBehavior::HarvestingScrap(_)
                    ) {
                        wt.state = WorkerBehavior::Idle;
                    }
                    control.selected = Some(miner_e);
                }
                control.assigning_miner = None;
            }
            return;
        }

        if let Some(kind) = control.placing {
            let snapped = snap_building_to_grid(wpos, kind, &cfg);
            let half = kind.half_extents(&cfg);
            let circle_obstacles = ores_q
                .iter()
                .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
                .chain(
                    scraps_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.scrap_heap_radius)),
                )
                .chain(hubs_q.iter().filter_map(|(_, _, tf, br, hs)| {
                    if hs.mode == HubMode::Building {
                        Some((tf.translation.truncate(), br.0))
                    } else {
                        None
                    }
                }));
            let box_obstacles = bldgs_q
                .iter()
                .map(|(_, _, b, tf, _)| (tf.translation.truncate(), b.kind.half_extents(&cfg)))
                .chain(
                    sites_q
                        .iter()
                        .map(|(_, _, s, tf, _)| (tf.translation.truncate(), s.kind.half_extents(&cfg))),
                );
            let blocked = overlaps_box_footprint(snapped, half, circle_obstacles, box_obstacles);
            if blocked {
                return;
            }
            spawn_construction_site(
                &mut commands,
                &cfg,
                &assets,
                &mut queue_counter,
                Faction::Blue,
                kind,
                snapped,
            );
            let keep_placing = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
            if !keep_placing {
                control.placing = None;
            }
            return;
        }

        // Find nearest clickable Blue entity under cursor
        let mut best: Option<(Entity, f32)> = None;
        for (e, f, b, tf, _) in bldgs_q.iter() {
            if *f == Faction::Blue {
                let pos = tf.translation.truncate();
                let half = b.kind.half_extents(&cfg);
                if box_signed_distance(wpos, pos, half) <= 8.0 {
                    let d = pos.distance(wpos);
                    if best.is_none_or(|b| d < b.1) {
                        best = Some((e, d));
                    }
                }
            }
        }
        for (e, f, s, tf, _) in sites_q.iter() {
            if *f == Faction::Blue {
                let pos = tf.translation.truncate();
                let half = s.kind.half_extents(&cfg);
                if box_signed_distance(wpos, pos, half) <= 8.0 {
                    let d = pos.distance(wpos);
                    if best.is_none_or(|b| d < b.1) {
                        best = Some((e, d));
                    }
                }
            }
        }
        let mut consider = |e: Entity, pos: Vec2, r: f32| {
            let d = pos.distance(wpos);
            if d <= r + 10.0 && best.is_none_or(|b| d < b.1) {
                best = Some((e, d));
            }
        };

        for (e, f, tf, br, _) in hubs_q.iter() {
            if *f == Faction::Blue {
                consider(e, tf.translation.truncate(), br.0);
            }
        }
        for (e, f, _, tf, br, _) in drones_q.iter() {
            if *f == Faction::Blue {
                consider(e, tf.translation.truncate(), br.0);
            }
        }
        for (e, tf, br) in ores_q.iter() {
            let pos = tf.translation.truncate();
            if fog.is_revealed(Faction::Blue, pos) {
                consider(e, pos, br.0);
            }
        }
        for (e, tf, br) in scraps_q.iter() {
            let pos = tf.translation.truncate();
            if fog.is_revealed(Faction::Blue, pos) {
                consider(e, pos, br.0);
            }
        }

        control.selected = best.map(|(e, _)| e);
    }
}

#[derive(SystemParam)]
struct UiWorldState<'w> {
    cfg: Res<'w, GameConfig>,
    control: ResMut<'w, PlayerControl>,
    sim: ResMut<'w, SimSpeed>,
    fog: ResMut<'w, FogOfWar>,
    territory: ResMut<'w, TerritoryState>,
    restart: ResMut<'w, MatchRestartRequest>,
    tracker: ResMut<'w, SelectionUiTracker>,
}

#[derive(SystemParam)]
struct UiEntityQueries<'w, 's> {
    hubs_q: Query<'w, 's, (Entity, &'static Transform, &'static BodyRadius, &'static mut HubState)>,
    ores_q: Query<'w, 's, &'static Transform, With<OreDeposit>>,
    scraps_q: Query<'w, 's, &'static Transform, With<ScrapHeap>>,
    factory_q: Query<'w, 's, &'static mut FactoryState>,
    inv_q: Query<'w, 's, &'static mut Inventory>,
    park_q: Query<'w, 's, &'static mut ParkingStationState>,
    combat_q: Query<'w, 's, &'static mut CombatUnit>,
    paused_q: Query<'w, 's, &'static mut ProductionPaused>,
    assign_q: Query<'w, 's, &'static mut TransportAssignment>,
    worker_q: Query<'w, 's, &'static mut WorkerTask>,
    sites_q: Query<'w, 's, (&'static Transform, &'static BodyRadius, &'static ConstructionSite)>,
    bldgs_q: Query<'w, 's, (&'static Transform, &'static BodyRadius, &'static Building)>,
}

fn process_pending_ui_actions(
    mut commands: Commands,
    mut pending: ResMut<PendingUiActions>,
    mut state: UiWorldState,
    mut queries: UiEntityQueries,
) {
    if pending.queue.is_empty() {
        return;
    }
    let actions: Vec<UiAction> = pending.queue.drain(..).collect();

    for action in actions {
        state.tracker.last_signature = u64::MAX; // force selection panel refresh
        match action {
            UiAction::SelectBuild(kind) => {
                state.control.assigning_transport = None;
                state.control.assigning_miner = None;
                state.control.trench_start = None;
                state.control.placing = Some(kind);
            }
            UiAction::CancelPlacement => {
                state.control.placing = None;
                state.control.trench_start = None;
                state.control.assigning_transport = None;
                state.control.assigning_miner = None;
            }
            UiAction::TogglePause => {
                state.sim.paused = !state.sim.paused;
            }
            UiAction::CycleSpeed => {
                state.sim.multiplier = if state.sim.multiplier < 1.5 {
                    2.0
                } else if state.sim.multiplier < 3.0 {
                    4.0
                } else {
                    1.0
                };
            }
            UiAction::ToggleFogDebug => {
                state.fog.debug_reveal_all = !state.fog.debug_reveal_all;
                state.fog.timer = 999.0;
            }
            UiAction::RestartMatch => {
                state.restart.requested = true;
                state.restart.reload_config_from_disk = true;
            }
            UiAction::DeployHub => {
                if let Some(sel) = state.control.selected {
                    let other_hubs: Vec<(Vec2, f32)> = queries
                        .hubs_q
                        .iter()
                        .filter(|(e, _, _, hs)| *e != sel && hs.mode == HubMode::Building)
                        .map(|(_, tf, br, _)| (tf.translation.truncate(), br.0))
                        .collect();
                    if let Ok((_, htf, _, mut hub)) = queries.hubs_q.get_mut(sel) {
                        let obstacles = queries
                            .ores_q
                            .iter()
                            .map(|tf| (tf.translation.truncate(), state.cfg.map.ore_deposit_radius))
                            .chain(
                                queries
                                    .scraps_q
                                    .iter()
                                    .map(|tf| (tf.translation.truncate(), state.cfg.map.scrap_heap_radius)),
                            )
                            .chain(
                                queries
                                    .bldgs_q
                                    .iter()
                                    .map(|(tf, br, _)| (tf.translation.truncate(), br.0)),
                            )
                            .chain(
                                queries
                                    .sites_q
                                    .iter()
                                    .map(|(tf, br, _)| (tf.translation.truncate(), br.0)),
                            )
                            .chain(other_hubs);
                        let blocked = overlaps_any_obstacle(
                            htf.translation.truncate(),
                            state.cfg.drones.hub.body_radius,
                            obstacles,
                        );
                        if !blocked {
                            hub.mode = HubMode::Building;
                            hub.move_target = None;
                        }
                    }
                }
            }
            UiAction::QueueHubDrone(kind) => {
                if let Some(sel) = state.control.selected {
                    if let Ok((_, _, _, mut hub)) = queries.hubs_q.get_mut(sel) {
                        hub.build_queue.push_back(kind);
                    }
                }
            }
            UiAction::CancelHubLast => {
                if let Some(sel) = state.control.selected {
                    if let Ok((_, _, _, mut hub)) = queries.hubs_q.get_mut(sel) {
                        hub.build_queue.pop_back();
                        if hub.build_queue.is_empty() {
                            hub.production_progress = 0.0;
                        }
                    }
                }
            }
            UiAction::ClearHubQueue => {
                if let Some(sel) = state.control.selected {
                    if let Ok((_, _, _, mut hub)) = queries.hubs_q.get_mut(sel) {
                        hub.build_queue.clear();
                        hub.production_progress = 0.0;
                    }
                }
            }
            UiAction::SetPerimeterFormation(formation) => {
                state.territory.blue_front.formation = formation;
                if formation == PerimeterFormation::Envelop {
                    // Clear so `update_territory_and_frontline` initializes the shallow curve
                    // sized to Blue's actual armed Light Combat count on the next tick.
                    state.territory.blue_front.envelop_nodes.clear();
                }
            }
            UiAction::SetFactoryRecipe(opt) => {
                if let Some(sel) = state.control.selected {
                    if let Ok(mut fac) = queries.factory_q.get_mut(sel) {
                        fac.selected = opt;
                    }
                }
            }
            UiAction::ToggleBuildingPause => {
                if let Some(sel) = state.control.selected {
                    if let Ok(mut p) = queries.paused_q.get_mut(sel) {
                        p.0 = !p.0;
                    }
                }
            }
            UiAction::ToggleWarehouseFilter(res) => {
                if let Some(sel) = state.control.selected {
                    if let Ok(mut inv) = queries.inv_q.get_mut(sel) {
                        inv.toggle_filter(res, &ResourceKind::ALL);
                    }
                }
            }
            UiAction::ToggleAmmoDepotFilter(ak) => {
                if let Some(sel) = state.control.selected {
                    if let Ok(mut inv) = queries.inv_q.get_mut(sel) {
                        inv.toggle_filter(ak, &ResourceKind::AMMO_TYPES);
                    }
                }
            }
            UiAction::ToggleSupplyCacheFilter(rk) => {
                if let Some(sel) = state.control.selected {
                    if let Ok(mut inv) = queries.inv_q.get_mut(sel) {
                        inv.toggle_filter(rk, &ResourceKind::SUPPLY_CACHE_TYPES);
                    }
                }
            }
            UiAction::ToggleParkingFilter(dk) => {
                if let Some(sel) = state.control.selected {
                    if let Ok(mut park) = queries.park_q.get_mut(sel) {
                        park.toggle_allowed(dk);
                    }
                }
            }
            UiAction::ToggleSupplyDroneFilter(rk) => {
                if let Some(sel) = state.control.selected {
                    if let Ok(mut inv) = queries.inv_q.get_mut(sel) {
                        inv.toggle_filter(rk, &ResourceKind::ACTIVE_SUPPLY_TYPES);
                    }
                }
            }
            UiAction::ToggleArtilleryContinuous => {
                if let Some(sel) = state.control.selected {
                    if let Ok(mut c) = queries.combat_q.get_mut(sel) {
                        c.continuous_fire = !c.continuous_fire;
                    }
                }
            }
            UiAction::StartAssignTransport => {
                if let Some(sel) = state.control.selected {
                    state.control.placing = None;
                    state.control.assigning_miner = None;
                    state.control.assigning_transport = Some(sel);
                }
            }
            UiAction::SetTransportFocus(focus) => {
                if let Some(sel) = state.control.selected {
                    if let Ok(mut a) = queries.assign_q.get_mut(sel) {
                        a.focus = focus;
                    }
                    if let Ok(mut wt) = queries.worker_q.get_mut(sel) {
                        if matches!(
                            wt.state,
                            WorkerBehavior::TransportPickup { .. }
                                | WorkerBehavior::TransportDeliver { .. }
                        ) {
                            wt.state = WorkerBehavior::Idle;
                        }
                    }
                }
            }
            UiAction::ClearTransportAssignment => {
                if let Some(sel) = state.control.selected {
                    if queries.worker_q.get(sel).is_ok() {
                        commands.entity(sel).try_remove::<TransportAssignment>();
                    }
                    state.control.assigning_transport = None;
                }
            }
            UiAction::StartAssignMiner => {
                if let Some(sel) = state.control.selected {
                    state.control.placing = None;
                    state.control.assigning_transport = None;
                    state.control.assigning_miner = Some(sel);
                }
            }
            UiAction::ClearMinerAssignment => {
                if let Some(sel) = state.control.selected {
                    if queries.worker_q.get(sel).is_ok() {
                        commands.entity(sel).try_remove::<MinerAssignment>();
                    }
                    state.control.assigning_miner = None;
                }
            }
            UiAction::QueueDemolition => {
                if let Some(sel) = state.control.selected {
                    if queries.bldgs_q.get(sel).is_ok() {
                        commands.entity(sel).try_insert(DemolitionOrder {
                            progress: 0.0,
                            duration: state.cfg.health.demolition_time,
                        });
                    }
                }
            }
            UiAction::CancelConstruction => {
                if let Some(sel) = state.control.selected {
                    if queries.sites_q.get(sel).is_ok() {
                        commands.entity(sel).try_despawn();
                        state.control.selected = None;
                    }
                }
            }
        }
    }
}

#[derive(SystemParam)]
struct RestartResources<'w> {
    restart: ResMut<'w, MatchRestartRequest>,
    cfg: ResMut<'w, GameConfig>,
    assets: Res<'w, VisualAssets>,
    control: ResMut<'w, PlayerControl>,
    sim: ResMut<'w, SimSpeed>,
    fog: ResMut<'w, FogOfWar>,
    territory: ResMut<'w, TerritoryState>,
    nav: ResMut<'w, NavGrid>,
    power: ResMut<'w, PowerSummary>,
    ai: ResMut<'w, EnemyAiState>,
    outcome: ResMut<'w, MatchOutcome>,
    queue_counter: ResMut<'w, BuildQueueCounter>,
    tracker: ResMut<'w, SelectionUiTracker>,
    meshes: ResMut<'w, Assets<Mesh>>,
    materials: ResMut<'w, Assets<ColorMaterial>>,
    images: ResMut<'w, Assets<Image>>,
}

fn handle_match_restart(
    mut commands: Commands,
    mut res: RestartResources,
    mut clock: ResMut<MatchClock>,
    match_entities_q: Query<Entity, With<MatchEntity>>,
    mut fog_overlay_q: Query<&mut Sprite, With<FogOverlay>>,
    mut ground_q: Query<(&mut Mesh2d, &mut MeshMaterial2d<ColorMaterial>), With<MapGround>>,
    mut cam_q: Query<(&mut Transform, &mut CameraZoomTarget, &mut Projection), With<Camera2d>>,
    mut build_labels_q: Query<(&BuildToolbarLabel, &mut Text)>,
) {
    if !res.restart.requested {
        return;
    }
    let reload_disk = res.restart.reload_config_from_disk;
    res.restart.requested = false;
    res.restart.reload_config_from_disk = false;

    if reload_disk {
        match GameConfig::try_load_from_disk() {
            Ok(reloaded) => {
                *res.cfg = reloaded;
            }
            Err(err) => {
                warn!("Failed to reload config.toml on restart (keeping current config): {err}");
            }
        }
    }

    for e in match_entities_q.iter() {
        commands.entity(e).try_despawn();
    }

    res.control.selected = None;
    res.control.placing = None;
    res.control.trench_start = None;
    res.control.assigning_transport = None;
    res.control.assigning_miner = None;
    res.tracker.last_signature = u64::MAX;

    // Rebuild all world-size-dependent grids & overlays from the active GameConfig
    let new_fog_img = res.fog.rebuild(&res.cfg, &mut res.images);
    for mut sprite in fog_overlay_q.iter_mut() {
        sprite.image = new_fog_img.clone();
        sprite.custom_size = Some(Vec2::new(res.cfg.map.width, res.cfg.map.height));
    }
    res.territory.rebuild(&res.cfg);
    *res.nav = NavGrid::new(&res.cfg);

    // Resize & recolor ground plane
    let [r, g, b] = res.cfg.map.ground_color;
    for (mut mesh, mut mat) in ground_q.iter_mut() {
        mesh.0 = res
            .meshes
            .add(Rectangle::new(res.cfg.map.width, res.cfg.map.height));
        mat.0 = res.materials.add(Color::srgb(r, g, b));
    }

    // Re-center camera on Blue's starting Hub with configured initial zoom
    let start_x = effective_start_x_offset(&res.cfg);
    for (mut tf, mut zoom_target, mut proj) in cam_q.iter_mut() {
        tf.translation.x = -start_x + 120.0;
        tf.translation.y = 0.0;
        zoom_target.target_scale = res.cfg.camera.initial_zoom;
        if let Projection::Orthographic(ref mut ortho) = *proj {
            ortho.scale = res.cfg.camera.initial_zoom;
        }
    }

    // Refresh build toolbar button cost labels in case costs changed in config.toml
    for (lbl, mut text) in build_labels_q.iter_mut() {
        let cost = lbl.kind.stats(&res.cfg).metal_cost as i32;
        **text = format!("[{}] {} ({}m)", lbl.hotkey, lbl.kind.short_tag(), cost);
    }

    *res.power = PowerSummary::default();
    *res.ai = EnemyAiState::default();
    res.queue_counter.next_order = 0;
    *res.outcome = MatchOutcome::Playing;
    res.sim.paused = false;
    clock.elapsed_secs = 0.0;

    spawn_initial_match_entities(&mut commands, &res.cfg, &res.assets);
}

fn update_top_hud_text(
    time: Res<Time>,
    sim: Res<SimSpeed>,
    outcome: Res<MatchOutcome>,
    mut clock: ResMut<MatchClock>,
    fog: Res<FogOfWar>,
    power: Res<PowerSummary>,
    control: Res<PlayerControl>,
    diagnostics: Option<Res<DiagnosticsStore>>,
    mut text_q: Query<&mut Text, With<TopHudText>>,
    inv_q: Query<(&Faction, &Inventory)>,
    drones_q: Query<(&Faction, &Drone, &Health)>,
) {
    if !sim.paused && *outcome == MatchOutcome::Playing {
        clock.elapsed_secs += (time.delta_secs() * sim.multiplier) as f64;
    }

    let Ok(mut text) = text_q.single_mut() else {
        return;
    };

    let mut ore = 0.0;
    let mut scrap = 0.0;
    let mut metal = 0.0;
    let mut plates = 0.0;
    let mut batteries = 0.0;
    let mut l_ammo = 0.0;
    let mut l_shell = 0.0;
    let mut e_shell = 0.0;
    for (f, inv) in inv_q.iter() {
        if *f == Faction::Blue {
            ore += inv.amount(ResourceKind::Ore);
            scrap += inv.amount(ResourceKind::Scrap);
            metal += inv.amount(ResourceKind::Metal);
            plates += inv.amount(ResourceKind::ArmorPlate);
            batteries += inv.amount(ResourceKind::BatteryPack);
            l_ammo += inv.amount(ResourceKind::LightAmmo);
            l_shell += inv.amount(ResourceKind::LightShell);
            e_shell += inv.amount(ResourceKind::ExplodingShell);
        }
    }

    let mut workers = 0usize;
    let mut lights = 0usize;
    let mut heavies = 0usize;
    let mut artys = 0usize;
    for (f, d, h) in drones_q.iter() {
        if *f == Faction::Blue && !h.is_destroyed() {
            match d.kind {
                DroneKind::LightCombat => lights += 1,
                DroneKind::HeavyCombat => heavies += 1,
                DroneKind::Artillery => artys += 1,
                DroneKind::Hub => {}
                _ => workers += 1,
            }
        }
    }

    let mode_tag = if sim.paused {
        "PAUSED".to_string()
    } else {
        format!("{:.0}x", sim.multiplier)
    };
    let fog_tag = if fog.debug_reveal_all { "LIFTED" } else { "ON" };
    let place_tag = if control.assigning_transport.is_some() {
        " | ASSIGN TRANSPORT: Click a friendly building (Esc/RMB cancel)".to_string()
    } else if control.assigning_miner.is_some() {
        " | ASSIGN GATHERER: Click a revealed Resource Node (Esc/RMB cancel)".to_string()
    } else if control.placing == Some(BuildingKind::Trench) {
        if control.trench_start.is_some() {
            " | TRENCH: Move to extend, LMB finalize, RMB cancel".to_string()
        } else {
            " | TRENCH: LMB start, RMB/Esc cancel".to_string()
        }
    } else {
        control
            .placing
            .map(|k| format!(" | PLACING: {} (Grid)", k.label()))
            .unwrap_or_default()
    };

    let fps = diagnostics
        .as_deref()
        .and_then(|d| d.get(&FrameTimeDiagnosticsPlugin::FPS))
        .and_then(|d| d.smoothed())
        .unwrap_or(0.0);

    let time_tag = clock.formatted();

    text.0 = format!(
        "BLUE | Metal: {:.0}  Bat: {:.0}  Plates: {:.0}  Scrap: {:.0}  Ore: {:.0}  Ammo(L/LS/ES): {:.0}/{:.0}/{:.0} | Power: {:.0}/{:.0} | Drones W:{} L:{} H:{} A:{} | {} | FoW: {} | FPS: {:.0} | Time: {}{}",
        metal,
        batteries,
        plates,
        scrap,
        ore,
        l_ammo,
        l_shell,
        e_shell,
        power.blue_supply,
        power.blue_demand,
        workers,
        lights,
        heavies,
        artys,
        mode_tag,
        fog_tag,
        fps,
        time_tag,
        place_tag,
    );
}

fn sync_selection_panel(
    mut commands: Commands,
    time: Res<Time>,
    cfg: Res<GameConfig>,
    control: Res<PlayerControl>,
    territory: Res<TerritoryState>,
    mut tracker: ResMut<SelectionUiTracker>,
    mut header_q: Query<&mut Text, (With<SelectionHeaderText>, Without<SelectionBodyText>)>,
    mut body_q: Query<&mut Text, (With<SelectionBodyText>, Without<SelectionHeaderText>)>,
    actions_root_q: Query<(Entity, Option<&Children>), With<SelectionActionsRoot>>,
    hub_q: Query<
        (
            Entity,
            &Transform,
            &BodyRadius,
            &Health,
            &Power,
            &Inventory,
            &HubState,
            &ProductionPaused,
        ),
        With<Drone>,
    >,
    ores_q: Query<(&Transform, &OreDeposit)>,
    scraps_q: Query<(&Transform, &ScrapHeap)>,
    bldg_q: Query<(
        &Transform,
        &BodyRadius,
        &Building,
        &Health,
        &PowerStatus,
        &Inventory,
        Option<&FactoryState>,
        Option<&ParkingStationState>,
        Option<&DemolitionOrder>,
        Option<&TrenchState>,
        Option<&ProductionPaused>,
    )>,
    site_q: Query<(&Transform, &BodyRadius, &ConstructionSite)>,
    drone_q: Query<
        (
            &Drone,
            &Health,
            &Power,
            &Inventory,
            Option<&CombatUnit>,
            Option<&WorkerTask>,
            Option<&TransportAssignment>,
            Option<&MinerAssignment>,
        ),
        Without<HubState>,
    >,
) {
    let Ok(mut header) = header_q.single_mut() else {
        return;
    };
    let Ok(mut body) = body_q.single_mut() else {
        return;
    };
    let Ok((actions_root, children)) = actions_root_q.single() else {
        return;
    };

    tracker.refresh_timer += time.delta_secs();
    let sel = control.selected;

    let hub_deploy_blocked = |sel_e: Entity, hpos: Vec2| -> bool {
        let obstacles = ores_q
            .iter()
            .map(|(tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
            .chain(
                scraps_q
                    .iter()
                    .map(|(tf, _)| (tf.translation.truncate(), cfg.map.scrap_heap_radius)),
            )
            .chain(
                bldg_q
                    .iter()
                    .map(|(tf, br, _, _, _, _, _, _, _, _, _)| (tf.translation.truncate(), br.0)),
            )
            .chain(
                site_q
                    .iter()
                    .map(|(tf, br, _)| (tf.translation.truncate(), br.0)),
            )
            .chain(hub_q.iter().filter_map(|(he, tf, br, _, _, _, hs, _)| {
                if he != sel_e && hs.mode == HubMode::Building {
                    Some((tf.translation.truncate(), br.0))
                } else {
                    None
                }
            }));
        overlaps_any_obstacle(hpos, cfg.drones.hub.body_radius, obstacles)
    };

    let sig: u64 = match sel {
        None => 0,
        Some(e) => {
            if let Ok((_, htf, _, _, _, _, hs, hp)) = hub_q.get(e) {
                let blocked = hs.mode == HubMode::Vehicle
                    && hub_deploy_blocked(e, htf.translation.truncate());
                100 + (hs.mode as u64) * 10
                    + (hs.build_queue.len() as u64) * 3
                    + (blocked as u64) * 997
                    + (hp.0 as u64) * 4099
                    + (territory.blue_front.formation as u64) * 8191
            } else if let Ok((_, _, b, _, _, inv, fac, park, demo, _, bp)) = bldg_q.get(e) {
                let mut s = 1000 + b.kind as u64;
                if let Some(f) = fac {
                    let recipe_code: u64 = match f.selected {
                        None => 0,
                        Some(FactoryRecipe::Drone(dk)) => 100 + dk as u64,
                        Some(FactoryRecipe::Ammo(rk)) => 200 + rk as u64,
                        Some(FactoryRecipe::ArmorPlate) => 300,
                    };
                    s = s.wrapping_mul(31) ^ recipe_code;
                }
                if let Some(p) = park {
                    let mask = DroneKind::WORKER_TYPES
                        .iter()
                        .enumerate()
                        .fold(0u64, |acc, (i, k)| acc | ((p.accepts(*k) as u64) << i));
                    s = s.wrapping_mul(31) ^ mask;
                }
                if matches!(
                    b.kind,
                    BuildingKind::Warehouse | BuildingKind::AmmoDepot | BuildingKind::SupplyCache
                ) {
                    let mask = ResourceKind::ALL
                        .iter()
                        .enumerate()
                        .fold(0u64, |acc, (i, r)| acc | ((inv.accepts(*r) as u64) << i));
                    s = s.wrapping_mul(31) ^ mask;
                }
                if demo.is_some() {
                    s ^= 0xDEAD;
                }
                if bp.is_some_and(|p| p.0) {
                    s ^= 0xBEEF;
                }
                s
            } else if site_q.get(e).is_ok() {
                2000
            } else if let Ok((d, _, _, inv, c, _, assign, miner_assign)) = drone_q.get(e) {
                let mut s = 3000 + d.kind as u64;
                if d.kind == DroneKind::Supply {
                    let mask = ResourceKind::ACTIVE_SUPPLY_TYPES
                        .iter()
                        .enumerate()
                        .fold(0u64, |acc, (i, r)| acc | ((inv.accepts(*r) as u64) << i));
                    s = s.wrapping_mul(31) ^ mask;
                }
                if let Some(cu) = c {
                    s = s.wrapping_mul(31) ^ (cu.continuous_fire as u64);
                }
                if let Some(a) = assign {
                    s = s.wrapping_mul(31) ^ (a.building.to_bits() ^ ((a.focus as u64) << 40));
                }
                if let Some(ma) = miner_assign {
                    s = s.wrapping_mul(31) ^ ma.ore_deposit.to_bits();
                }
                if control.assigning_transport == Some(e) {
                    s ^= 0xCAFE;
                }
                if control.assigning_miner == Some(e) {
                    s ^= 0xF00D;
                }
                s
            } else if ores_q.get(e).is_ok() {
                4000
            } else {
                0
            }
        }
    };

    let needs_button_rebuild = tracker.last_selected != sel || tracker.last_signature != sig;
    if !needs_button_rebuild && tracker.refresh_timer < 0.15 {
        return;
    }
    tracker.refresh_timer = 0.0;

    if needs_button_rebuild {
        tracker.last_selected = sel;
        tracker.last_signature = sig;
        if let Some(kids) = children {
            for kid in kids.iter() {
                commands.entity(kid).try_despawn();
            }
        }
    }

    let Some(entity) = sel else {
        if let Some(kind) = control.placing {
            header.0 = format!("Placing: {}", kind.label());
            if kind == BuildingKind::Trench {
                if let (Some(start), Some(cur)) = (control.trench_start, control.cursor_world) {
                    let cells = compute_trench_line(start, cur, &cfg);
                    let cost = cells.len() as f32 * cfg.buildings.trench.metal_cost;
                    body.0 = format!(
                        "Extending trench: {} segments ({:.0}m total)\nMove cursor to extend.\nLeft-click to finalize | Right-click to cancel.",
                        cells.len(),
                        cost
                    );
                } else {
                    body.0 = "Left-click to start trench on grid.\nMove cursor to extend, then left-click to finalize.\nRight-click or Esc to cancel.".into();
                }
            } else {
                body.0 = format!(
                    "Cost: {:.0} Metal (grid-snapped)\nLeft-click to place (Shift: multi).\nRight-click or Esc to cancel.",
                    kind.stats(&cfg).metal_cost
                );
            }
        } else {
            header.0 = "No Selection".into();
            body.0 = "Click Blue Hub, building, Supply Drone, or Artillery.\nRight-click to move Hub (Vehicle mode).\nKeys 1-9, -: Structures | Key 0: Trench (Left-click draw).".into();
        }
        return;
    };

    // Hub Drone
    if let Ok((_, htf, _, health, power, inv, hub, hub_paused)) = hub_q.get(entity) {
        let deploy_blocked = hub.mode == HubMode::Vehicle
            && hub_deploy_blocked(entity, htf.translation.truncate());
        let mode_str = match hub.mode {
            HubMode::Vehicle => "Vehicle Mode",
            HubMode::Building => {
                if hub_paused.0 {
                    "Building Mode - PAUSED"
                } else {
                    "Building Mode"
                }
            }
        };
        header.0 = format!("Hub Drone ({})", mode_str);
        let mut lines = format!(
            "HP: {:.0}/{:.0} ({})\nPower: {:.0}/{:.0}\nMetal: {:.0} | Light Ammo: {:.0}\nStorage: {:.0}/{:.0}",
            health.current,
            health.max,
            health.tier(&cfg.health).label(),
            power.current,
            power.max,
            inv.amount(ResourceKind::Metal),
            inv.amount(ResourceKind::LightAmmo),
            inv.total(),
            inv.capacity,
        );
        if deploy_blocked {
            lines.push_str("\nCannot deploy: Area obstructed");
        }
        if hub.mode == HubMode::Building {
            lines.push_str(&format!(
                "\nFormation: {}",
                territory.blue_front.formation.label()
            ));
            if let Some(&front) = hub.build_queue.front() {
                let total_t = (front.stats(&cfg).build_time * cfg.drones.hub.hub_build_time_mult)
                    .max(0.1);
                let pct = (hub.production_progress / total_t * 100.0).min(100.0);
                lines.push_str(&format!(
                    "\nBuilding: {} ({:.0}%) | Queued: {}",
                    front.label(),
                    pct,
                    hub.build_queue.len(),
                ));
            } else {
                lines.push_str("\nQueue: Idle (click below to queue)");
            }
        }
        body.0 = lines;
        if needs_button_rebuild {
            commands.entity(actions_root).with_children(|a| match hub.mode {
                HubMode::Vehicle => {
                    if deploy_blocked {
                        spawn_styled_button(a, "Deploy Blocked", UiAction::DeployHub, false);
                    } else {
                        spawn_styled_button(a, "Deploy to Building Mode", UiAction::DeployHub, true);
                    }
                }
                HubMode::Building => {
                    for &dk in &DroneKind::HUB_BUILDABLE {
                        let cost = dk.stats(&cfg).metal_cost as i32;
                        let lbl = format!("+ {} ({}m)", dk.label(), cost);
                        spawn_styled_button(a, &lbl, UiAction::QueueHubDrone(dk), false);
                    }
                    if !hub.build_queue.is_empty() {
                        spawn_styled_button(a, "Cancel Last", UiAction::CancelHubLast, false);
                        spawn_styled_button(a, "Clear Queue", UiAction::ClearHubQueue, false);
                    }
                    let pause_lbl = if hub_paused.0 {
                        "Resume Production"
                    } else {
                        "Pause Production"
                    };
                    spawn_styled_button(a, pause_lbl, UiAction::ToggleBuildingPause, hub_paused.0);
                    // Perimeter Formation section
                    a.spawn((
                        Node {
                            width: Val::Percent(100.0),
                            margin: UiRect::top(Val::Px(4.0)),
                            ..default()
                        },
                        Text::new("Perimeter Formation:"),
                        TextFont {
                            font_size: FontSize::Px(11.5),
                            ..default()
                        },
                        TextColor(Color::srgb(0.68, 0.82, 0.96)),
                    ));
                    for &fmt in &PerimeterFormation::ALL {
                        spawn_styled_button(
                            a,
                            fmt.label(),
                            UiAction::SetPerimeterFormation(fmt),
                            territory.blue_front.formation == fmt,
                        );
                    }
                }
            });
        }
        return;
    }

    // Completed Building
    if let Ok((_, _, bldg, health, pstatus, inv, fac, park, demo, trench, prod_paused)) =
        bldg_q.get(entity)
    {
        header.0 = if prod_paused.is_some_and(|p| p.0) {
            format!("{} [PAUSED]", bldg.kind.label())
        } else {
            bldg.kind.label().to_string()
        };
        let mut lines = format!(
            "HP: {:.0}/{:.0} ({})\nPower Eff: {:.0}%",
            health.current,
            health.max,
            health.tier(&cfg.health).label(),
            pstatus.efficiency * 100.0,
        );
        if let (Some(in_cap), Some(out_cap)) = (inv.input_cap, inv.output_cap) {
            let in_used = inv.input_used();
            let out_used = inv.output_used();
            let in_label = inv
                .input_kinds
                .iter()
                .map(|k| k.label())
                .collect::<Vec<_>>()
                .join("/");
            lines.push_str(&format!(
                "\nInput ({}): {:.0}/{:.0} | Output/Sec: {:.0}/{:.0}",
                in_label,
                in_used,
                in_cap,
                out_used,
                out_cap,
            ));
            let batch_out = match bldg.kind {
                BuildingKind::Smelter => Some(cfg.buildings.smelter.metal_per_batch),
                BuildingKind::RecyclingPlant => Some(
                    cfg.buildings.recycling_plant.scrap_per_batch.max(1.0)
                        * ((if cfg.buildings.recycling_plant.scrap_metal_chance > 0.0 {
                            1.0
                        } else {
                            0.0
                        }) + (if cfg.buildings.recycling_plant.battery_pack_chance > 0.0 {
                            1.0
                        } else {
                            0.0
                        })),
                ),
                BuildingKind::Factory => match fac.and_then(|f| f.active) {
                    Some(FactoryRecipe::Ammo(_)) => Some(cfg.buildings.factory.ammo_per_batch),
                    Some(FactoryRecipe::ArmorPlate) => {
                        Some(cfg.buildings.factory.armor_plate_per_batch)
                    }
                    _ => None,
                },
                _ => None,
            };
            if let Some(bo) = batch_out {
                if out_cap - out_used < bo {
                    lines.push_str("\nOutput FULL (production paused)");
                }
            }
            for &rk in &ResourceKind::ALL {
                if inv.input_kinds.len() == 1 && inv.is_input_kind(rk) {
                    continue;
                }
                let amt = inv.amount(rk);
                if amt > 0.1 {
                    lines.push_str(&format!(" | {}: {:.0}", rk.label(), amt));
                }
            }
        } else if inv.capacity > 0.0 {
            lines.push_str(&format!("\nStorage: {:.0}/{:.0}", inv.total(), inv.capacity));
            for &rk in &ResourceKind::ALL {
                let amt = inv.amount(rk);
                if amt > 0.1 {
                    lines.push_str(&format!(" | {}: {:.0}", rk.label(), amt));
                }
            }
        }
        if let Some(f) = fac {
            if f.switch_timer > 0.0 {
                let target_lbl = f
                    .selected
                    .map(|r| format!("{} ({})", r.label(), r.section().label()))
                    .unwrap_or_else(|| "Idle".to_string());
                lines.push_str(&format!("\nRetooling -> {}: {:.1}s", target_lbl, f.switch_timer));
            } else if let Some(act) = f.active {
                let total_t = match act {
                    FactoryRecipe::Drone(dk) => dk.stats(&cfg).build_time.max(0.1),
                    FactoryRecipe::Ammo(_) => cfg.buildings.factory.production_time.max(0.1),
                    FactoryRecipe::ArmorPlate => cfg.buildings.factory.armor_plate_time.max(0.1),
                };
                lines.push_str(&format!(
                    "\n[{}] {}: {:.0}%",
                    act.section().label(),
                    act.label(),
                    (f.progress / total_t * 100.0).min(100.0)
                ));
                let plate_req = act.armor_plate_input_needed(&cfg);
                let bat_req = act.battery_pack_input_needed(&cfg);
                if plate_req > 0.0 || bat_req > 0.0 {
                    let m_cost = match act {
                        FactoryRecipe::Drone(dk) => dk.stats(&cfg).metal_cost,
                        _ => 0.0,
                    };
                    if plate_req > 0.0 && bat_req > 0.0 {
                        lines.push_str(&format!(
                            "\nRequires: {:.0}m + {:.0}p (have {:.0}) + {:.0}b (have {:.0})",
                            m_cost,
                            plate_req,
                            inv.amount(ResourceKind::ArmorPlate),
                            bat_req,
                            inv.amount(ResourceKind::BatteryPack)
                        ));
                    } else if plate_req > 0.0 {
                        lines.push_str(&format!(
                            "\nRequires: {:.0}m + {:.0} Armor Plates (have {:.0})",
                            m_cost,
                            plate_req,
                            inv.amount(ResourceKind::ArmorPlate)
                        ));
                    } else {
                        lines.push_str(&format!(
                            "\nRequires: {:.0}m + {:.0} Battery Pack (have {:.0})",
                            m_cost,
                            bat_req,
                            inv.amount(ResourceKind::BatteryPack)
                        ));
                    }
                }
            } else {
                lines.push_str("\nIdle (select a recipe below)");
            }
        }
        if let Some(p) = park {
            lines.push_str(&format!(
                "\nParked: {}/{}",
                p.parked.len(),
                cfg.buildings.parking_station.parking_capacity
            ));
        }
        if let Some(t) = trench {
            lines.push_str(&format!(
                "\nOccupants: {}/{}",
                t.occupants.len(),
                cfg.buildings.trench.max_occupancy
            ));
        }
        if let Some(dm) = demo {
            lines.push_str(&format!(
                "\nDEMOLISHING: {:.0}%",
                (dm.progress / dm.duration.max(0.1) * 100.0).min(100.0)
            ));
        }
        body.0 = lines;

        if needs_button_rebuild {
            commands.entity(actions_root).with_children(|a| {
                if let Some(f) = fac {
                    let spawn_section_hdr = |parent: &mut ChildSpawnerCommands, title: &str, color: Color| {
                        parent.spawn((
                            Node {
                                width: Val::Percent(100.0),
                                margin: UiRect::top(Val::Px(4.0)),
                                ..default()
                            },
                            Text::new(title.to_string()),
                            TextFont {
                                font_size: FontSize::Px(11.5),
                                ..default()
                            },
                            TextColor(color),
                        ));
                    };

                    // Section 1: Drones
                    spawn_section_hdr(a, "Drones:", Color::srgb(0.62, 0.84, 1.0));
                    for &dk in &DroneKind::FACTORY_BUILDABLE {
                        let dstats = dk.stats(&cfg);
                        let lbl = if dstats.armor_plate_cost > 0.0 && dstats.battery_pack_cost > 0.0 {
                            format!(
                                "{} ({}m+{}p+{}b)",
                                dk.label(),
                                dstats.metal_cost as i32,
                                dstats.armor_plate_cost as i32,
                                dstats.battery_pack_cost as i32
                            )
                        } else if dstats.armor_plate_cost > 0.0 {
                            format!(
                                "{} ({}m+{}p)",
                                dk.label(),
                                dstats.metal_cost as i32,
                                dstats.armor_plate_cost as i32
                            )
                        } else if dstats.battery_pack_cost > 0.0 {
                            format!(
                                "{} ({}m+{}b)",
                                dk.label(),
                                dstats.metal_cost as i32,
                                dstats.battery_pack_cost as i32
                            )
                        } else {
                            format!("{} ({}m)", dk.label(), dstats.metal_cost as i32)
                        };
                        let recipe = FactoryRecipe::Drone(dk);
                        spawn_styled_button(
                            a,
                            &lbl,
                            UiAction::SetFactoryRecipe(Some(recipe)),
                            f.selected == Some(recipe),
                        );
                    }

                    // Section 2: Ammo
                    spawn_section_hdr(a, "Ammo:", Color::srgb(1.0, 0.78, 0.42));
                    for &ak in &ResourceKind::AMMO_TYPES {
                        let recipe = FactoryRecipe::Ammo(ak);
                        spawn_styled_button(
                            a,
                            ak.label(),
                            UiAction::SetFactoryRecipe(Some(recipe)),
                            f.selected == Some(recipe),
                        );
                    }

                    // Section 3: Metals
                    spawn_section_hdr(a, "Metals:", Color::srgb(0.78, 0.86, 0.92));
                    spawn_styled_button(
                        a,
                        ResourceKind::ArmorPlate.label(),
                        UiAction::SetFactoryRecipe(Some(FactoryRecipe::ArmorPlate)),
                        f.selected == Some(FactoryRecipe::ArmorPlate),
                    );
                    spawn_styled_button(
                        a,
                        "Idle",
                        UiAction::SetFactoryRecipe(None),
                        f.selected.is_none(),
                    );
                }
                if let Some(pp) = prod_paused {
                    let lbl = if pp.0 {
                        "Resume Production"
                    } else {
                        "Pause Production"
                    };
                    spawn_styled_button(a, lbl, UiAction::ToggleBuildingPause, pp.0);
                }
                if bldg.kind == BuildingKind::Warehouse {
                    for &rk in &[
                        ResourceKind::Ore,
                        ResourceKind::Scrap,
                        ResourceKind::ScrapMetal,
                        ResourceKind::Metal,
                        ResourceKind::ArmorPlate,
                        ResourceKind::BatteryPack,
                        ResourceKind::LightAmmo,
                        ResourceKind::LightShell,
                        ResourceKind::ExplodingShell,
                    ] {
                        spawn_styled_button(
                            a,
                            rk.label(),
                            UiAction::ToggleWarehouseFilter(rk),
                            inv.accepts(rk),
                        );
                    }
                }
                if bldg.kind == BuildingKind::AmmoDepot {
                    for &ak in &ResourceKind::AMMO_TYPES {
                        spawn_styled_button(
                            a,
                            ak.label(),
                            UiAction::ToggleAmmoDepotFilter(ak),
                            inv.accepts(ak),
                        );
                    }
                }
                if bldg.kind == BuildingKind::SupplyCache {
                    for &rk in &ResourceKind::SUPPLY_CACHE_TYPES {
                        spawn_styled_button(
                            a,
                            rk.label(),
                            UiAction::ToggleSupplyCacheFilter(rk),
                            inv.accepts(rk),
                        );
                    }
                }
                if let Some(p) = park {
                    for &wk in &DroneKind::WORKER_TYPES {
                        spawn_styled_button(
                            a,
                            wk.label(),
                            UiAction::ToggleParkingFilter(wk),
                            p.accepts(wk),
                        );
                    }
                }
                if demo.is_none() {
                    spawn_styled_button(a, "Queue Demolition", UiAction::QueueDemolition, false);
                }
            });
        }
        return;
    }

    // Queued Construction Site
    if let Ok((_, _, site)) = site_q.get(entity) {
        header.0 = format!("Queued: {}", site.kind.label());
        body.0 = format!(
            "Queue #: {}\nMetal: {:.0}/{:.0}\nBuild: {:.0}%",
            site.queue_order + 1,
            site.metal_delivered,
            site.metal_required,
            (site.work_done / site.work_required.max(0.1) * 100.0).min(100.0),
        );
        if needs_button_rebuild {
            commands.entity(actions_root).with_children(|a| {
                spawn_styled_button(a, "Cancel Construction", UiAction::CancelConstruction, true);
            });
        }
        return;
    }

    // Ore Deposit
    if let Ok((_, ore)) = ores_q.get(entity) {
        let rem = sanitize_non_neg(ore.remaining);
        let pct = (rem / ore.max_ore.max(1.0) * 100.0).clamp(0.0, 100.0);
        header.0 = "Ore Deposit".into();
        body.0 = format!(
            "Ore Remaining: {:.0}/{:.0} ({:.0}%)",
            rem, ore.max_ore, pct
        );
        return;
    }

    // Scrap Heap
    if let Ok((_, scrap)) = scraps_q.get(entity) {
        let rem = sanitize_non_neg(scrap.remaining);
        let pct = (rem / scrap.max_scrap.max(1.0) * 100.0).clamp(0.0, 100.0);
        header.0 = "Scrap Heap".into();
        body.0 = format!(
            "Scrap Remaining: {:.0}/{:.0} ({:.0}%)",
            rem, scrap.max_scrap, pct
        );
        return;
    }

    // Other Drone (Ammo Drone, Artillery, Combat, Workers)
    if let Ok((drone, health, power, inv, combat, worker, assign, miner_assign)) = drone_q.get(entity) {
        header.0 = drone.kind.label().to_string();
        let mut lines = format!(
            "HP: {:.0}/{:.0} ({})\nPower: {:.0}/{:.0}{}",
            health.current,
            health.max,
            health.tier(&cfg.health).label(),
            power.current,
            power.max,
            if power.is_offline() { " [OFFLINE]" } else { "" }
        );
        if drone.kind.uses_battery_packs() {
            lines.push_str("\nPower Source: Battery Pack (1 = 100%)");
        }
        if let Some(c) = combat {
            lines.push_str(&format!(
                "\n{}: {:.0}/{:.0}{}",
                c.ammo_kind.label(),
                c.ammo,
                c.max_ammo,
                if c.trench.is_some() { " [ENTRENCHED]" } else { "" }
            ));
        }
        if inv.capacity > 0.0 && combat.is_none() {
            lines.push_str(&format!("\nCargo: {:.0}/{:.0}", inv.total(), inv.capacity));
            for &rk in &ResourceKind::ALL {
                let amt = inv.amount(rk);
                if amt > 0.1 {
                    lines.push_str(&format!(" | {}: {:.0}", rk.label(), amt));
                }
            }
        }
        if drone.kind == DroneKind::Transport {
            if let Some(a) = assign {
                let target_name = if let Ok((_, _, b, ..)) = bldg_q.get(a.building) {
                    b.kind.label().to_string()
                } else if hub_q.get(a.building).is_ok() {
                    "Hub Drone".to_string()
                } else if let Ok((_, _, site)) = site_q.get(a.building) {
                    format!("Queued: {}", site.kind.label())
                } else {
                    "Unknown".to_string()
                };
                lines.push_str(&format!(
                    "\nAssigned: {} ({})",
                    target_name,
                    a.focus.label()
                ));
            } else {
                lines.push_str("\nAssigned: Auto (All Jobs)");
            }
        }
        if drone.kind == DroneKind::Miner || drone.kind == DroneKind::Harvester {
            if let Some(ma) = miner_assign {
                if let Ok((_, ore)) = ores_q.get(ma.ore_deposit) {
                    lines.push_str(&format!(
                        "\nAssigned: Ore Deposit ({:.0} rem)",
                        ore.remaining
                    ));
                } else if let Ok((_, scrap)) = scraps_q.get(ma.ore_deposit) {
                    lines.push_str(&format!(
                        "\nAssigned: Scrap Heap ({:.0} rem)",
                        scrap.remaining
                    ));
                } else {
                    lines.push_str("\nAssigned: Node (Depleted)");
                }
            } else if drone.kind == DroneKind::Harvester {
                lines.push_str("\nAssigned: Auto (Nearest Scrap / Ore)");
            } else {
                lines.push_str("\nAssigned: Auto (Nearest Ore)");
            }
        }
        if let Some(wt) = worker {
            lines.push_str(&format!("\nTask: {:?}", wt.state));
        }
        body.0 = lines;

        if needs_button_rebuild {
            commands.entity(actions_root).with_children(|a| {
                if drone.kind == DroneKind::Transport {
                    let picking = control.assigning_transport == Some(entity);
                    let lbl = if picking {
                        "Click Building..."
                    } else {
                        "Assign Building"
                    };
                    spawn_styled_button(a, lbl, UiAction::StartAssignTransport, picking);
                    if let Some(asgn) = assign {
                        for focus in [
                            TransportFocus::Input,
                            TransportFocus::Output,
                            TransportFocus::Both,
                        ] {
                            spawn_styled_button(
                                a,
                                focus.label(),
                                UiAction::SetTransportFocus(focus),
                                asgn.focus == focus,
                            );
                        }
                        spawn_styled_button(
                            a,
                            "Clear Assignment",
                            UiAction::ClearTransportAssignment,
                            false,
                        );
                    }
                }
                if drone.kind == DroneKind::Miner || drone.kind == DroneKind::Harvester {
                    let picking = control.assigning_miner == Some(entity);
                    let lbl = if drone.kind == DroneKind::Harvester {
                        if picking {
                            "Click Scrap/Ore..."
                        } else {
                            "Assign Scrap/Ore"
                        }
                    } else if picking {
                        "Click Ore Deposit..."
                    } else {
                        "Assign Ore Deposit"
                    };
                    spawn_styled_button(a, lbl, UiAction::StartAssignMiner, picking);
                    if miner_assign.is_some() {
                        spawn_styled_button(
                            a,
                            "Clear Assignment",
                            UiAction::ClearMinerAssignment,
                            false,
                        );
                    }
                }
                if drone.kind == DroneKind::Supply {
                    for &rk in &ResourceKind::ACTIVE_SUPPLY_TYPES {
                        spawn_styled_button(
                            a,
                            rk.label(),
                            UiAction::ToggleSupplyDroneFilter(rk),
                            inv.accepts(rk),
                        );
                    }
                }
                if drone.kind == DroneKind::Artillery {
                    if let Some(c) = combat {
                        let lbl = if c.continuous_fire {
                            "Continuous Fire: ON"
                        } else {
                            "Continuous Fire: OFF"
                        };
                        spawn_styled_button(
                            a,
                            lbl,
                            UiAction::ToggleArtilleryContinuous,
                            c.continuous_fire,
                        );
                    }
                }
            });
        }
    }
}

fn sync_victory_banner(
    outcome: Res<MatchOutcome>,
    mut root_q: Query<&mut Node, With<VictoryBannerRoot>>,
    mut text_q: Query<&mut Text, With<VictoryBannerText>>,
) {
    if !outcome.is_changed() {
        return;
    }
    let Ok(mut node) = root_q.single_mut() else {
        return;
    };
    let Ok(mut text) = text_q.single_mut() else {
        return;
    };
    match *outcome {
        MatchOutcome::Playing => {
            node.display = Display::None;
        }
        MatchOutcome::Victory(winner) => {
            node.display = Display::Flex;
            text.0 = match winner {
                Faction::Blue => "VICTORY - BLUE WINS!".into(),
                Faction::Red => "DEFEAT - RED WINS!".into(),
            };
        }
    }
}
