use bevy::diagnostic::{DiagnosticsStore, FrameTimeDiagnosticsPlugin};
use bevy::ecs::system::SystemParam;
use bevy::picking::hover::Hovered;
use bevy::prelude::*;

use crate::config::GameConfig;
use crate::enemy_ai::EnemyAiState;
use crate::fog::FogOfWar;
use crate::map::{
    overlaps_any_obstacle, spawn_construction_site, spawn_initial_match_entities, MatchEntity,
};
use crate::power::PowerSummary;
use crate::territory::TerritoryState;
use crate::types::*;

pub struct UiPlugin;

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SelectionUiTracker>()
            .init_resource::<PendingUiActions>()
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
                    update_top_hud_text,
                    sync_selection_panel,
                    sync_victory_banner,
                )
                    .chain(),
            );
    }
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
    SetDroneFactory(Option<DroneKind>),
    SetAmmoFactory(ResourceKind),
    ToggleBuildingPause,
    ToggleWarehouseFilter(ResourceKind),
    ToggleAmmoDepotFilter(ResourceKind),
    ToggleParkingFilter(DroneKind),
    ToggleAmmoDroneFilter(ResourceKind),
    ToggleArtilleryContinuous,
    StartAssignTransport,
    SetTransportFocus(TransportFocus),
    ClearTransportAssignment,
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
            for (idx, &kind) in BuildingKind::ALL.iter().enumerate() {
                let hotkey = if idx == 9 { 0 } else { idx + 1 };
                let cost = kind.stats(&cfg).metal_cost as i32;
                let label = format!("[{}] {} ({}m)", hotkey, kind.short_tag(), cost);
                spawn_small_button(bar, &label, UiAction::SelectBuild(kind));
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
        control.assigning_transport = None;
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
        (KeyCode::Digit3, BuildingKind::DroneFactory),
        (KeyCode::Digit4, BuildingKind::AmmoFactory),
        (KeyCode::Digit5, BuildingKind::PowerPlant),
        (KeyCode::Digit6, BuildingKind::RechargeStation),
        (KeyCode::Digit7, BuildingKind::RepairStation),
        (KeyCode::Digit8, BuildingKind::AmmoDepot),
        (KeyCode::Digit9, BuildingKind::ParkingStation),
        (KeyCode::Digit0, BuildingKind::Trench),
    ];
    for (kc, kind) in build_keys {
        if keys.just_pressed(kc) {
            control.placing = Some(kind);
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
    bldgs_q: Query<(Entity, &Faction, &Transform, &BodyRadius), With<Building>>,
    sites_q: Query<(Entity, &Faction, &Transform, &BodyRadius), With<ConstructionSite>>,
    drones_q: Query<(Entity, &Faction, &Transform, &BodyRadius), (With<Drone>, Without<HubState>)>,
    ores_q: Query<(Entity, &Transform, &BodyRadius), With<OreDeposit>>,
) {
    if control.pointer_over_ui {
        return;
    }
    let Some(wpos) = control.cursor_world else {
        return;
    };

    // Right click: cancel placement/assignment OR move selected Blue Hub (vehicle mode)
    if mouse.just_pressed(MouseButton::Right) {
        if control.placing.is_some() || control.assigning_transport.is_some() {
            control.placing = None;
            control.assigning_transport = None;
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

    // Left click: assign transport, place queued structure, OR select Blue entity
    if mouse.just_pressed(MouseButton::Left) {
        if let Some(transport_e) = control.assigning_transport {
            // Find clicked Blue building or deployed Blue Hub
            let mut best_target: Option<(Entity, f32)> = None;
            for (e, f, tf, br) in bldgs_q.iter() {
                if *f == Faction::Blue {
                    let d = tf.translation.truncate().distance(wpos);
                    if d <= br.0 + 12.0 && best_target.is_none_or(|b| d < b.1) {
                        best_target = Some((e, d));
                    }
                }
            }
            for (e, f, tf, br, hs) in hubs_q.iter() {
                if *f == Faction::Blue && hs.mode == HubMode::Building {
                    let d = tf.translation.truncate().distance(wpos);
                    if d <= br.0 + 12.0 && best_target.is_none_or(|b| d < b.1) {
                        best_target = Some((e, d));
                    }
                }
            }
            if let Some((target_bldg, _)) = best_target {
                commands.entity(transport_e).insert(TransportAssignment {
                    building: target_bldg,
                    focus: TransportFocus::Both,
                });
                control.assigning_transport = None;
                control.selected = Some(transport_e);
            }
            return;
        }

        if let Some(kind) = control.placing {
            let obstacles = ores_q
                .iter()
                .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
                .chain(
                    bldgs_q
                        .iter()
                        .map(|(_, _, tf, br)| (tf.translation.truncate(), br.0)),
                )
                .chain(
                    sites_q
                        .iter()
                        .map(|(_, _, tf, br)| (tf.translation.truncate(), br.0)),
                )
                .chain(hubs_q.iter().filter_map(|(_, _, tf, br, hs)| {
                    if hs.mode == HubMode::Building {
                        Some((tf.translation.truncate(), br.0))
                    } else {
                        None
                    }
                }));
            let blocked = overlaps_any_obstacle(wpos, kind.stats(&cfg).radius, obstacles);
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
                wpos,
            );
            let keep_placing = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
            if !keep_placing {
                control.placing = None;
            }
            return;
        }

        // Find nearest clickable Blue entity under cursor
        let mut best: Option<(Entity, f32)> = None;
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
        for (e, f, tf, br) in bldgs_q.iter() {
            if *f == Faction::Blue {
                consider(e, tf.translation.truncate(), br.0);
            }
        }
        for (e, f, tf, br) in sites_q.iter() {
            if *f == Faction::Blue {
                consider(e, tf.translation.truncate(), br.0);
            }
        }
        for (e, f, tf, br) in drones_q.iter() {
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

        control.selected = best.map(|(e, _)| e);
    }
}

#[derive(SystemParam)]
struct UiWorldState<'w> {
    cfg: Res<'w, GameConfig>,
    assets: Res<'w, VisualAssets>,
    control: ResMut<'w, PlayerControl>,
    sim: ResMut<'w, SimSpeed>,
    fog: ResMut<'w, FogOfWar>,
    territory: ResMut<'w, TerritoryState>,
    ai: ResMut<'w, EnemyAiState>,
    outcome: ResMut<'w, MatchOutcome>,
    queue_counter: ResMut<'w, BuildQueueCounter>,
    tracker: ResMut<'w, SelectionUiTracker>,
}

#[derive(SystemParam)]
struct UiEntityQueries<'w, 's> {
    match_entities_q: Query<'w, 's, Entity, With<MatchEntity>>,
    hubs_q: Query<'w, 's, (Entity, &'static Transform, &'static BodyRadius, &'static mut HubState)>,
    ores_q: Query<'w, 's, &'static Transform, With<OreDeposit>>,
    df_q: Query<'w, 's, &'static mut DroneFactoryState>,
    af_q: Query<'w, 's, &'static mut AmmoFactoryState>,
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
    let mut trigger_restart = false;

    for action in actions {
        state.tracker.last_signature = u64::MAX; // force selection panel refresh
        match action {
            UiAction::SelectBuild(kind) => {
                state.control.assigning_transport = None;
                state.control.placing = Some(kind);
            }
            UiAction::CancelPlacement => {
                state.control.placing = None;
                state.control.assigning_transport = None;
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
                trigger_restart = true;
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
            UiAction::SetDroneFactory(opt) => {
                if let Some(sel) = state.control.selected {
                    if let Ok(mut df) = queries.df_q.get_mut(sel) {
                        df.selected = opt;
                    }
                }
            }
            UiAction::SetAmmoFactory(ak) => {
                if let Some(sel) = state.control.selected {
                    if let Ok(mut af) = queries.af_q.get_mut(sel) {
                        af.selected = ak;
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
            UiAction::ToggleParkingFilter(dk) => {
                if let Some(sel) = state.control.selected {
                    if let Ok(mut park) = queries.park_q.get_mut(sel) {
                        park.toggle_allowed(dk);
                    }
                }
            }
            UiAction::ToggleAmmoDroneFilter(ak) => {
                if let Some(sel) = state.control.selected {
                    if let Ok(mut inv) = queries.inv_q.get_mut(sel) {
                        inv.toggle_filter(ak, &ResourceKind::ACTIVE_AMMO_TYPES);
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
                    commands.entity(sel).remove::<TransportAssignment>();
                    state.control.assigning_transport = None;
                }
            }
            UiAction::QueueDemolition => {
                if let Some(sel) = state.control.selected {
                    if queries.bldgs_q.get(sel).is_ok() {
                        commands.entity(sel).insert(DemolitionOrder {
                            progress: 0.0,
                            duration: state.cfg.health.demolition_time,
                        });
                    }
                }
            }
            UiAction::CancelConstruction => {
                if let Some(sel) = state.control.selected {
                    if queries.sites_q.get(sel).is_ok() {
                        commands.entity(sel).despawn();
                        state.control.selected = None;
                    }
                }
            }
        }
    }

    if trigger_restart {
        for e in queries.match_entities_q.iter() {
            commands.entity(e).despawn();
        }
        state.control.selected = None;
        state.control.placing = None;
        state.control.assigning_transport = None;
        state.fog.reset();
        state.territory.reset();
        state.ai.timer = 0.0;
        state.ai.elapsed = 0.0;
        state.queue_counter.next_order = 0;
        *state.outcome = MatchOutcome::Playing;
        state.sim.paused = false;
        spawn_initial_match_entities(&mut commands, &state.cfg, &state.assets);
    }
}

fn update_top_hud_text(
    sim: Res<SimSpeed>,
    fog: Res<FogOfWar>,
    power: Res<PowerSummary>,
    control: Res<PlayerControl>,
    diagnostics: Option<Res<DiagnosticsStore>>,
    mut text_q: Query<&mut Text, With<TopHudText>>,
    inv_q: Query<(&Faction, &Inventory)>,
    drones_q: Query<(&Faction, &Drone, &Health)>,
) {
    let Ok(mut text) = text_q.single_mut() else {
        return;
    };

    let mut ore = 0.0;
    let mut metal = 0.0;
    let mut l_ammo = 0.0;
    let mut l_shell = 0.0;
    let mut e_shell = 0.0;
    for (f, inv) in inv_q.iter() {
        if *f == Faction::Blue {
            ore += inv.amount(ResourceKind::Ore);
            metal += inv.amount(ResourceKind::Metal);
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
    } else {
        control
            .placing
            .map(|k| format!(" | PLACING: {}", k.label()))
            .unwrap_or_default()
    };

    let fps = diagnostics
        .as_deref()
        .and_then(|d| d.get(&FrameTimeDiagnosticsPlugin::FPS))
        .and_then(|d| d.smoothed())
        .unwrap_or(0.0);

    text.0 = format!(
        "BLUE | Metal: {:.0}  Ore: {:.0}  Ammo(L/LS/ES): {:.0}/{:.0}/{:.0} | Power: {:.0}/{:.0} | Drones W:{} L:{} H:{} A:{} | {} | FoW: {} | FPS: {:.0}{}",
        metal,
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
        place_tag,
    );
}

fn sync_selection_panel(
    mut commands: Commands,
    time: Res<Time>,
    cfg: Res<GameConfig>,
    control: Res<PlayerControl>,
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
    bldg_q: Query<(
        &Transform,
        &BodyRadius,
        &Building,
        &Health,
        &PowerStatus,
        &Inventory,
        Option<&DroneFactoryState>,
        Option<&AmmoFactoryState>,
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
                bldg_q
                    .iter()
                    .map(|(tf, br, _, _, _, _, _, _, _, _, _, _)| (tf.translation.truncate(), br.0)),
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
            } else if let Ok((_, _, b, _, _, inv, df, af, park, demo, _, bp)) = bldg_q.get(e) {
                let mut s = 1000 + b.kind as u64;
                if let Some(d) = df {
                    s = s.wrapping_mul(31) ^ d.selected.map(|k| k as u64 + 1).unwrap_or(0);
                }
                if let Some(a) = af {
                    s = s.wrapping_mul(31) ^ (a.selected as u64 + 1);
                }
                if let Some(p) = park {
                    let mask = DroneKind::WORKER_TYPES
                        .iter()
                        .enumerate()
                        .fold(0u64, |acc, (i, k)| acc | ((p.accepts(*k) as u64) << i));
                    s = s.wrapping_mul(31) ^ mask;
                }
                if b.kind == BuildingKind::Warehouse || b.kind == BuildingKind::AmmoDepot {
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
            } else if let Ok((d, _, _, inv, c, _, assign)) = drone_q.get(e) {
                let mut s = 3000 + d.kind as u64;
                if d.kind == DroneKind::Ammo {
                    let mask = ResourceKind::ACTIVE_AMMO_TYPES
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
                if control.assigning_transport == Some(e) {
                    s ^= 0xCAFE;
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
                commands.entity(kid).despawn();
            }
        }
    }

    let Some(entity) = sel else {
        header.0 = "No Selection".into();
        body.0 = "Click Blue Hub, building, Ammo Drone, or Artillery.\nRight-click to move Hub (Vehicle mode).\nKeys 1-0: Queue structures & trenches (Shift: multi).".into();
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
                }
            });
        }
        return;
    }

    // Completed Building
    if let Ok((_, _, bldg, health, pstatus, inv, df, af, park, demo, trench, prod_paused)) =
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
        if let (Some((in_kind, in_cap)), Some(out_cap)) = (inv.input_cap, inv.output_cap) {
            let in_used = inv.input_used();
            let out_used = inv.output_used();
            lines.push_str(&format!(
                "\nInput ({}): {:.0}/{:.0} | Output: {:.0}/{:.0}",
                in_kind.label(),
                in_used,
                in_cap,
                out_used,
                out_cap,
            ));
            let batch_out = match bldg.kind {
                BuildingKind::Smelter => cfg.buildings.smelter.metal_per_batch,
                BuildingKind::AmmoFactory => cfg.buildings.ammo_factory.ammo_per_batch,
                _ => 1.0,
            };
            if out_cap - out_used < batch_out {
                lines.push_str("\nOutput FULL (production paused)");
            }
            for &rk in &ResourceKind::ALL {
                if rk == in_kind {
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
        if let Some(d) = df {
            if d.switch_timer > 0.0 {
                lines.push_str(&format!("\nRetooling: {:.1}s", d.switch_timer));
            } else if let Some(act) = d.active {
                let total_t = act.stats(&cfg).build_time.max(0.1);
                lines.push_str(&format!(
                    "\nBuilding {}: {:.0}%",
                    act.label(),
                    (d.progress / total_t * 100.0).min(100.0)
                ));
            }
        }
        if let Some(a) = af {
            lines.push_str(&format!("\nProducing: {}", a.selected.label()));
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
                if let Some(d) = df {
                    for &dk in &DroneKind::FACTORY_BUILDABLE {
                        spawn_styled_button(
                            a,
                            dk.label(),
                            UiAction::SetDroneFactory(Some(dk)),
                            d.selected == Some(dk),
                        );
                    }
                }
                if let Some(af_s) = af {
                    for &ak in &ResourceKind::AMMO_TYPES {
                        spawn_styled_button(
                            a,
                            ak.label(),
                            UiAction::SetAmmoFactory(ak),
                            af_s.selected == ak,
                        );
                    }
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
                        ResourceKind::Metal,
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

    // Other Drone (Ammo Drone, Artillery, Combat, Workers)
    if let Ok((drone, health, power, inv, combat, worker, assign)) = drone_q.get(entity) {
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
                    b.kind.label()
                } else if hub_q.get(a.building).is_ok() {
                    "Hub Drone"
                } else {
                    "Unknown"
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
                if drone.kind == DroneKind::Ammo {
                    for &ak in &ResourceKind::ACTIVE_AMMO_TYPES {
                        spawn_styled_button(
                            a,
                            ak.label(),
                            UiAction::ToggleAmmoDroneFilter(ak),
                            inv.accepts(ak),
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
