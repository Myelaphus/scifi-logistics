use bevy::prelude::*;

use sim::battle_groups::{BattleGroupsState, is_combat_drone_disabled_for_bg};
use sim::config::GameConfig;
use sim::perf::{PerfCollector, PerfScope};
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
    "L", "N", "K",
];

type ArmyDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Drone,
        &'static Health,
        (Option<&'static Power>, Option<&'static Fuel>),
        Option<&'static CombatUnit>,
        (
            Has<MarkedForDecommission>,
            Has<OverCapDisabled>,
            Has<CarriedBy>,
        ),
    ),
>;

#[allow(clippy::too_many_arguments)]
pub(crate) fn sync_right_menu_panel(
    mut commands: Commands,
    time: Res<Time<Real>>,
    cfg: Res<GameConfig>,
    control: Res<PlayerControl>,
    territory: Res<TerritoryState>,
    battle_groups: Res<BattleGroupsState>,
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
    drones_q: ArmyDroneQuery,
    perf: Option<Res<PerfCollector>>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::AppUiPanels));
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
                + (control.road_chunk_size as u64).wrapping_mul(53)
                + (control.road_points.is_empty() as u64).wrapping_mul(97)
                + (cfg.buildings.warehouse.metal_cost as u64).wrapping_mul(17)
        }
        RightMenu::Army => {
            let mut bg_hash = (battle_groups.blue_groups.len() as u64)
                .wrapping_mul(31)
                .wrapping_add(battle_groups.layout_version);
            for g in &battle_groups.blue_groups {
                bg_hash = bg_hash
                    .wrapping_mul(131)
                    .wrapping_add(g.id as u64)
                    .wrapping_mul(31)
                    .wrapping_add(g.commander_count as u64)
                    .wrapping_mul(31)
                    .wrapping_add(g.command_ready as u64)
                    .wrapping_mul(31)
                    .wrapping_add(g.awaiting_commander_arrival as u64)
                    .wrapping_mul(31)
                    .wrapping_add(g.light_count as u64)
                    .wrapping_mul(31)
                    .wrapping_add(g.heavy_count as u64)
                    .wrapping_mul(31)
                    .wrapping_add(g.artillery_count as u64)
                    .wrapping_mul(31)
                    .wrapping_add(g.stance as u64)
                    .wrapping_mul(31)
                    .wrapping_add(g.hold_sector_line.len() as u64)
                    .wrapping_mul(31)
                    .wrapping_add(g.hold_single_orientation as u64)
                    .wrapping_mul(31)
                    .wrapping_add(g.hold_ew_face_north.map(|b| b as u64 + 1).unwrap_or(0))
                    .wrapping_mul(31)
                    .wrapping_add(g.hold_flip_facing as u64)
                    .wrapping_mul(31)
                    .wrapping_add(g.retreat_sector_line.len() as u64)
                    .wrapping_mul(31)
                    .wrapping_add(g.retreat_single_orientation as u64)
                    .wrapping_mul(31)
                    .wrapping_add(g.retreat_ew_face_north.map(|b| b as u64 + 1).unwrap_or(0))
                    .wrapping_mul(31)
                    .wrapping_add(g.retreat_flip_facing as u64);
                for &(c, r) in &g.hold_sector_line {
                    bg_hash = bg_hash
                        .wrapping_mul(131)
                        .wrapping_add(((c as u64) << 8) ^ (r as u64));
                }
                for &(c, r) in &g.retreat_sector_line {
                    bg_hash = bg_hash
                        .wrapping_mul(131)
                        .wrapping_add(((c as u64) << 8) ^ (r as u64));
                }
            }
            let sel_bg_bits = control
                .selected_battle_group
                .map(|id| id as u64 + 1)
                .unwrap_or(0);
            let mode_bits = match control.assigning_sector {
                None => 0u64,
                Some((gid, SectorAssignMode::Hold)) => {
                    (gid as u64) * 6 + 1 + (control.single_sector_orientation as u64) * 2
                }
                Some((gid, SectorAssignMode::Retreat)) => {
                    (gid as u64) * 6 + 2 + (control.single_sector_orientation as u64) * 2
                }
            };
            let blue_sp_bits = cfg.enemy_ai.spawner.blue_spawner_enabled as u64;
            let diff_bits = cfg.enemy_ai.difficulty as u64;
            200u64
                .wrapping_add(bg_hash.wrapping_mul(7919))
                .wrapping_add(sel_bg_bits.wrapping_mul(104_729))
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
                    BuildingKind::Road => {
                        "LMB: start/lock chunks | LMB terminus or Enter: build | [R]: 2x2/4x4 | RMB: cancel"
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
                    "Select a structure to place (1-9, 0, -, =, [, ], P, J, T, O, C, U, L, N, K)."
                        .into();
            }

            if needs_rebuild {
                commands.entity(content_root).with_children(|root| {
                    if control.placing == Some(BuildingKind::Road) {
                        spawn_section_label(
                            root,
                            "Road Chunk Size (select at start [R]):",
                            Color::srgb(0.84, 0.88, 0.96),
                        );
                        root.spawn(Node {
                            flex_direction: FlexDirection::Row,
                            column_gap: Val::Px(6.0),
                            width: Val::Percent(100.0),
                            margin: UiRect::bottom(Val::Px(4.0)),
                            ..default()
                        })
                        .with_children(|row| {
                            for sz in [RoadChunkSize::TwoByTwo, RoadChunkSize::FourByFour] {
                                let active = control.road_chunk_size == sz;
                                spawn_styled_button(
                                    row,
                                    &format!("{} Chunk", sz.label()),
                                    UiAction::SetRoadChunkSize(sz),
                                    active,
                                );
                            }
                        });
                    }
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
            let mut cmdrs = 0usize;
            let mut lights = 0usize;
            let mut ifvs = 0usize;
            let mut heavies = 0usize;
            let mut artys = 0usize;
            let mut ready = 0usize;
            let mut active_combat = 0usize;
            let mut disabled_combat = 0usize;
            for (f, d, h, (power, fuel), cu, (marked_decomm, over_cap, carried)) in drones_q.iter()
            {
                if *f != Faction::Blue || h.is_destroyed() {
                    continue;
                }
                match d.kind {
                    DroneKind::Commander => cmdrs += 1,
                    DroneKind::LightCombat => lights += 1,
                    DroneKind::Ifv => ifvs += 1,
                    DroneKind::HeavyCombat => heavies += 1,
                    DroneKind::Artillery => artys += 1,
                    _ => continue,
                }
                if is_combat_drone_disabled_for_bg(
                    h,
                    power,
                    fuel,
                    marked_decomm,
                    over_cap,
                    carried,
                    &cfg,
                ) {
                    if !marked_decomm {
                        disabled_combat += 1;
                    }
                    continue;
                }
                active_combat += 1;
                if cu.is_some_and(|c| c.ready_to_deploy) {
                    ready += 1;
                }
            }

            let bg_count = battle_groups.blue_groups.len();
            let max_groups = cfg.battle_groups.max_groups;
            let assigned_total: usize = battle_groups
                .blue_groups
                .iter()
                .map(|g| g.total_alive())
                .sum();
            let reserve_total = active_combat.saturating_sub(assigned_total);
            let reserve_str = if reserve_total > 0 {
                format!(" | Reserve: {reserve_total}")
            } else {
                String::new()
            };
            let disabled_str = if disabled_combat > 0 {
                format!(" | Disabled: {disabled_combat}")
            } else {
                String::new()
            };
            header.0 = "Army Controls".into();
            body.0 = format!(
                "Combat Drones: C:{}  L:{}  I:{}  H:{}  A:{}  (Ready: {})\nBattle Groups: {}/{}{}{}",
                cmdrs,
                lights,
                ifvs,
                heavies,
                artys,
                ready,
                bg_count,
                max_groups,
                reserve_str,
                disabled_str,
            );

            if needs_rebuild {
                let blue_spawner_on = cfg.enemy_ai.spawner.blue_spawner_enabled;
                let diff_lbl = cfg.enemy_ai.difficulty.label();
                let bg_cap = cfg.battle_groups.total_capacity();
                let max_sec = cfg.battle_groups.max_sectors_per_group;
                let selected_bg = control
                    .selected_battle_group
                    .and_then(|gid| battle_groups.group(Faction::Blue, gid));
                commands.entity(content_root).with_children(|root| {
                    spawn_section_label(
                        root,
                        "Battle Groups (Select for stance & sectors):",
                        Color::srgb(0.45, 0.92, 0.88),
                    );
                    if battle_groups.blue_groups.is_empty() {
                        spawn_disabled_button(root, "No Battle Groups yet");
                    } else {
                        root.spawn(Node {
                            flex_wrap: FlexWrap::Wrap,
                            column_gap: Val::Px(4.0),
                            row_gap: Val::Px(4.0),
                            ..default()
                        })
                        .with_children(|row| {
                            for g in &battle_groups.blue_groups {
                                let is_sel = control.selected_battle_group == Some(g.id);
                                let lock = if g.command_ready { "" } else { "!" };
                                let lbl =
                                    format!("BG {}{} ({}/{})", g.id, lock, g.total_alive(), bg_cap);
                                spawn_styled_button(
                                    row,
                                    &lbl,
                                    UiAction::SelectBattleGroup(g.id),
                                    is_sel,
                                );
                            }
                        });
                    }

                    if let Some(g) = selected_bg {
                        let blue_fwd = territory.blue_front.normalized_front_dir();
                        let enemy_hub = territory.red_front.hub_pos;
                        let hold_res = battle_groups.resolve_group_line(
                            Faction::Blue,
                            g.id,
                            false,
                            enemy_hub,
                            blue_fwd,
                            &cfg,
                        );
                        let ret_res = battle_groups.resolve_group_line(
                            Faction::Blue,
                            g.id,
                            true,
                            enemy_hub,
                            blue_fwd,
                            &cfg,
                        );
                        let hold_len = g.hold_sector_line.len();
                        let ret_len = g.retreat_sector_line.len();
                        let hold_auto_corner = hold_res.as_ref().is_some_and(|r| r.is_auto_corner);
                        let ret_auto_corner = ret_res.as_ref().is_some_and(|r| r.is_auto_corner);
                        let hold_locked_corner =
                            hold_res.as_ref().is_some_and(|r| r.is_locked_corner);
                        let ret_locked_corner =
                            ret_res.as_ref().is_some_and(|r| r.is_locked_corner);
                        let hold_face_lbl = hold_res
                            .as_ref()
                            .map(|r| {
                                if r.has_horizontal {
                                    if r.ew_normal.y >= 0.0 { "N" } else { "S" }
                                } else if r.ns_normal.x >= 0.0 {
                                    "E"
                                } else {
                                    "W"
                                }
                            })
                            .unwrap_or("E");
                        let ret_face_lbl = ret_res
                            .as_ref()
                            .map(|r| {
                                if r.has_horizontal {
                                    if r.ew_normal.y >= 0.0 { "N" } else { "S" }
                                } else if r.ns_normal.x >= 0.0 {
                                    "E"
                                } else {
                                    "W"
                                }
                            })
                            .unwrap_or("E");

                        let hold_txt = if hold_len == 0 {
                            "Unset".to_string()
                        } else if hold_len == 1 && hold_auto_corner {
                            format!("1s (L, {hold_face_lbl})")
                        } else if hold_len == 1 {
                            format!(
                                "1s ({}, {hold_face_lbl})",
                                g.hold_single_orientation.label()
                            )
                        } else {
                            format!("{hold_len}s ({hold_face_lbl})")
                        };
                        let ret_txt = if ret_len == 0 {
                            "Unset".to_string()
                        } else if ret_len == 1 && ret_auto_corner {
                            format!("1s (L, {ret_face_lbl})")
                        } else if ret_len == 1 {
                            format!(
                                "1s ({}, {ret_face_lbl})",
                                g.retreat_single_orientation.label()
                            )
                        } else {
                            format!("{ret_len}s ({ret_face_lbl})")
                        };
                        let detail = format!(
                            "BG {} (C:{}/{} L:{}/{} I:{}/{} H:{}/{} A:{}/{}) | Stance: {} | Hold: {} | Retreat: {}",
                            g.id,
                            g.commander_count,
                            cfg.battle_groups.max_commanders,
                            g.light_count,
                            cfg.battle_groups.max_light_combat,
                            g.ifv_count,
                            cfg.battle_groups.max_ifv,
                            g.heavy_count,
                            cfg.battle_groups.max_heavy_combat,
                            g.artillery_count,
                            cfg.battle_groups.max_artillery,
                            g.stance.label(),
                            hold_txt,
                            ret_txt,
                        );
                        spawn_section_label(root, &detail, Color::srgb(0.76, 0.94, 0.92));

                        if g.mounting_for_column {
                            spawn_section_label(
                                root,
                                "Mounting Light Combat squads into IFVs before column march...",
                                Color::srgb(0.45, 0.95, 0.72),
                            );
                        }

                        if !g.command_ready {
                            let lock_msg = if g.commander_count == 0 {
                                "Orders Locked: Commander destroyed (defending in place until replacement reaches sector)"
                            } else {
                                "Orders Locked: Replacement Commander en route to sector"
                            };
                            spawn_section_label(root, lock_msg, Color::srgb(1.0, 0.48, 0.36));
                        }

                        spawn_section_label(root, "Movement Stance:", Color::srgb(1.0, 0.80, 0.45));
                        root.spawn(Node {
                            flex_wrap: FlexWrap::Wrap,
                            column_gap: Val::Px(4.0),
                            row_gap: Val::Px(4.0),
                            ..default()
                        })
                        .with_children(|row| {
                            for &stance in &MovementStance::ALL {
                                if g.command_ready {
                                    spawn_styled_button(
                                        row,
                                        stance.label(),
                                        UiAction::SetBattleGroupStance(g.id, stance),
                                        g.stance == stance,
                                    );
                                } else {
                                    spawn_disabled_button(row, stance.label());
                                }
                            }
                        });

                        let picking_hold =
                            control.assigning_sector == Some((g.id, SectorAssignMode::Hold));
                        let picking_retreat =
                            control.assigning_sector == Some((g.id, SectorAssignMode::Retreat));
                        root.spawn(Node {
                            flex_wrap: FlexWrap::Wrap,
                            column_gap: Val::Px(4.0),
                            row_gap: Val::Px(4.0),
                            ..default()
                        })
                        .with_children(|row| {
                            if !g.command_ready {
                                spawn_disabled_button(row, "Set Hold Location");
                                spawn_disabled_button(row, "Set Retreat Location");
                                return;
                            }
                            let hold_btn_lbl = if picking_hold {
                                format!("Draw Hold (1-{max_sec})...")
                            } else {
                                "Set Hold Location".to_string()
                            };
                            spawn_styled_button(
                                row,
                                &hold_btn_lbl,
                                UiAction::StartAssignHoldSector(g.id),
                                picking_hold,
                            );
                            if hold_len == 1 && !hold_locked_corner {
                                let orient_lbl =
                                    format!("Hold: {}", g.hold_single_orientation.label());
                                spawn_styled_button(
                                    row,
                                    &orient_lbl,
                                    UiAction::ToggleHoldOrientation(g.id),
                                    false,
                                );
                            }
                            if hold_len > 0 && !hold_locked_corner {
                                let face_btn = format!("Hold Face: {hold_face_lbl}");
                                spawn_styled_button(
                                    row,
                                    &face_btn,
                                    UiAction::FlipHoldFacing(g.id),
                                    false,
                                );
                            }
                            if hold_len > 0 {
                                spawn_styled_button(
                                    row,
                                    "Clear Hold",
                                    UiAction::ClearHoldSector(g.id),
                                    false,
                                );
                            }
                            if hold_len > 0 {
                                let ret_btn_lbl = if picking_retreat {
                                    format!("Draw Retreat (1-{max_sec})...")
                                } else {
                                    "Set Retreat Location".to_string()
                                };
                                spawn_styled_button(
                                    row,
                                    &ret_btn_lbl,
                                    UiAction::StartAssignRetreatSector(g.id),
                                    picking_retreat,
                                );
                                if ret_len == 1 && !ret_locked_corner {
                                    let ret_orient_lbl = format!(
                                        "Retreat: {}",
                                        g.retreat_single_orientation.label()
                                    );
                                    spawn_styled_button(
                                        row,
                                        &ret_orient_lbl,
                                        UiAction::ToggleRetreatOrientation(g.id),
                                        false,
                                    );
                                }
                                if ret_len > 0 && !ret_locked_corner {
                                    let face_btn = format!("Retreat Face: {ret_face_lbl}");
                                    spawn_styled_button(
                                        row,
                                        &face_btn,
                                        UiAction::FlipRetreatFacing(g.id),
                                        false,
                                    );
                                }
                                if ret_len > 0 {
                                    spawn_styled_button(
                                        row,
                                        "Clear Retreat",
                                        UiAction::ClearRetreatSector(g.id),
                                        false,
                                    );
                                }
                            } else {
                                spawn_disabled_button(row, "Set Retreat Location");
                            }
                        });
                    }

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
