use bevy::prelude::*;

use sim::config::GameConfig;
use sim::fog::FogOfWar;
use sim::map::{
    compute_trench_line, is_trench_cell_blocked, overlaps_box_footprint, snap_building_to_grid,
    snap_to_build_grid, spawn_construction_site, spawn_construction_site_with_rotation,
};
use sim::types::*;

use crate::{PlayerControl, RightMenu};

pub(crate) fn handle_hotkeys(
    keys: Res<ButtonInput<KeyCode>>,
    mut control: ResMut<PlayerControl>,
    mut sim: ResMut<SimSpeed>,
) {
    if keys.just_pressed(KeyCode::Escape) {
        if control.placing.is_some()
            || control.trench_start.is_some()
            || control.assigning_transport.is_some()
            || control.assigning_miner.is_some()
        {
            control.placing = None;
            control.trench_start = None;
            control.assigning_transport = None;
            control.assigning_miner = None;
        } else {
            control.open_menu = None;
        }
    }
    if keys.just_pressed(KeyCode::KeyB) {
        control.open_menu = if control.open_menu == Some(RightMenu::Buildings) {
            None
        } else {
            Some(RightMenu::Buildings)
        };
    }
    if keys.just_pressed(KeyCode::KeyG) {
        control.open_menu = if control.open_menu == Some(RightMenu::Army) {
            None
        } else {
            Some(RightMenu::Army)
        };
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

type InputDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static BodyRadius,
        Option<&'static mut WorkerTask>,
    ),
    (With<Drone>, Without<HubState>),
>;

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_world_mouse_input(
    mut commands: Commands,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    cfg: Res<GameConfig>,
    fog: Res<FogOfWar>,
    mut control: ResMut<PlayerControl>,
    mut queue_counter: ResMut<BuildQueueCounter>,
    mut hubs_q: Query<(Entity, &Faction, &Transform, &BodyRadius, &mut HubState), With<Drone>>,
    bldgs_q: Query<(Entity, &Faction, &Building, &Transform, &BodyRadius)>,
    sites_q: Query<(Entity, &Faction, &ConstructionSite, &Transform, &BodyRadius)>,
    mut drones_q: InputDroneQuery,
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
                let solid_obstacles: Vec<(Vec2, f32)> =
                    ores_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
                        .chain(scraps_q.iter().map(|(_, tf, _)| {
                            (tf.translation.truncate(), cfg.map.scrap_heap_radius)
                        }))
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
        if let Some(sel) = control.selected
            && let Ok((_, faction, _, _, mut hub)) = hubs_q.get_mut(sel)
            && *faction == Faction::Blue
            && hub.mode == HubMode::Vehicle
        {
            hub.move_target = Some(wpos);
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
                    commands
                        .entity(transport_e)
                        .try_insert(TransportAssignment {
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
                .chain(sites_q.iter().map(|(_, _, s, tf, _)| {
                    (tf.translation.truncate(), s.kind.half_extents(&cfg))
                }));
            let blocked = overlaps_box_footprint(snapped, half, circle_obstacles, box_obstacles);
            if blocked {
                return;
            }
            spawn_construction_site(
                &mut commands,
                &cfg,
                &mut queue_counter,
                Faction::Blue,
                kind,
                snapped,
            );
            let keep_placing =
                keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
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
