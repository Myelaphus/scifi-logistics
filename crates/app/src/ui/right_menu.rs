use bevy::prelude::*;

use sim::config::GameConfig;
use sim::territory::TerritoryState;
use sim::types::*;

use crate::ui::hud::spawn_styled_button;
use crate::ui::{
    ButtonBaseColor, RightMenuBodyText, RightMenuContentRoot, RightMenuHeaderText,
    RightMenuPanelRoot, RightMenuUiTracker, TaskbarMenuButton, UiAction,
};
use crate::{PlayerControl, RightMenu, SectorAssignMode};

const BUILD_HOTKEYS: [&str; BuildingKind::ALL.len()] = [
    "1", "2", "3", "4", "6", "7", "8", "9", "0", "-", "=", "[", "]", "P", "J", "T", "O", "C", "U",
    "L", "N",
];

#[allow(clippy::too_many_arguments)]
pub(crate) fn sync_right_menu_panel(
    mut commands: Commands,
    time: Res<Time<Real>>,
    cfg: Res<GameConfig>,
    control: Res<PlayerControl>,
    territory: Res<TerritoryState>,
    mut tracker: ResMut<RightMenuUiTracker>,
    mut panel_q: Query<&mut Node, With<RightMenuPanelRoot>>,
    mut header_q: Query<&mut Text, (With<RightMenuHeaderText>, Without<RightMenuBodyText>)>,
    mut body_q: Query<&mut Text, (With<RightMenuBodyText>, Without<RightMenuHeaderText>)>,
    content_root_q: Query<(Entity, Option<&Children>), With<RightMenuContentRoot>>,
    mut taskbar_q: Query<(
        &TaskbarMenuButton,
        &bevy::picking::hover::Hovered,
        &mut ButtonBaseColor,
        &mut BackgroundColor,
    )>,
    drones_q: Query<(&Faction, &Drone, &Health, Option<&CombatUnit>)>,
) {
    let Ok(mut panel_node) = panel_q.single_mut() else {
        return;
    };
    let Ok(mut header) = header_q.single_mut() else {
        return;
    };
    let Ok(mut body) = body_q.single_mut() else {
        return;
    };
    let Ok((content_root, children)) = content_root_q.single() else {
        return;
    };

    // Keep bottom taskbar menu buttons visually highlighted when their menu is open
    for (btn, hovered, mut base, mut bg) in taskbar_q.iter_mut() {
        let is_active = control.open_menu == Some(btn.0);
        let desired = if is_active {
            Color::srgb(0.22, 0.52, 0.84)
        } else {
            Color::srgb(0.18, 0.22, 0.30)
        };
        if base.0 != desired {
            base.0 = desired;
            if hovered.get() {
                let s = desired.to_srgba();
                bg.0 = Color::srgb(
                    (s.red + 0.14).min(1.0),
                    (s.green + 0.14).min(1.0),
                    (s.blue + 0.14).min(1.0),
                );
            } else {
                bg.0 = desired;
            }
        }
    }

    let open = control.open_menu;
    let desired_display = if open.is_some() {
        Display::Flex
    } else {
        Display::None
    };
    if panel_node.display != desired_display {
        panel_node.display = desired_display;
    }

    let Some(menu) = open else {
        tracker.last_menu = None;
        return;
    };

    tracker.refresh_timer += time.delta_secs();

    let sig: u64 = match menu {
        RightMenu::Buildings => {
            100 + control.placing.map(|k| k as u64 + 1).unwrap_or(0)
                + (cfg.buildings.warehouse.metal_cost as u64).wrapping_mul(17)
        }
        RightMenu::Army => {
            let mut hold_hash = territory.blue_front.hold_sector_line.len() as u64;
            for &(c, r) in &territory.blue_front.hold_sector_line {
                hold_hash = hold_hash
                    .wrapping_mul(131)
                    .wrapping_add(((c as u64) << 8) ^ (r as u64));
            }
            let mut ret_hash = territory.blue_front.retreat_sector_line.len() as u64;
            for &(c, r) in &territory.blue_front.retreat_sector_line {
                ret_hash = ret_hash
                    .wrapping_mul(131)
                    .wrapping_add(((c as u64) << 8) ^ (r as u64));
            }
            let mode_bits = match control.assigning_sector {
                None => 0u64,
                Some(SectorAssignMode::Hold) => 1,
                Some(SectorAssignMode::Retreat) => 2,
            };
            let blue_sp_bits = cfg.enemy_ai.spawner.blue_spawner_enabled as u64;
            let diff_bits = cfg.enemy_ai.difficulty as u64;
            200u64
                .wrapping_add((territory.blue_front.formation as u64).wrapping_mul(31))
                .wrapping_add((territory.blue_front.stance as u64).wrapping_mul(997))
                .wrapping_add(hold_hash.wrapping_mul(7919))
                .wrapping_add(ret_hash.wrapping_mul(104_729))
                .wrapping_add(mode_bits.wrapping_mul(1_000_003))
                .wrapping_add(blue_sp_bits.wrapping_mul(7_999_999))
                .wrapping_add(diff_bits.wrapping_mul(15_999_991))
        }
    };

    let needs_rebuild = tracker.last_menu != Some(menu) || tracker.last_signature != sig;
    if !needs_rebuild && tracker.refresh_timer < 0.20 {
        return;
    }
    tracker.refresh_timer = 0.0;

    if needs_rebuild {
        tracker.last_menu = Some(menu);
        tracker.last_signature = sig;
        if let Some(kids) = children {
            for kid in kids.iter() {
                commands.entity(kid).try_despawn();
            }
        }
    }

    match menu {
        RightMenu::Buildings => {
            header.0 = "Buildings".into();
            if let Some(kind) = control.placing {
                let hint = match kind {
                    BuildingKind::WaterPump => {
                        "Place straddling a lake shoreline (1 land + 1 water) | RMB/Esc: cancel"
                    }
                    BuildingKind::Pipe => {
                        "LMB: start/lock waypoints | LMB terminus or Enter: build | RMB: cancel"
                    }
                    BuildingKind::PowerPole => {
                        "LMB: place poles within wire range | LMB last or Enter: build | RMB: cancel"
                    }
                    BuildingKind::Pumpjack => {
                        "Place directly on a 1x1 Oil Well tile | RMB/Esc: cancel"
                    }
                    _ => "Left-click to place (Shift: multi) | RMB/Esc: cancel",
                };
                let stats = kind.stats(&cfg);
                let cost_str = if stats.copper_wire_cost > 0.0 {
                    format!("{:.0}m, {:.0}w", stats.metal_cost, stats.copper_wire_cost)
                } else {
                    format!("{:.0}m", stats.metal_cost)
                };
                body.0 = format!("Placing: {} ({})\n{}", kind.label(), cost_str, hint);
            } else {
                body.0 =
                    "Select a structure to place (1-9, 0, -, =, [, ], P, J, T, O, C, U, L, N)."
                        .into();
            }

            if needs_rebuild {
                commands.entity(content_root).with_children(|root| {
                    for (idx, &kind) in BuildingKind::ALL.iter().enumerate() {
                        let hotkey = BUILD_HOTKEYS.get(idx).copied().unwrap_or("?");
                        let stats = kind.stats(&cfg);
                        let cost_str = if stats.copper_wire_cost > 0.0 {
                            format!(
                                "{}m, {}w",
                                stats.metal_cost as i32, stats.copper_wire_cost as i32
                            )
                        } else {
                            format!("{}m", stats.metal_cost as i32)
                        };
                        let label = format!("[{}] {} ({})", hotkey, kind.label(), cost_str);
                        let active = control.placing == Some(kind);
                        spawn_full_width_button(root, &label, UiAction::SelectBuild(kind), active);
                    }
                    if control.placing.is_some() {
                        spawn_full_width_button(
                            root,
                            "Cancel Placement [Esc]",
                            UiAction::CancelPlacement,
                            false,
                        );
                    }
                });
            }
        }
        RightMenu::Army => {
            let mut lights = 0usize;
            let mut heavies = 0usize;
            let mut artys = 0usize;
            let mut ready = 0usize;
            for (f, d, h, cu) in drones_q.iter() {
                if *f != Faction::Blue || h.is_destroyed() {
                    continue;
                }
                match d.kind {
                    DroneKind::LightCombat => lights += 1,
                    DroneKind::HeavyCombat => heavies += 1,
                    DroneKind::Artillery => artys += 1,
                    _ => continue,
                }
                if cu.is_some_and(|c| c.ready_to_deploy) {
                    ready += 1;
                }
            }

            let cur_form = territory.blue_front.formation;
            let cur_stance = territory.blue_front.stance;
            let hold_len = territory.blue_front.hold_sector_line.len();
            let retreat_len = territory.blue_front.retreat_sector_line.len();
            let hold_lbl = if hold_len == 0 {
                "Default (in place)".to_string()
            } else if hold_len == 1 {
                "1 sector".to_string()
            } else {
                format!("{hold_len} sectors")
            };
            let ret_lbl = if retreat_len == 0 {
                "Default (Hub)".to_string()
            } else if retreat_len == 1 {
                "1 sector".to_string()
            } else {
                format!("{retreat_len} sectors")
            };
            header.0 = "Army Controls".into();
            body.0 = format!(
                "Combat Drones: L:{}  H:{}  A:{}  (Ready: {})\nFormation: {} | Stance: {}\nHold Line: {} | Retreat Line: {}",
                lights,
                heavies,
                artys,
                ready,
                cur_form.label(),
                cur_stance.label(),
                hold_lbl,
                ret_lbl,
            );

            if needs_rebuild {
                let picking_hold = control.assigning_sector == Some(SectorAssignMode::Hold);
                let picking_retreat = control.assigning_sector == Some(SectorAssignMode::Retreat);
                let blue_spawner_on = cfg.enemy_ai.spawner.blue_spawner_enabled;
                let diff_lbl = cfg.enemy_ai.difficulty.label();
                commands.entity(content_root).with_children(|root| {
                    spawn_section_label(
                        root,
                        "Formation (Army Shape):",
                        Color::srgb(0.68, 0.82, 0.96),
                    );
                    root.spawn(Node {
                        flex_wrap: FlexWrap::Wrap,
                        column_gap: Val::Px(4.0),
                        row_gap: Val::Px(4.0),
                        ..default()
                    })
                    .with_children(|row| {
                        for &fmt in &PerimeterFormation::ALL {
                            spawn_styled_button(
                                row,
                                fmt.label(),
                                UiAction::SetPerimeterFormation(fmt),
                                cur_form == fmt,
                            );
                        }
                    });

                    spawn_section_label(root, "Movement Stance:", Color::srgb(1.0, 0.80, 0.45));
                    root.spawn(Node {
                        flex_wrap: FlexWrap::Wrap,
                        column_gap: Val::Px(4.0),
                        row_gap: Val::Px(4.0),
                        ..default()
                    })
                    .with_children(|row| {
                        for &stance in &MovementStance::ALL {
                            spawn_styled_button(
                                row,
                                stance.label(),
                                UiAction::SetMovementStance(stance),
                                cur_stance == stance,
                            );
                        }
                    });

                    spawn_section_label(
                        root,
                        "Sector Assignment (Click & drag on map):",
                        Color::srgb(0.45, 0.92, 0.88),
                    );
                    root.spawn(Node {
                        flex_wrap: FlexWrap::Wrap,
                        column_gap: Val::Px(4.0),
                        row_gap: Val::Px(4.0),
                        ..default()
                    })
                    .with_children(|row| {
                        let hold_btn_lbl = if picking_hold {
                            "Draw Hold Line..."
                        } else {
                            "Set Hold Location"
                        };
                        spawn_styled_button(
                            row,
                            hold_btn_lbl,
                            UiAction::StartAssignHoldSector,
                            picking_hold,
                        );
                        if hold_len > 0 {
                            spawn_styled_button(
                                row,
                                "Clear Hold",
                                UiAction::ClearHoldSector,
                                false,
                            );
                        }
                        if hold_len > 0 {
                            let ret_btn_lbl = if picking_retreat {
                                "Draw Retreat Line..."
                            } else {
                                "Set Retreat Location"
                            };
                            spawn_styled_button(
                                row,
                                ret_btn_lbl,
                                UiAction::StartAssignRetreatSector,
                                picking_retreat,
                            );
                            if retreat_len > 0 {
                                spawn_styled_button(
                                    row,
                                    "Clear Retreat",
                                    UiAction::ClearRetreatSector,
                                    false,
                                );
                            }
                        } else {
                            spawn_disabled_button(row, "Set Retreat Location");
                        }
                    });

                    spawn_section_label(
                        root,
                        "Testing (Shares AI Difficulty):",
                        Color::srgb(0.75, 0.72, 0.96),
                    );
                    root.spawn(Node {
                        flex_wrap: FlexWrap::Wrap,
                        column_gap: Val::Px(4.0),
                        row_gap: Val::Px(4.0),
                        ..default()
                    })
                    .with_children(|row| {
                        let lbl = if blue_spawner_on {
                            format!("Blue Spawner: ON ({diff_lbl})")
                        } else {
                            format!("Blue Spawner: OFF ({diff_lbl})")
                        };
                        spawn_styled_button(
                            row,
                            &lbl,
                            UiAction::ToggleBlueSpawner,
                            blue_spawner_on,
                        );
                    });
                });
            }
        }
    }
}

fn spawn_disabled_button(parent: &mut ChildSpawnerCommands, label: &str) {
    parent
        .spawn((
            Node {
                padding: UiRect::axes(Val::Px(8.0), Val::Px(4.0)),
                ..default()
            },
            BackgroundColor(Color::srgb(0.12, 0.14, 0.19)),
        ))
        .with_children(|b| {
            b.spawn((
                Text::new(label.to_string()),
                TextFont {
                    font_size: FontSize::Px(11.5),
                    ..default()
                },
                TextColor(Color::srgb(0.45, 0.48, 0.56)),
            ));
        });
}

fn spawn_section_label(parent: &mut ChildSpawnerCommands, title: &str, color: Color) {
    parent.spawn((
        Node {
            width: Val::Percent(100.0),
            margin: UiRect::top(Val::Px(4.0)),
            ..default()
        },
        Text::new(title.to_string()),
        TextFont {
            font_size: FontSize::Px(12.0),
            ..default()
        },
        TextColor(color),
    ));
}

fn spawn_full_width_button(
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
            bevy::picking::hover::Hovered::default(),
            Node {
                width: Val::Percent(100.0),
                padding: UiRect::axes(Val::Px(8.0), Val::Px(4.0)),
                justify_content: JustifyContent::FlexStart,
                ..default()
            },
            BackgroundColor(bg),
        ))
        .with_children(|b| {
            b.spawn((
                Text::new(label.to_string()),
                TextFont {
                    font_size: FontSize::Px(12.0),
                    ..default()
                },
                TextColor(Color::WHITE),
            ));
        });
}
