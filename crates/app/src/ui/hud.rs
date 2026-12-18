use bevy::diagnostic::{DiagnosticsStore, FrameTimeDiagnosticsPlugin};
use bevy::picking::hover::Hovered;
use bevy::prelude::*;

use sim::config::{EnemyAiMode, GameConfig};
use sim::core::{MatchClock, SimRng};
use sim::fog::FogOfWar;
use sim::perf::{PerfCollector, PerfScope};
use sim::power::PowerSummary;
use sim::types::*;

use crate::ui::{
    AiModeButtonText, ButtonBaseColor, PendingUiActions, RightMenuBodyText, RightMenuContentRoot,
    RightMenuHeaderText, RightMenuPanelRoot, SelectionActionsRoot, SelectionBodyText,
    SelectionHeaderText, SelectionPanelRoot, TaskbarMenuButton, TopHudText, UiAction,
    VictoryBannerRoot, VictoryBannerText,
};
use crate::{PlayerControl, RightMenu, SectorAssignMode};

pub(crate) fn poll_ui_button_clicks(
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

pub(crate) fn setup_hud_ui(mut commands: Commands) {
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
                    let ai_base = Color::srgb(0.18, 0.24, 0.34);
                    btns.spawn((
                        UiAction::CycleEnemyAi,
                        ButtonBaseColor(ai_base),
                        Hovered::default(),
                        Node {
                            padding: UiRect::axes(Val::Px(7.0), Val::Px(3.0)),
                            ..default()
                        },
                        BackgroundColor(ai_base),
                    ))
                    .with_children(|p| {
                        p.spawn((
                            AiModeButtonText,
                            Text::new("AI: Hard"),
                            TextFont {
                                font_size: FontSize::Px(11.5),
                                ..default()
                            },
                            TextColor(Color::srgb(0.95, 0.97, 1.0)),
                        ));
                    });
                    spawn_small_button(btns, "Restart", UiAction::RestartMatch);
                });
        });

    // 2. Bottom Taskbar (opens right-side popup menus for Buildings & Army)
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                bottom: Val::Px(8.0),
                left: Val::Px(8.0),
                column_gap: Val::Px(6.0),
                align_items: AlignItems::Center,
                padding: UiRect::axes(Val::Px(8.0), Val::Px(6.0)),
                ..default()
            },
            Hovered::default(),
            BackgroundColor(Color::srgba(0.08, 0.10, 0.14, 0.90)),
        ))
        .with_children(|bar| {
            spawn_taskbar_menu_button(bar, "Buildings [B]", RightMenu::Buildings);
            spawn_taskbar_menu_button(bar, "Army [G]", RightMenu::Army);
            spawn_small_button(bar, "[Esc] Cancel", UiAction::CancelPlacement);
        });

    // 2b. Right-Side Popup Menu Panel (Buildings / Army, hidden until toggled)
    commands
        .spawn((
            RightMenuPanelRoot,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(52.0),
                right: Val::Px(8.0),
                width: Val::Px(310.0),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(6.0),
                padding: UiRect::all(Val::Px(10.0)),
                display: Display::None,
                ..default()
            },
            Hovered::default(),
            BackgroundColor(Color::srgba(0.08, 0.10, 0.14, 0.92)),
        ))
        .with_children(|panel| {
            panel
                .spawn(Node {
                    width: Val::Percent(100.0),
                    justify_content: JustifyContent::SpaceBetween,
                    align_items: AlignItems::Center,
                    ..default()
                })
                .with_children(|hdr| {
                    hdr.spawn((
                        RightMenuHeaderText,
                        Text::new("Menu"),
                        TextFont {
                            font_size: FontSize::Px(15.0),
                            ..default()
                        },
                        TextColor(Color::srgb(0.55, 0.82, 1.0)),
                    ));
                    spawn_small_button(hdr, "X", UiAction::CloseRightMenu);
                });

            panel.spawn((
                RightMenuBodyText,
                Text::new(""),
                TextFont {
                    font_size: FontSize::Px(12.0),
                    ..default()
                },
                TextColor(Color::srgb(0.86, 0.89, 0.94)),
            ));

            panel.spawn((
                RightMenuContentRoot,
                Node {
                    width: Val::Percent(100.0),
                    flex_direction: FlexDirection::Column,
                    row_gap: Val::Px(3.0),
                    ..default()
                },
            ));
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
                Text::new(
                    "Click your Blue Hub, building, Transport Line, or drone.\nWASD/Arrows: Pan | Scroll: Zoom",
                ),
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

fn spawn_taskbar_menu_button(parent: &mut ChildSpawnerCommands, label: &str, menu: RightMenu) {
    let bg = Color::srgb(0.18, 0.22, 0.30);
    parent
        .spawn((
            TaskbarMenuButton(menu),
            UiAction::ToggleRightMenu(menu),
            ButtonBaseColor(bg),
            Hovered::default(),
            Node {
                padding: UiRect::axes(Val::Px(10.0), Val::Px(6.0)),
                ..default()
            },
            BackgroundColor(bg),
        ))
        .with_children(|b| {
            b.spawn((
                Text::new(label.to_string()),
                TextFont {
                    font_size: FontSize::Px(12.5),
                    ..default()
                },
                TextColor(Color::WHITE),
            ));
        });
}

pub(crate) fn spawn_small_button(parent: &mut ChildSpawnerCommands, label: &str, action: UiAction) {
    spawn_styled_button(parent, label, action, false);
}

pub(crate) fn spawn_styled_button(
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

pub(crate) fn update_pointer_over_ui(
    hovered_q: Query<&Hovered, With<Node>>,
    mut control: ResMut<PlayerControl>,
) {
    control.pointer_over_ui = hovered_q.iter().any(|h| h.get());
}

type HighlightedButtonQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Hovered,
        &'static ButtonBaseColor,
        &'static mut BackgroundColor,
    ),
    Or<(Changed<Hovered>, Changed<ButtonBaseColor>)>,
>;

pub(crate) fn highlight_hovered_buttons(mut btn_q: HighlightedButtonQuery) {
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn update_top_hud_text(
    cfg: Res<GameConfig>,
    sim: Res<SimSpeed>,
    clock: Res<MatchClock>,
    rng: Res<SimRng>,
    fog: Res<FogOfWar>,
    power: Res<PowerSummary>,
    caps: Res<DroneCapState>,
    control: Res<PlayerControl>,
    diagnostics: Option<Res<DiagnosticsStore>>,
    perf: Option<Res<PerfCollector>>,
    mut text_q: Query<&mut Text, (With<TopHudText>, Without<AiModeButtonText>)>,
    mut ai_btn_q: Query<&mut Text, (With<AiModeButtonText>, Without<TopHudText>)>,
    inv_q: Query<(&Faction, &Inventory)>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::AppUiPanels));
    if let Ok(mut ai_txt) = ai_btn_q.single_mut() {
        let lbl = match cfg.enemy_ai.mode {
            EnemyAiMode::Disabled => "AI: Off".to_string(),
            EnemyAiMode::Spawner => format!("AI: {}", cfg.enemy_ai.difficulty.label()),
            EnemyAiMode::FullEconomy => "AI: Full".to_string(),
        };
        if ai_txt.0 != lbl {
            ai_txt.0 = lbl;
        }
    }
    let Ok(mut text) = text_q.single_mut() else {
        return;
    };

    let mut ore = 0.0;
    let mut scrap = 0.0;
    let mut wood = 0.0;
    let mut metal = 0.0;
    let mut copper_wire = 0.0;
    let mut plates = 0.0;
    let mut batteries = 0.0;
    let mut l_ammo = 0.0;
    let mut l_shell = 0.0;
    let mut e_shell = 0.0;
    for (f, inv) in inv_q.iter() {
        if *f == Faction::Blue {
            ore += inv.amount(ResourceKind::Ore);
            scrap += inv.amount(ResourceKind::Scrap);
            wood += inv.amount(ResourceKind::Wood);
            metal += inv.amount(ResourceKind::Metal);
            copper_wire += inv.amount(ResourceKind::CopperWire);
            plates += inv.amount(ResourceKind::ArmorPlate);
            batteries += inv.amount(ResourceKind::BatteryPack);
            l_ammo += inv.amount(ResourceKind::LightAmmo);
            l_shell += inv.amount(ResourceKind::LightShell);
            e_shell += inv.amount(ResourceKind::ExplodingShell);
        }
    }

    let w_used = caps.used(Faction::Blue, DroneCategory::Worker);
    let w_cap = caps.cap(Faction::Blue, DroneCategory::Worker);
    let c_used = caps.used(Faction::Blue, DroneCategory::Combat);
    let c_cap = caps.cap(Faction::Blue, DroneCategory::Combat);
    let s_used = caps.used(Faction::Blue, DroneCategory::Support);
    let s_cap = caps.cap(Faction::Blue, DroneCategory::Support);
    let a_used = caps.used(Faction::Blue, DroneCategory::Aerial);
    let a_cap = caps.cap(Faction::Blue, DroneCategory::Aerial);

    let mode_tag = if sim.paused {
        "PAUSED".to_string()
    } else {
        format!("{:.0}x", sim.multiplier)
    };
    let fog_tag = if fog.debug_reveal_all { "LIFTED" } else { "ON" };
    let place_tag = if control.assigning_transport.is_some() {
        " | ASSIGN TRANSPORT: Click an unassigned Transport Line (Esc/RMB cancel)".to_string()
    } else if control.assigning_miner.is_some() {
        " | ASSIGN GATHERER: Click a revealed Resource Node (Esc/RMB cancel)".to_string()
    } else if control.assigning_recycling.is_some() {
        " | ASSIGN RECYCLING: Click a friendly Recycling Plant (Esc/RMB cancel)".to_string()
    } else if control.targeting_surveil.is_some() {
        " | SURVEIL: Click a location within range to launch scout orbit (Esc/RMB cancel)"
            .to_string()
    } else if let Some((group_id, sm)) = control.assigning_sector {
        let max_s = cfg.battle_groups.max_sectors_per_group;
        let orient = control.single_sector_orientation.label();
        match sm {
            SectorAssignMode::Hold => format!(
                " | BG {group_id} HOLD LINE: Click & drag 1-{max_s} sectors | [R] 1-sector: {orient} | [F] Flip facing (Esc/RMB cancel)"
            ),
            SectorAssignMode::Retreat => format!(
                " | BG {group_id} RETREAT LINE: Click & drag 1-{max_s} sectors between Hub & Hold | [R] 1-sector: {orient} | [F] Flip facing (Esc/RMB cancel)"
            ),
        }
    } else if control.placing == Some(BuildingKind::Trench) {
        if control.trench_start.is_some() {
            " | TRENCH: Move to extend, LMB finalize, RMB cancel".to_string()
        } else {
            " | TRENCH: LMB start, RMB/Esc cancel".to_string()
        }
    } else if control.placing == Some(BuildingKind::TransportLine) {
        if control.transport_line_points.is_empty() {
            " | TRANSPORT LINE: LMB start, RMB/Esc cancel".to_string()
        } else {
            " | TRANSPORT LINE: LMB lock waypoint, LMB terminus or Enter to build, RMB cancel"
                .to_string()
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
        "BLUE | Metal: {:.0}  Wire: {:.0}  Bat: {:.0}  Plates: {:.0}  Scrap: {:.0}  Ore: {:.0}  Wood: {:.0}  Ammo(L/LS/ES): {:.0}/{:.0}/{:.0} | Power: {:.0}/{:.0} | Caps W:{}/{} C:{}/{} S:{}/{} A:{}/{} | {} | FoW: {} | FPS: {:.0} | Time: {} | Seed: {}{}",
        metal,
        copper_wire,
        batteries,
        plates,
        scrap,
        ore,
        wood,
        l_ammo,
        l_shell,
        e_shell,
        power.blue_supply,
        power.blue_demand,
        w_used,
        w_cap,
        c_used,
        c_cap,
        s_used,
        s_cap,
        a_used,
        a_cap,
        mode_tag,
        fog_tag,
        fps,
        time_tag,
        rng.seed,
        place_tag,
    );
}

pub(crate) fn sync_victory_banner(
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
