use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

use sim::battle_groups::{
    BattleGroupsState, extend_sector_draft_orthogonally, is_sector_known_majority_lake,
    is_valid_retreat_sector, sector_cell_for_pos,
};
use sim::config::GameConfig;
use sim::flight::{dispatch_surveillance_mission, resolve_aerial_return_pos};
use sim::fluids::{NetFluid, PipeFluidPreview, fixed_building_fluid, resolve_pumpjack_placement};
use sim::fog::FogOfWar;
use sim::map::{
    build_grid_to_world, build_road_cells, build_transport_line_cells,
    compute_best_road_chunk_segment, compute_best_transport_line_segment, compute_trench_line,
    expand_road_chunk_cells, is_trench_cell_blocked, overlaps_box_footprint, snap_building_to_grid,
    snap_cell_to_road_chunk, snap_to_build_grid, spawn_construction_site,
    spawn_construction_site_with_rotation, spawn_pipe_site, spawn_power_pole_site,
    spawn_pumpjack_site, spawn_road_site, spawn_transport_line_site, spawn_water_pump_site,
    world_to_build_grid,
};
use sim::nav::NavGrid;
use sim::perf::{PerfCollector, PerfScope};
use sim::territory::TerritoryState;
use sim::types::*;
use sim::water::{footprint_grid_cells, resolve_water_pump_placement};

use crate::{
    PlayerControl, RightMenu, SectorAssignMode, TransportLineEndpoints, TransportLineExtend,
    TransportLineExtendEnd,
};

pub(crate) fn handle_hotkeys(
    keys: Res<ButtonInput<KeyCode>>,
    perf: Option<Res<PerfCollector>>,
    mut control: ResMut<PlayerControl>,
    mut sim: ResMut<SimSpeed>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::AppUiInput));
    if keys.just_pressed(KeyCode::Escape) {
        if control.placing.is_some()
            || control.trench_start.is_some()
            || !control.transport_line_points.is_empty()
            || control.extending_transport_line.is_some()
            || !control.pipe_points.is_empty()
            || !control.road_points.is_empty()
            || !control.power_pole_points.is_empty()
            || control.power_pole_anchor_existing.is_some()
            || control.assigning_transport.is_some()
            || control.assigning_miner.is_some()
            || control.assigning_recycling.is_some()
            || control.targeting_surveil.is_some()
            || control.assigning_sector.is_some()
        {
            control.placing = None;
            control.trench_start = None;
            control.transport_line_points.clear();
            control.extending_transport_line = None;
            control.pipe_points.clear();
            control.road_points.clear();
            control.power_pole_points.clear();
            control.power_pole_anchor_existing = None;
            control.assigning_transport = None;
            control.assigning_miner = None;
            control.assigning_recycling = None;
            control.targeting_surveil = None;
            control.assigning_sector = None;
            control.sector_line_draft.clear();
            control.sector_flip_facing = false;
        } else {
            control.open_menu = None;
            control.selected = None;
        }
    }
    if keys.just_pressed(KeyCode::KeyB) {
        control.open_menu = if control.open_menu == Some(RightMenu::Buildings) {
            None
        } else {
            Some(RightMenu::Buildings)
        };
        control.assigning_sector = None;
        control.sector_line_draft.clear();
        control.sector_flip_facing = false;
    }
    if keys.just_pressed(KeyCode::KeyG) {
        control.open_menu = if control.open_menu == Some(RightMenu::Army) {
            control.assigning_sector = None;
            control.sector_line_draft.clear();
            control.sector_flip_facing = false;
            None
        } else {
            Some(RightMenu::Army)
        };
    }
    if keys.just_pressed(KeyCode::KeyR) && control.assigning_sector.is_some() {
        // Cycle 90° through all 4 cardinal facings:
        // (N/S, false) -> (E/W, false) -> (N/S, true) -> (E/W, true) -> (N/S, false)
        if control.single_sector_orientation == sim::battle_groups::SectorLineOrientation::EastWest
        {
            control.sector_flip_facing = !control.sector_flip_facing;
        }
        control.single_sector_orientation = control.single_sector_orientation.toggle();
    }
    if keys.just_pressed(KeyCode::KeyR)
        && control.placing == Some(BuildingKind::Road)
        && control.road_points.is_empty()
    {
        control.road_chunk_size = control.road_chunk_size.toggle();
    }
    if keys.just_pressed(KeyCode::KeyF) && control.assigning_sector.is_some() {
        control.sector_flip_facing = !control.sector_flip_facing;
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
        (KeyCode::Digit6, BuildingKind::RepairStation),
        (KeyCode::Digit7, BuildingKind::AmmoDepot),
        (KeyCode::Digit8, BuildingKind::ParkingStation),
        (KeyCode::Digit9, BuildingKind::RecyclingPlant),
        (KeyCode::Digit0, BuildingKind::Trench),
        (KeyCode::Minus, BuildingKind::SupplyCache),
        (KeyCode::Equal, BuildingKind::TransportLine),
        (KeyCode::BracketLeft, BuildingKind::WaterPump),
        (KeyCode::BracketRight, BuildingKind::Pipe),
        (KeyCode::KeyP, BuildingKind::PowerPole),
        (KeyCode::KeyJ, BuildingKind::Pumpjack),
        (KeyCode::KeyT, BuildingKind::StorageTank),
        (KeyCode::KeyO, BuildingKind::OilRefinery),
        (KeyCode::KeyC, BuildingKind::ChemicalPlant),
        (KeyCode::KeyU, BuildingKind::FuelingStation),
        (KeyCode::KeyL, BuildingKind::LaunchStation),
        (KeyCode::KeyN, BuildingKind::DroneCenter),
        (KeyCode::KeyK, BuildingKind::Road),
    ];
    for (kc, kind) in build_keys {
        if keys.just_pressed(kc) {
            control.placing = Some(kind);
            control.trench_start = None;
            control.transport_line_points.clear();
            control.extending_transport_line = None;
            control.pipe_points.clear();
            control.road_points.clear();
            control.power_pole_points.clear();
            control.power_pole_anchor_existing = None;
            control.assigning_transport = None;
            control.assigning_miner = None;
            control.assigning_recycling = None;
            control.targeting_surveil = None;
            control.assigning_sector = None;
            control.sector_line_draft.clear();
            control.sector_flip_facing = false;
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
        Option<&'static TransportAssignment>,
        Option<&'static RecyclingAssignment>,
        (
            &'static Health,
            Option<&'static Power>,
            Has<UnlimitedSupplies>,
            Option<&'static mut AerialFlight>,
            Option<&'static mut AerialTask>,
        ),
    ),
    (With<Drone>, Without<HubState>, Without<EmbarkedIn>),
>;

type InputBuildingQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static BodyRadius,
        Option<&'static BodyHalfExtents>,
        Option<&'static mut TransportLineTile>,
        Option<&'static PipeTile>,
        Option<&'static mut PowerPoleNode>,
    ),
    Without<ConstructionSite>,
>;

type InputSiteQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static ConstructionSite,
        &'static Transform,
        &'static BodyRadius,
        Option<&'static BodyHalfExtents>,
        Option<&'static mut TransportLineTile>,
        Option<&'static PipeTile>,
        Option<&'static mut PowerPoleNode>,
    ),
    Without<Building>,
>;

#[derive(SystemParam)]
pub(crate) struct InputWorldNodes<'w, 's> {
    ores_q: Query<'w, 's, (Entity, &'static Transform, &'static BodyRadius), With<OreDeposit>>,
    scraps_q: Query<'w, 's, (Entity, &'static Transform, &'static BodyRadius), With<ScrapHeap>>,
    forests_q: Query<
        'w,
        's,
        (
            Entity,
            &'static Transform,
            &'static BodyRadius,
            &'static ForestTile,
        ),
    >,
    waters_q: Query<'w, 's, (Entity, &'static Transform, &'static WaterTile)>,
    oil_wells_q: Query<
        'w,
        's,
        (
            Entity,
            &'static Transform,
            &'static BodyRadius,
            &'static OilWell,
        ),
    >,
    piles_q: Query<'w, 's, (Entity, &'static Transform, &'static BodyRadius), With<ResourcePile>>,
    pipe_net: Res<'w, PipeNetworkState>,
    fluid_storage_q: Query<'w, 's, &'static FluidStorage, With<Building>>,
    nav: Option<Res<'w, NavGrid>>,
    terrain: Option<Res<'w, sim::cliffs::TerrainElevation>>,
    perf: Option<Res<'w, PerfCollector>>,
}

fn build_blue_pipe_preview(
    bldgs_q: &InputBuildingQuery,
    sites_q: &InputSiteQuery,
    nodes: &InputWorldNodes,
    cfg: &GameConfig,
) -> (HashSet<(i32, i32)>, PipeFluidPreview) {
    let mut existing_pipes: HashSet<(i32, i32)> = HashSet::new();
    let mut endpoint_fluids: HashMap<(i32, i32), FluidKind> = HashMap::new();

    for (be, f, b, tf, _, half_opt, _, pipe_opt, _) in bldgs_q.iter() {
        if *f != Faction::Blue {
            continue;
        }
        if b.kind == BuildingKind::Pipe {
            let cell = pipe_opt
                .map(|p| p.cell)
                .unwrap_or_else(|| world_to_build_grid(tf.translation.truncate(), cfg));
            existing_pipes.insert(cell);
        } else if let Some(fl) = fixed_building_fluid(b.kind, nodes.fluid_storage_q.get(be).ok()) {
            let half = half_opt
                .map(|h| h.0)
                .unwrap_or_else(|| b.kind.half_extents(cfg));
            for c in footprint_grid_cells(tf.translation.truncate(), half, cfg) {
                endpoint_fluids.insert(c, fl);
            }
        }
    }

    for (_, f, s, tf, _, half_opt, _, pipe_opt, _) in sites_q.iter() {
        if *f != Faction::Blue || s.cancelled {
            continue;
        }
        if s.kind == BuildingKind::Pipe {
            let cell = pipe_opt
                .map(|p| p.cell)
                .unwrap_or_else(|| world_to_build_grid(tf.translation.truncate(), cfg));
            existing_pipes.insert(cell);
        } else if let Some(fl) = fixed_building_fluid(s.kind, None) {
            let half = half_opt
                .map(|h| h.0)
                .unwrap_or_else(|| s.kind.half_extents(cfg));
            for c in footprint_grid_cells(tf.translation.truncate(), half, cfg) {
                endpoint_fluids.insert(c, fl);
            }
        }
    }

    let preview = PipeFluidPreview::build(&existing_pipes, &nodes.pipe_net, endpoint_fluids);
    (existing_pipes, preview)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_world_mouse_input(
    mut commands: Commands,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    cfg: Res<GameConfig>,
    fog: Res<FogOfWar>,
    territory: Res<TerritoryState>,
    mut battle_groups: ResMut<BattleGroupsState>,
    mut control: ResMut<PlayerControl>,
    mut queue_counter: ResMut<BuildQueueCounter>,
    mut line_counter: ResMut<TransportLineCounter>,
    mut hubs_q: Query<(Entity, &Faction, &Transform, &BodyRadius, &mut HubState), With<Drone>>,
    mut bldgs_q: InputBuildingQuery,
    mut sites_q: InputSiteQuery,
    mut drones_q: InputDroneQuery,
    nodes: InputWorldNodes,
) {
    let _perf = nodes
        .perf
        .as_deref()
        .map(|p| p.scope(PerfScope::AppUiInput));
    // Interactive click-and-drag contiguous (no-diagonal) 1..=3 sector Hold / Retreat drawing
    // for a specific Blue Battle Group:
    // - Hold LMB and drag across up to `max_sectors_per_group` (default 3) 4-connected sectors
    // - Sectors already assigned to any OTHER Blue battle group are rejected
    // - Drag back onto an earlier sector in the draft to undo/shorten the tail
    // - Release LMB to commit the drawn line (works even if cursor drifted over UI)
    // - Right-click or Esc cancels without modifying the previously committed line
    if let Some((group_id, sector_mode)) = control.assigning_sector {
        if mouse.just_pressed(MouseButton::Right) {
            control.sector_line_draft.clear();
            control.sector_flip_facing = false;
            control.assigning_sector = None;
            return;
        }

        let Some(hold_snapshot) = battle_groups
            .group(Faction::Blue, group_id)
            .map(|g| g.hold_sector_line.clone())
        else {
            control.sector_line_draft.clear();
            control.sector_flip_facing = false;
            control.assigning_sector = None;
            return;
        };

        let blue_hub_pos = territory
            .blue_front
            .hub_pos
            .or_else(|| {
                hubs_q
                    .iter()
                    .find(|(_, f, ..)| **f == Faction::Blue)
                    .map(|(_, _, tf, ..)| tf.translation.truncate())
            })
            .unwrap_or_else(|| Vec2::new(-sim::map::effective_start_x_offset(&cfg), 0.0));
        let max_len = cfg.battle_groups.max_sectors_per_group.max(1);

        let is_cell_allowed =
            |bgs: &BattleGroupsState, cell: (usize, usize)| -> bool {
                if bgs.is_sector_taken_by_other_group(Faction::Blue, group_id, cell) {
                    return false;
                }
                if nodes.nav.as_deref().is_some_and(|n| {
                    is_sector_known_majority_lake(cell, Faction::Blue, n, &fog, &cfg)
                }) {
                    return false;
                }
                match sector_mode {
                    SectorAssignMode::Hold => true,
                    SectorAssignMode::Retreat => {
                        is_valid_retreat_sector(blue_hub_pos, &hold_snapshot, cell, &cfg)
                    }
                }
            };

        if !control.sector_line_draft.is_empty() {
            if mouse.pressed(MouseButton::Left) {
                if let Some(wpos) = control.cursor_world {
                    let cell = sector_cell_for_pos(wpos, &cfg);
                    extend_sector_draft_orthogonally(
                        &mut control.sector_line_draft,
                        cell,
                        max_len,
                        &cfg,
                        |c| is_cell_allowed(&battle_groups, c),
                    );
                }
            } else {
                if !battle_groups.can_receive_orders(Faction::Blue, group_id) {
                    control.assigning_sector = None;
                    control.sector_line_draft.clear();
                    control.sector_flip_facing = false;
                    return;
                }
                let draft = std::mem::take(&mut control.sector_line_draft);
                let orient = control.single_sector_orientation;
                let flip = control.sector_flip_facing;
                let enemy_hub = territory.red_front.hub_pos;
                let auto_north =
                    territory.suggest_ew_facing_north(Faction::Blue, &draft, enemy_hub, &cfg);
                let committed = match sector_mode {
                    SectorAssignMode::Hold => {
                        let ok = battle_groups.set_group_hold_line(
                            Faction::Blue,
                            group_id,
                            draft,
                            Some(blue_hub_pos),
                            &cfg,
                        );
                        if ok {
                            battle_groups.set_group_hold_orientation(
                                Faction::Blue,
                                group_id,
                                orient,
                            );
                            battle_groups.set_group_hold_ew_face_north(
                                Faction::Blue,
                                group_id,
                                Some(auto_north),
                            );
                            if flip {
                                battle_groups.flip_group_hold_facing(Faction::Blue, group_id);
                            }
                        }
                        ok
                    }
                    SectorAssignMode::Retreat => {
                        let ok = battle_groups.set_group_retreat_line(
                            Faction::Blue,
                            group_id,
                            draft,
                            Some(blue_hub_pos),
                            &cfg,
                        );
                        if ok {
                            battle_groups.set_group_retreat_orientation(
                                Faction::Blue,
                                group_id,
                                orient,
                            );
                            battle_groups.set_group_retreat_ew_face_north(
                                Faction::Blue,
                                group_id,
                                Some(auto_north),
                            );
                            if flip {
                                battle_groups.flip_group_retreat_facing(Faction::Blue, group_id);
                            }
                        }
                        ok
                    }
                };
                if committed {
                    control.assigning_sector = None;
                    control.sector_flip_facing = false;
                }
            }
            return;
        }

        if control.pointer_over_ui {
            return;
        }
        if mouse.just_pressed(MouseButton::Left)
            && let Some(wpos) = control.cursor_world
        {
            let cell = sector_cell_for_pos(wpos, &cfg);
            if is_cell_allowed(&battle_groups, cell) {
                control.sector_line_draft.push(cell);
            }
        }
        return;
    }

    // Interactive multi-waypoint Transport Line drawing & extension controls:
    // - Left-click empty tile: designate start tile for a new line
    // - Left-click Start or End tile of an existing friendly line: extend that line from that endpoint
    // - Move mouse: previews orthogonal 1x1 path (bending cleanly around buildings when possible)
    // - Left-click elsewhere: locks in path to that cell and continues drawing
    // - Left-click on terminus OR hit Enter: queues the new tiles for construction
    // - Right-click at any point: cancels the build
    if control.placing == Some(BuildingKind::TransportLine) {
        if mouse.just_pressed(MouseButton::Right) {
            control.transport_line_points.clear();
            control.extending_transport_line = None;
            control.placing = None;
            return;
        }

        let half = BuildingKind::TransportLine.half_extents(&cfg);
        let hub_half = hub_half_extents(&cfg);
        let water_half = Vec2::splat(cfg.map.build_grid_size * 0.5);
        let circle_obstacles: Vec<(Vec2, f32)> = nodes
            .ores_q
            .iter()
            .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
            .chain(
                nodes
                    .scraps_q
                    .iter()
                    .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.scrap_heap_radius)),
            )
            .chain(
                nodes
                    .forests_q
                    .iter()
                    .filter(|(_, _, _, f)| f.remaining > 0.05)
                    .map(|(_, tf, _, _)| (tf.translation.truncate(), cfg.map.forest_tile_radius)),
            )
            .chain(
                nodes
                    .oil_wells_q
                    .iter()
                    .map(|(_, tf, _, _)| (tf.translation.truncate(), cfg.map.oil_well_radius)),
            )
            .collect();
        let box_obstacles: Vec<(Vec2, Vec2)> = bldgs_q
            .iter()
            .map(|(_, _, b, tf, _, half_opt, ..)| {
                (
                    tf.translation.truncate(),
                    half_opt
                        .map(|h| h.0)
                        .unwrap_or_else(|| b.kind.half_extents(&cfg)),
                )
            })
            .chain(sites_q.iter().map(|(_, _, s, tf, _, half_opt, ..)| {
                (
                    tf.translation.truncate(),
                    half_opt
                        .map(|h| h.0)
                        .unwrap_or_else(|| s.kind.half_extents(&cfg)),
                )
            }))
            .chain(
                nodes
                    .waters_q
                    .iter()
                    .filter(|(_, _, w)| w.remaining > WATER_DRY_EPS)
                    .map(|(_, tf, _)| (tf.translation.truncate(), water_half)),
            )
            .chain(hubs_q.iter().filter_map(|(_, _, tf, _, hs)| {
                if hs.mode == HubMode::Building {
                    Some((tf.translation.truncate(), hub_half))
                } else {
                    None
                }
            }))
            .collect();

        // Collect Start/End cells & orders for every existing Blue Transport Line
        let mut line_endpoints: HashMap<u64, TransportLineEndpoints> = HashMap::new();
        for (_, f, _, _, _, _, tile, ..) in bldgs_q.iter() {
            if *f == Faction::Blue
                && let Some(t) = tile
            {
                line_endpoints
                    .entry(t.line_id)
                    .and_modify(|e| e.include(t.order, t.cell))
                    .or_insert_with(|| TransportLineEndpoints::from_tile(t.order, t.cell));
            }
        }
        for (_, f, s, _, _, _, tile, ..) in sites_q.iter() {
            if *f == Faction::Blue
                && !s.cancelled
                && let Some(t) = tile
            {
                line_endpoints
                    .entry(t.line_id)
                    .and_modify(|e| e.include(t.order, t.cell))
                    .or_insert_with(|| TransportLineEndpoints::from_tile(t.order, t.cell));
            }
        }

        let is_cell_blocked = |cell: (i32, i32)| -> bool {
            let pos = build_grid_to_world(cell.0, cell.1, &cfg);
            nodes
                .terrain
                .as_deref()
                .is_some_and(|t| t.is_cliff_cell(cell.0, cell.1))
                || overlaps_box_footprint(
                    pos,
                    half,
                    circle_obstacles.iter().copied(),
                    box_obstacles.iter().copied(),
                )
        };

        let finalize_line = |points: &[(i32, i32)],
                             control: &mut PlayerControl,
                             commands: &mut Commands,
                             queue_counter: &mut BuildQueueCounter,
                             line_counter: &mut TransportLineCounter,
                             bldgs_q: &mut InputBuildingQuery,
                             sites_q: &mut InputSiteQuery| {
            if let Some(ext) = control.extending_transport_line {
                let new_cells: Vec<(i32, i32)> = build_transport_line_cells(points, None)
                    .into_iter()
                    .skip(1)
                    .filter(|&c| !is_cell_blocked(c))
                    .collect();
                if !new_cells.is_empty()
                    && let Some(&ep) = line_endpoints.get(&ext.line_id)
                {
                    match ext.end {
                        TransportLineExtendEnd::End => {
                            for (i, cell) in new_cells.into_iter().enumerate() {
                                spawn_transport_line_site(
                                    commands,
                                    &cfg,
                                    queue_counter,
                                    Faction::Blue,
                                    ext.line_id,
                                    ep.max_order + 1 + i,
                                    cell,
                                );
                            }
                        }
                        TransportLineExtendEnd::Start => {
                            let k = new_cells.len();
                            for (_, f, _, _, _, _, tile, ..) in bldgs_q.iter_mut() {
                                if *f == Faction::Blue
                                    && let Some(mut t) = tile
                                    && t.line_id == ext.line_id
                                {
                                    t.order += k;
                                }
                            }
                            for (_, f, _, _, _, _, tile, ..) in sites_q.iter_mut() {
                                if *f == Faction::Blue
                                    && let Some(mut t) = tile
                                    && t.line_id == ext.line_id
                                {
                                    t.order += k;
                                }
                            }
                            // Queue outward from old Start (order k-1) to new Start (order 0)
                            // so FIFO construction keeps the completed line contiguous.
                            for (i, cell) in new_cells.into_iter().enumerate() {
                                spawn_transport_line_site(
                                    commands,
                                    &cfg,
                                    queue_counter,
                                    Faction::Blue,
                                    ext.line_id,
                                    k - 1 - i,
                                    cell,
                                );
                            }
                        }
                    }
                }
            } else {
                let cells: Vec<(i32, i32)> = build_transport_line_cells(points, None)
                    .into_iter()
                    .filter(|&c| !is_cell_blocked(c))
                    .collect();
                if !cells.is_empty() {
                    let line_id = line_counter.next_line_id();
                    for (order, cell) in cells.into_iter().enumerate() {
                        spawn_transport_line_site(
                            commands,
                            &cfg,
                            queue_counter,
                            Faction::Blue,
                            line_id,
                            order,
                            cell,
                        );
                    }
                }
            }
            control.transport_line_points.clear();
            control.extending_transport_line = None;
            let keep_placing =
                keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
            if !keep_placing {
                control.placing = None;
            }
        };

        if (keys.just_pressed(KeyCode::Enter) || keys.just_pressed(KeyCode::NumpadEnter))
            && !control.transport_line_points.is_empty()
        {
            let pts = control.transport_line_points.clone();
            finalize_line(
                &pts,
                &mut control,
                &mut commands,
                &mut queue_counter,
                &mut line_counter,
                &mut bldgs_q,
                &mut sites_q,
            );
            return;
        }

        if control.pointer_over_ui {
            return;
        }
        let Some(wpos) = control.cursor_world else {
            return;
        };

        if mouse.just_pressed(MouseButton::Left) {
            let clicked_cell = world_to_build_grid(wpos, &cfg);
            if control.transport_line_points.is_empty() {
                // Clicking either endpoint of an existing friendly line starts extending it
                let endpoint_match = line_endpoints.iter().find_map(|(&lid, ep)| {
                    if clicked_cell == ep.end_cell {
                        Some(TransportLineExtend {
                            line_id: lid,
                            end: TransportLineExtendEnd::End,
                        })
                    } else if clicked_cell == ep.start_cell {
                        Some(TransportLineExtend {
                            line_id: lid,
                            end: TransportLineExtendEnd::Start,
                        })
                    } else {
                        None
                    }
                });
                if let Some(ext) = endpoint_match {
                    control.extending_transport_line = Some(ext);
                    control.transport_line_points.push(clicked_cell);
                } else if !is_cell_blocked(clicked_cell) {
                    control.extending_transport_line = None;
                    control.transport_line_points.push(clicked_cell);
                }
            } else if control.transport_line_points.last() == Some(&clicked_cell) {
                let pts = control.transport_line_points.clone();
                finalize_line(
                    &pts,
                    &mut control,
                    &mut commands,
                    &mut queue_counter,
                    &mut line_counter,
                    &mut bldgs_q,
                    &mut sites_q,
                );
            } else if let Some(&last) = control.transport_line_points.last() {
                let (seg, elbow_opt) =
                    compute_best_transport_line_segment(last, clicked_cell, is_cell_blocked);
                if !seg.is_empty() && seg.iter().all(|&c| !is_cell_blocked(c)) {
                    if let Some(elbow) = elbow_opt {
                        control.transport_line_points.push(elbow);
                    }
                    control.transport_line_points.push(clicked_cell);
                }
            }
        }
        return;
    }

    // Interactive Pipe drawing controls (orthogonal 1x1 path like Transport Lines; joins existing Pipes):
    if control.placing == Some(BuildingKind::Pipe) {
        if mouse.just_pressed(MouseButton::Right) {
            control.pipe_points.clear();
            control.placing = None;
            return;
        }
        let half = BuildingKind::Pipe.half_extents(&cfg);
        let hub_half = hub_half_extents(&cfg);
        let water_half = Vec2::splat(cfg.map.build_grid_size * 0.5);
        let circle_obstacles: Vec<(Vec2, f32)> = nodes
            .ores_q
            .iter()
            .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
            .chain(
                nodes
                    .scraps_q
                    .iter()
                    .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.scrap_heap_radius)),
            )
            .chain(
                nodes
                    .forests_q
                    .iter()
                    .filter(|(_, _, _, f)| f.remaining > 0.05)
                    .map(|(_, tf, _, _)| (tf.translation.truncate(), cfg.map.forest_tile_radius)),
            )
            .chain(
                nodes
                    .oil_wells_q
                    .iter()
                    .map(|(_, tf, _, _)| (tf.translation.truncate(), cfg.map.oil_well_radius)),
            )
            .collect();
        let (existing_blue_pipes, pipe_preview) =
            build_blue_pipe_preview(&bldgs_q, &sites_q, &nodes, &cfg);
        let locked_cells = build_transport_line_cells(&control.pipe_points, None);
        let locked_fluid = match pipe_preview.path_fluid(&locked_cells) {
            NetFluid::Typed(f) => Some(f),
            NetFluid::Empty | NetFluid::Conflict => None,
        };
        let box_obstacles: Vec<(Vec2, Vec2)> = bldgs_q
            .iter()
            .filter(|(_, f, b, ..)| !(**f == Faction::Blue && b.kind == BuildingKind::Pipe))
            .map(|(_, _, b, tf, _, half_opt, ..)| {
                (
                    tf.translation.truncate(),
                    half_opt
                        .map(|h| h.0)
                        .unwrap_or_else(|| b.kind.half_extents(&cfg)),
                )
            })
            .chain(
                sites_q
                    .iter()
                    .filter(|(_, f, s, ..)| !(**f == Faction::Blue && s.kind == BuildingKind::Pipe))
                    .map(|(_, _, s, tf, _, half_opt, ..)| {
                        (
                            tf.translation.truncate(),
                            half_opt
                                .map(|h| h.0)
                                .unwrap_or_else(|| s.kind.half_extents(&cfg)),
                        )
                    }),
            )
            .chain(
                nodes
                    .waters_q
                    .iter()
                    .filter(|(_, _, w)| w.remaining > WATER_DRY_EPS)
                    .map(|(_, tf, _)| (tf.translation.truncate(), water_half)),
            )
            .chain(hubs_q.iter().filter_map(|(_, _, tf, _, hs)| {
                if hs.mode == HubMode::Building {
                    Some((tf.translation.truncate(), hub_half))
                } else {
                    None
                }
            }))
            .collect();
        let is_cell_blocked = |cell: (i32, i32)| -> bool {
            let pos = build_grid_to_world(cell.0, cell.1, &cfg);
            nodes
                .terrain
                .as_deref()
                .is_some_and(|t| t.is_cliff_cell(cell.0, cell.1))
                || overlaps_box_footprint(
                    pos,
                    half,
                    circle_obstacles.iter().copied(),
                    box_obstacles.iter().copied(),
                )
                || pipe_preview.cell_conflicts_with(cell, locked_fluid)
        };
        let finalize_pipes = |points: &[(i32, i32)],
                              control: &mut PlayerControl,
                              commands: &mut Commands,
                              queue_counter: &mut BuildQueueCounter| {
            let cells = build_transport_line_cells(points, None);
            if pipe_preview.path_fluid(&cells) != NetFluid::Conflict {
                for cell in cells {
                    if !existing_blue_pipes.contains(&cell) && !is_cell_blocked(cell) {
                        spawn_pipe_site(commands, &cfg, queue_counter, Faction::Blue, cell);
                    }
                }
            }
            control.pipe_points.clear();
            let keep_placing =
                keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
            if !keep_placing {
                control.placing = None;
            }
        };

        if (keys.just_pressed(KeyCode::Enter) || keys.just_pressed(KeyCode::NumpadEnter))
            && !control.pipe_points.is_empty()
        {
            let pts = control.pipe_points.clone();
            finalize_pipes(&pts, &mut control, &mut commands, &mut queue_counter);
            return;
        }
        if control.pointer_over_ui {
            return;
        }
        let Some(wpos) = control.cursor_world else {
            return;
        };
        if mouse.just_pressed(MouseButton::Left) {
            let clicked_cell = world_to_build_grid(wpos, &cfg);
            if control.pipe_points.is_empty() {
                if !is_cell_blocked(clicked_cell) {
                    control.pipe_points.push(clicked_cell);
                }
            } else if control.pipe_points.last() == Some(&clicked_cell) {
                let pts = control.pipe_points.clone();
                finalize_pipes(&pts, &mut control, &mut commands, &mut queue_counter);
            } else if let Some(&last) = control.pipe_points.last() {
                let (seg, elbow_opt) =
                    compute_best_transport_line_segment(last, clicked_cell, is_cell_blocked);
                let mut combined = locked_cells.clone();
                combined.extend(seg.iter().copied());
                let mixes = pipe_preview.path_fluid(&combined) == NetFluid::Conflict;
                if !seg.is_empty() && !mixes && seg.iter().all(|&c| !is_cell_blocked(c)) {
                    if let Some(elbow) = elbow_opt {
                        control.pipe_points.push(elbow);
                    }
                    control.pipe_points.push(clicked_cell);
                }
            }
        }
        return;
    }

    // Interactive Road drawing controls (2x2 or 4x4 chunks; connects seamlessly across consecutive chunks/branches):
    if control.placing == Some(BuildingKind::Road) {
        if mouse.just_pressed(MouseButton::Right) {
            control.road_points.clear();
            control.placing = None;
            return;
        }
        let chunk_size = control.road_chunk_size.tiles();
        let half = BuildingKind::Road.half_extents(&cfg);
        let hub_half = hub_half_extents(&cfg);
        let water_half = Vec2::splat(cfg.map.build_grid_size * 0.5);
        let circle_obstacles: Vec<(Vec2, f32)> = nodes
            .ores_q
            .iter()
            .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
            .chain(
                nodes
                    .scraps_q
                    .iter()
                    .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.scrap_heap_radius)),
            )
            .chain(
                nodes
                    .forests_q
                    .iter()
                    .filter(|(_, _, _, f)| f.remaining > 0.05)
                    .map(|(_, tf, _, _)| (tf.translation.truncate(), cfg.map.forest_tile_radius)),
            )
            .chain(
                nodes
                    .oil_wells_q
                    .iter()
                    .map(|(_, tf, _, _)| (tf.translation.truncate(), cfg.map.oil_well_radius)),
            )
            .collect();
        let mut existing_roads: HashSet<(i32, i32)> = HashSet::new();
        for (_, _, b, tf, ..) in bldgs_q.iter() {
            if b.kind == BuildingKind::Road {
                existing_roads.insert(world_to_build_grid(tf.translation.truncate(), &cfg));
            }
        }
        for (_, _, s, tf, ..) in sites_q.iter() {
            if s.kind == BuildingKind::Road {
                existing_roads.insert(world_to_build_grid(tf.translation.truncate(), &cfg));
            }
        }
        let box_obstacles: Vec<(Vec2, Vec2)> = bldgs_q
            .iter()
            .filter(|(_, _, b, ..)| b.kind != BuildingKind::Road)
            .map(|(_, _, b, tf, _, half_opt, ..)| {
                (
                    tf.translation.truncate(),
                    half_opt
                        .map(|h| h.0)
                        .unwrap_or_else(|| b.kind.half_extents(&cfg)),
                )
            })
            .chain(
                sites_q
                    .iter()
                    .filter(|(_, _, s, ..)| s.kind != BuildingKind::Road)
                    .map(|(_, _, s, tf, _, half_opt, ..)| {
                        (
                            tf.translation.truncate(),
                            half_opt
                                .map(|h| h.0)
                                .unwrap_or_else(|| s.kind.half_extents(&cfg)),
                        )
                    }),
            )
            .chain(
                nodes
                    .waters_q
                    .iter()
                    .filter(|(_, _, w)| w.remaining > WATER_DRY_EPS && !w.is_shallow_crossing)
                    .map(|(_, tf, _)| (tf.translation.truncate(), water_half)),
            )
            .chain(hubs_q.iter().filter_map(|(_, _, tf, _, hs)| {
                if hs.mode == HubMode::Building {
                    Some((tf.translation.truncate(), hub_half))
                } else {
                    None
                }
            }))
            .collect();
        let hw = cfg.map.width * 0.5;
        let hh = cfg.map.height * 0.5;
        let is_cell_blocked = |cell: (i32, i32)| -> bool {
            let pos = build_grid_to_world(cell.0, cell.1, &cfg);
            if pos.x - half.x < -hw
                || pos.x + half.x > hw
                || pos.y - half.y < -hh
                || pos.y + half.y > hh
            {
                return true;
            }
            nodes
                .terrain
                .as_deref()
                .is_some_and(|t| t.is_cliff_cell(cell.0, cell.1))
                || overlaps_box_footprint(
                    pos,
                    half,
                    circle_obstacles.iter().copied(),
                    box_obstacles.iter().copied(),
                )
        };
        let is_chunk_blocked = |origin: (i32, i32)| -> bool {
            expand_road_chunk_cells(origin, chunk_size)
                .into_iter()
                .any(is_cell_blocked)
        };
        let finalize_roads = |points: &[(i32, i32)],
                              control: &mut PlayerControl,
                              commands: &mut Commands,
                              queue_counter: &mut BuildQueueCounter| {
            let cells = build_road_cells(points, None, chunk_size);
            for cell in cells {
                if !existing_roads.contains(&cell) && !is_cell_blocked(cell) {
                    spawn_road_site(commands, &cfg, queue_counter, Faction::Blue, cell);
                }
            }
            control.road_points.clear();
            let keep_placing =
                keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
            if !keep_placing {
                control.placing = None;
            }
        };

        if (keys.just_pressed(KeyCode::Enter) || keys.just_pressed(KeyCode::NumpadEnter))
            && !control.road_points.is_empty()
        {
            let pts = control.road_points.clone();
            finalize_roads(&pts, &mut control, &mut commands, &mut queue_counter);
            return;
        }
        if control.pointer_over_ui {
            return;
        }
        let Some(wpos) = control.cursor_world else {
            return;
        };
        if mouse.just_pressed(MouseButton::Left) {
            let clicked_origin =
                snap_cell_to_road_chunk(world_to_build_grid(wpos, &cfg), chunk_size);
            if control.road_points.is_empty() {
                if !is_chunk_blocked(clicked_origin) {
                    control.road_points.push(clicked_origin);
                }
            } else if control.road_points.last() == Some(&clicked_origin) {
                let pts = control.road_points.clone();
                finalize_roads(&pts, &mut control, &mut commands, &mut queue_counter);
            } else if let Some(&last) = control.road_points.last() {
                let (seg, elbow_opt) = compute_best_road_chunk_segment(
                    last,
                    clicked_origin,
                    chunk_size,
                    is_cell_blocked,
                );
                if !seg.is_empty() && seg.iter().all(|&c| !is_chunk_blocked(c)) {
                    if let Some(elbow) = elbow_opt {
                        control.road_points.push(elbow);
                    }
                    control.road_points.push(clicked_origin);
                }
            }
        }
        return;
    }

    // Interactive Power Line (Power Pole sequence with `wire_max_distance` span limit):
    if control.placing == Some(BuildingKind::PowerPole) {
        if mouse.just_pressed(MouseButton::Right) {
            control.power_pole_points.clear();
            control.power_pole_anchor_existing = None;
            control.placing = None;
            return;
        }
        let wire_max = cfg.buildings.power_pole.wire_max_distance.max(40.0);
        let half = BuildingKind::PowerPole.half_extents(&cfg);
        let hub_half = hub_half_extents(&cfg);
        let water_half = Vec2::splat(cfg.map.build_grid_size * 0.5);
        let circle_obstacles: Vec<(Vec2, f32)> = nodes
            .ores_q
            .iter()
            .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
            .chain(
                nodes
                    .scraps_q
                    .iter()
                    .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.scrap_heap_radius)),
            )
            .chain(
                nodes
                    .forests_q
                    .iter()
                    .filter(|(_, _, _, f)| f.remaining > 0.05)
                    .map(|(_, tf, _, _)| (tf.translation.truncate(), cfg.map.forest_tile_radius)),
            )
            .chain(
                nodes
                    .oil_wells_q
                    .iter()
                    .map(|(_, tf, _, _)| (tf.translation.truncate(), cfg.map.oil_well_radius)),
            )
            .collect();
        let box_obstacles: Vec<(Vec2, Vec2)> = bldgs_q
            .iter()
            .map(|(_, _, b, tf, _, half_opt, ..)| {
                (
                    tf.translation.truncate(),
                    half_opt
                        .map(|h| h.0)
                        .unwrap_or_else(|| b.kind.half_extents(&cfg)),
                )
            })
            .chain(sites_q.iter().map(|(_, _, s, tf, _, half_opt, ..)| {
                (
                    tf.translation.truncate(),
                    half_opt
                        .map(|h| h.0)
                        .unwrap_or_else(|| s.kind.half_extents(&cfg)),
                )
            }))
            .chain(
                nodes
                    .waters_q
                    .iter()
                    .filter(|(_, _, w)| w.remaining > WATER_DRY_EPS)
                    .map(|(_, tf, _)| (tf.translation.truncate(), water_half)),
            )
            .chain(hubs_q.iter().filter_map(|(_, _, tf, _, hs)| {
                if hs.mode == HubMode::Building {
                    Some((tf.translation.truncate(), hub_half))
                } else {
                    None
                }
            }))
            .collect();
        let mut existing_blue_poles: std::collections::HashSet<(i32, i32)> =
            std::collections::HashSet::new();
        for (_, f, b, tf, _, _, _, _, pole_opt) in bldgs_q.iter() {
            if *f == Faction::Blue && b.kind == BuildingKind::PowerPole {
                existing_blue_poles.insert(
                    pole_opt
                        .map(|p| p.cell)
                        .unwrap_or_else(|| world_to_build_grid(tf.translation.truncate(), &cfg)),
                );
            }
        }
        for (_, f, s, tf, _, _, _, _, pole_opt) in sites_q.iter() {
            if *f == Faction::Blue && !s.cancelled && s.kind == BuildingKind::PowerPole {
                existing_blue_poles.insert(
                    pole_opt
                        .map(|p| p.cell)
                        .unwrap_or_else(|| world_to_build_grid(tf.translation.truncate(), &cfg)),
                );
            }
        }
        let is_cell_blocked = |cell: (i32, i32)| -> bool {
            let pos = build_grid_to_world(cell.0, cell.1, &cfg);
            nodes
                .terrain
                .as_deref()
                .is_some_and(|t| t.is_cliff_cell(cell.0, cell.1))
                || overlaps_box_footprint(
                    pos,
                    half,
                    circle_obstacles.iter().copied(),
                    box_obstacles.iter().copied(),
                )
        };
        let finalize_poles = |points: &[(i32, i32)],
                              control: &mut PlayerControl,
                              commands: &mut Commands,
                              queue_counter: &mut BuildQueueCounter,
                              bldgs_q: &mut InputBuildingQuery,
                              sites_q: &mut InputSiteQuery| {
            if points.is_empty() {
                control.power_pole_points.clear();
                control.power_pole_anchor_existing = None;
                return;
            }
            // Build per-cell link sets across the drawn sequence
            let mut link_map: HashMap<(i32, i32), Vec<(i32, i32)>> = HashMap::new();
            for pair in points.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                if a != b {
                    let la = link_map.entry(a).or_default();
                    if !la.contains(&b) {
                        la.push(b);
                    }
                    let lb = link_map.entry(b).or_default();
                    if !lb.contains(&a) {
                        lb.push(a);
                    }
                }
            }
            // If placing a single standalone pole near an existing friendly pole, auto-link to nearest
            if points.len() == 1 && !existing_blue_poles.contains(&points[0]) {
                let p0 = build_grid_to_world(points[0].0, points[0].1, &cfg);
                if let Some(&nearest_existing) = existing_blue_poles
                    .iter()
                    .filter(|&&ec| {
                        build_grid_to_world(ec.0, ec.1, &cfg).distance(p0) <= wire_max + 0.5
                    })
                    .min_by(|&&a, &&b| {
                        build_grid_to_world(a.0, a.1, &cfg)
                            .distance(p0)
                            .total_cmp(&build_grid_to_world(b.0, b.1, &cfg).distance(p0))
                    })
                {
                    link_map
                        .entry(points[0])
                        .or_default()
                        .push(nearest_existing);
                    link_map
                        .entry(nearest_existing)
                        .or_default()
                        .push(points[0]);
                }
            }
            // Update links on any existing friendly poles referenced by the sequence
            for (&cell, new_links) in &link_map {
                if existing_blue_poles.contains(&cell) {
                    for (_, f, b, _, _, _, _, _, pole_opt) in bldgs_q.iter_mut() {
                        if *f == Faction::Blue
                            && b.kind == BuildingKind::PowerPole
                            && let Some(mut pn) = pole_opt
                            && pn.cell == cell
                        {
                            for &nb in new_links {
                                pn.add_link(nb);
                            }
                        }
                    }
                    for (_, f, s, _, _, _, _, _, pole_opt) in sites_q.iter_mut() {
                        if *f == Faction::Blue
                            && !s.cancelled
                            && s.kind == BuildingKind::PowerPole
                            && let Some(mut pn) = pole_opt
                            && pn.cell == cell
                        {
                            for &nb in new_links {
                                pn.add_link(nb);
                            }
                        }
                    }
                }
            }
            // Spawn construction sites for each new pole in the sequence (deduplicated)
            let mut spawned: std::collections::HashSet<(i32, i32)> =
                std::collections::HashSet::new();
            for &cell in points {
                if existing_blue_poles.contains(&cell) || !spawned.insert(cell) {
                    continue;
                }
                if !is_cell_blocked(cell) {
                    let links = link_map.get(&cell).cloned().unwrap_or_default();
                    spawn_power_pole_site(
                        commands,
                        &cfg,
                        queue_counter,
                        Faction::Blue,
                        PowerPoleNode::new(cell, links),
                    );
                }
            }
            control.power_pole_points.clear();
            control.power_pole_anchor_existing = None;
            let keep_placing =
                keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
            if !keep_placing {
                control.placing = None;
            }
        };

        if (keys.just_pressed(KeyCode::Enter) || keys.just_pressed(KeyCode::NumpadEnter))
            && !control.power_pole_points.is_empty()
        {
            let pts = control.power_pole_points.clone();
            finalize_poles(
                &pts,
                &mut control,
                &mut commands,
                &mut queue_counter,
                &mut bldgs_q,
                &mut sites_q,
            );
            return;
        }
        if control.pointer_over_ui {
            return;
        }
        let Some(wpos) = control.cursor_world else {
            return;
        };
        if mouse.just_pressed(MouseButton::Left) {
            let clicked_cell = world_to_build_grid(wpos, &cfg);
            if control.power_pole_points.is_empty() {
                if existing_blue_poles.contains(&clicked_cell) {
                    control.power_pole_anchor_existing = Some(clicked_cell);
                    control.power_pole_points.push(clicked_cell);
                } else if !is_cell_blocked(clicked_cell) {
                    control.power_pole_anchor_existing = None;
                    control.power_pole_points.push(clicked_cell);
                }
            } else if control.power_pole_points.last() == Some(&clicked_cell) {
                let pts = control.power_pole_points.clone();
                finalize_poles(
                    &pts,
                    &mut control,
                    &mut commands,
                    &mut queue_counter,
                    &mut bldgs_q,
                    &mut sites_q,
                );
            } else if let Some(&last) = control.power_pole_points.last() {
                let last_pos = build_grid_to_world(last.0, last.1, &cfg);
                let cand_pos = build_grid_to_world(clicked_cell.0, clicked_cell.1, &cfg);
                let in_range = last_pos.distance(cand_pos) <= wire_max + 0.5;
                let valid_target = existing_blue_poles.contains(&clicked_cell)
                    || (!is_cell_blocked(clicked_cell)
                        && !control.power_pole_points.contains(&clicked_cell));
                if in_range && valid_target {
                    control.power_pole_points.push(clicked_cell);
                }
            }
        }
        return;
    }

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
                let water_trench_r = (cfg.map.build_grid_size * 0.5 - 5.0).max(8.0);
                let solid_obstacles: Vec<(Vec2, f32)> =
                    nodes
                        .ores_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
                        .chain(nodes.scraps_q.iter().map(|(_, tf, _)| {
                            (tf.translation.truncate(), cfg.map.scrap_heap_radius)
                        }))
                        .chain(
                            nodes
                                .forests_q
                                .iter()
                                .filter(|(_, _, _, f)| f.remaining > 0.05)
                                .map(|(_, tf, _, _)| {
                                    (tf.translation.truncate(), cfg.map.forest_tile_radius)
                                }),
                        )
                        .chain(
                            nodes
                                .waters_q
                                .iter()
                                .filter(|(_, _, w)| w.remaining > WATER_DRY_EPS)
                                .map(|(_, tf, _)| (tf.translation.truncate(), water_trench_r)),
                        )
                        .chain(nodes.oil_wells_q.iter().map(|(_, tf, _, _)| {
                            (tf.translation.truncate(), cfg.map.oil_well_radius)
                        }))
                        .chain(bldgs_q.iter().filter_map(|(_, _, b, tf, br, ..)| {
                            if b.kind != BuildingKind::Trench {
                                Some((tf.translation.truncate(), br.0))
                            } else {
                                None
                            }
                        }))
                        .chain(sites_q.iter().filter_map(|(_, _, s, tf, br, ..)| {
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
                    .filter_map(|(_, _, b, tf, ..)| {
                        if b.kind == BuildingKind::Trench {
                            Some(tf.translation.truncate())
                        } else {
                            None
                        }
                    })
                    .chain(sites_q.iter().filter_map(|(_, _, s, tf, ..)| {
                        if s.kind == BuildingKind::Trench {
                            Some(tf.translation.truncate())
                        } else {
                            None
                        }
                    }))
                    .collect();

                let cells = compute_trench_line(start, snapped, &cfg);
                for (cpos, rot) in cells {
                    let on_cliff = nodes
                        .terrain
                        .as_deref()
                        .is_some_and(|t| t.is_cliff_at(cpos));
                    if !on_cliff
                        && !is_trench_cell_blocked(
                            cpos,
                            &cfg,
                            solid_obstacles.iter().copied(),
                            existing_trenches.iter().copied(),
                        )
                    {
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
            || control.assigning_recycling.is_some()
            || control.targeting_surveil.is_some()
            || control.assigning_sector.is_some()
        {
            control.placing = None;
            control.trench_start = None;
            control.assigning_transport = None;
            control.assigning_miner = None;
            control.assigning_recycling = None;
            control.targeting_surveil = None;
            control.assigning_sector = None;
            control.sector_line_draft.clear();
            control.sector_flip_facing = false;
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

    // Left click: dispatch surveil mission, assign transport/miner/recycling, place structure, OR select Blue entity
    if mouse.just_pressed(MouseButton::Left) {
        if let Some(drone_e) = control.targeting_surveil {
            let station_pos = |ls_e: Entity| -> Option<Vec2> {
                bldgs_q
                    .get(ls_e)
                    .ok()
                    .filter(|(_, f, b, ..)| {
                        **f == Faction::Blue && b.kind == BuildingKind::LaunchStation
                    })
                    .map(|(_, _, _, tf, ..)| tf.translation.truncate())
            };
            if let Ok((
                _,
                faction,
                drone,
                tf,
                _,
                _,
                _,
                _,
                (health, power_opt, unlimited, Some(mut flight), Some(mut task)),
            )) = drones_q.get_mut(drone_e)
            {
                if *faction == Faction::Blue && drone.kind.is_aerial() {
                    let cur_pos = tf.translation.truncate();
                    let ret_pos = resolve_aerial_return_pos(&flight, cur_pos, &cfg, station_pos);
                    let accepted = dispatch_surveillance_mission(
                        drone.kind,
                        cur_pos,
                        ret_pos,
                        wpos,
                        health,
                        power_opt,
                        unlimited,
                        &mut flight,
                        &mut task,
                        &cfg,
                    );
                    if accepted {
                        control.targeting_surveil = None;
                    }
                } else {
                    control.targeting_surveil = None;
                }
            } else {
                control.targeting_surveil = None;
            }
            return;
        }

        if let Some(transport_e) = control.assigning_transport {
            // Find clicked Blue Transport Line tile (completed or queued construction site)
            let mut best_line: Option<(u64, f32)> = None;
            for (_, f, b, tf, _, _, tile_opt, ..) in bldgs_q.iter() {
                if *f == Faction::Blue
                    && b.kind == BuildingKind::TransportLine
                    && let Some(tile) = tile_opt
                {
                    let bpos = tf.translation.truncate();
                    let d = box_signed_distance(wpos, bpos, b.kind.half_extents(&cfg));
                    if d <= 12.0 && best_line.is_none_or(|best| d < best.1) {
                        best_line = Some((tile.line_id, d));
                    }
                }
            }
            for (_, f, site, tf, _, _, tile_opt, ..) in sites_q.iter() {
                if *f == Faction::Blue
                    && site.kind == BuildingKind::TransportLine
                    && let Some(tile) = tile_opt
                {
                    let spos = tf.translation.truncate();
                    let d = box_signed_distance(wpos, spos, site.kind.half_extents(&cfg));
                    if d <= 12.0 && best_line.is_none_or(|best| d < best.1) {
                        best_line = Some((tile.line_id, d));
                    }
                }
            }
            if let Some((line_id, _)) = best_line {
                // Enforce strict 1-transporter-per-line exclusivity
                let already_taken = drones_q.iter().any(|(de, f, _, _, _, _, assign, _, _)| {
                    de != transport_e
                        && *f == Faction::Blue
                        && assign.is_some_and(|a| a.line_id == line_id)
                });
                if !already_taken {
                    if let Ok((_, _, _, _, _, Some(mut wt), _, _, _)) =
                        drones_q.get_mut(transport_e)
                    {
                        commands
                            .entity(transport_e)
                            .try_insert(TransportAssignment { line_id });
                        wt.state = WorkerBehavior::Idle;
                        control.selected = Some(transport_e);
                    }
                    control.assigning_transport = None;
                }
            }
            return;
        }

        if let Some(miner_e) = control.assigning_miner {
            let is_harvester = drones_q
                .get(miner_e)
                .is_ok_and(|(_, _, d, ..)| d.kind == DroneKind::Harvester);
            let mut best_node: Option<(Entity, f32)> = None;
            for (e, tf, br) in nodes.ores_q.iter() {
                let opos = tf.translation.truncate();
                if fog.is_revealed(Faction::Blue, opos) {
                    let d = opos.distance(wpos);
                    if d <= br.0 + 14.0 && best_node.is_none_or(|b| d < b.1) {
                        best_node = Some((e, d));
                    }
                }
            }
            if is_harvester {
                for (e, tf, br) in nodes.scraps_q.iter() {
                    let spos = tf.translation.truncate();
                    if fog.is_revealed(Faction::Blue, spos) {
                        let d = spos.distance(wpos);
                        if d <= br.0 + 14.0 && best_node.is_none_or(|b| d < b.1) {
                            best_node = Some((e, d));
                        }
                    }
                }
                for (e, tf, br, f) in nodes.forests_q.iter() {
                    if f.remaining <= 0.05 {
                        continue;
                    }
                    let fpos = tf.translation.truncate();
                    if fog.is_revealed(Faction::Blue, fpos) {
                        let d = fpos.distance(wpos);
                        if d <= br.0 + 14.0 && best_node.is_none_or(|b| d < b.1) {
                            best_node = Some((e, d));
                        }
                    }
                }
            }
            if let Some((target_node, _)) = best_node {
                if let Ok((_, _, _, _, _, Some(mut wt), _, _, _)) = drones_q.get_mut(miner_e) {
                    commands.entity(miner_e).try_insert(MinerAssignment {
                        ore_deposit: target_node,
                    });
                    commands.entity(miner_e).try_remove::<RecyclingAssignment>();
                    if matches!(
                        wt.state,
                        WorkerBehavior::Mining(_)
                            | WorkerBehavior::HarvestingScrap(_)
                            | WorkerBehavior::HarvestingWood(_)
                            | WorkerBehavior::SortingScrap { .. }
                    ) {
                        wt.state = WorkerBehavior::Idle;
                    }
                    control.selected = Some(miner_e);
                }
                control.assigning_miner = None;
            }
            return;
        }

        if let Some(drone_e) = control.assigning_recycling {
            let max_workers = cfg
                .buildings
                .recycling_plant
                .max_workers
                .clamp(1, BuildingKind::RECYCLING_MAX_SLOTS);
            let mut best_plant: Option<(Entity, f32)> = None;
            for (be, f, bldg, btf, _, half_opt, _, _, _) in bldgs_q.iter() {
                if *f != Faction::Blue || bldg.kind != BuildingKind::RecyclingPlant {
                    continue;
                }
                let bpos = btf.translation.truncate();
                let bhalf = half_opt
                    .map(|h| h.0)
                    .unwrap_or_else(|| bldg.kind.half_extents(&cfg));
                if (wpos.x - bpos.x).abs() <= bhalf.x + 8.0
                    && (wpos.y - bpos.y).abs() <= bhalf.y + 8.0
                {
                    let d = bpos.distance(wpos);
                    if best_plant.is_none_or(|b| d < b.1) {
                        best_plant = Some((be, d));
                    }
                }
            }
            if let Some((plant_e, _)) = best_plant {
                let assigned_others = drones_q
                    .iter()
                    .filter(|(de, f, _, _, _, _, _, ra, _)| {
                        **f == Faction::Blue
                            && *de != drone_e
                            && ra.is_some_and(|r| r.plant == plant_e)
                    })
                    .count();
                if assigned_others < max_workers {
                    if let Ok((_, _, _, _, _, Some(mut wt), _, _, _)) = drones_q.get_mut(drone_e) {
                        commands
                            .entity(drone_e)
                            .try_insert(RecyclingAssignment { plant: plant_e });
                        commands.entity(drone_e).try_remove::<MinerAssignment>();
                        wt.state = WorkerBehavior::Idle;
                        control.selected = Some(drone_e);
                    }
                    control.assigning_recycling = None;
                }
            }
            return;
        }

        if let Some(kind) = control.placing {
            if kind == BuildingKind::Pumpjack {
                let g = cfg.map.build_grid_size.max(8.0);
                let tile_half = Vec2::splat(g * 0.5);
                let hub_half = hub_half_extents(&cfg);
                let oil_well_map: HashMap<(i32, i32), u32> = nodes
                    .oil_wells_q
                    .iter()
                    .map(|(_, _, _, w)| (w.cell, w.reservoir_id))
                    .collect();
                let box_obstacles: Vec<(Vec2, Vec2)> = bldgs_q
                    .iter()
                    .map(|(_, _, b, tf, _, half_opt, ..)| {
                        (
                            tf.translation.truncate(),
                            half_opt
                                .map(|h| h.0)
                                .unwrap_or_else(|| b.kind.half_extents(&cfg)),
                        )
                    })
                    .chain(sites_q.iter().map(|(_, _, s, tf, _, half_opt, ..)| {
                        (
                            tf.translation.truncate(),
                            half_opt
                                .map(|h| h.0)
                                .unwrap_or_else(|| s.kind.half_extents(&cfg)),
                        )
                    }))
                    .chain(hubs_q.iter().filter_map(|(_, _, tf, _, hs)| {
                        if hs.mode == HubMode::Building {
                            Some((tf.translation.truncate(), hub_half))
                        } else {
                            None
                        }
                    }))
                    .collect();
                let (_, pipe_preview) = build_blue_pipe_preview(&bldgs_q, &sites_q, &nodes, &cfg);
                let is_blocked = |cell: (i32, i32)| -> bool {
                    let pos = build_grid_to_world(cell.0, cell.1, &cfg);
                    nodes
                        .terrain
                        .as_deref()
                        .is_some_and(|t| t.is_cliff_cell(cell.0, cell.1))
                        || overlaps_box_footprint(pos, tile_half, [], box_obstacles.iter().copied())
                        || pipe_preview.building_conflicts_with_pipes(&[cell], FluidKind::CrudeOil)
                };
                if let Some((well_cell, reservoir_id)) =
                    resolve_pumpjack_placement(wpos, &oil_well_map, is_blocked, &cfg)
                {
                    spawn_pumpjack_site(
                        &mut commands,
                        &cfg,
                        &mut queue_counter,
                        Faction::Blue,
                        PumpjackState::new(well_cell, reservoir_id),
                    );
                    let keep_placing =
                        keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
                    if !keep_placing {
                        control.placing = None;
                    }
                }
                return;
            }
            if kind == BuildingKind::WaterPump {
                let g = cfg.map.build_grid_size.max(8.0);
                let tile_half = Vec2::splat(g * 0.5);
                let hub_half = hub_half_extents(&cfg);
                let water_map: HashMap<(i32, i32), u32> = nodes
                    .waters_q
                    .iter()
                    .filter(|(_, _, w)| w.remaining > WATER_DRY_EPS)
                    .map(|(_, _, w)| (w.cell, w.body_id))
                    .collect();
                let circle_obstacles: Vec<(Vec2, f32)> =
                    nodes
                        .ores_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
                        .chain(nodes.scraps_q.iter().map(|(_, tf, _)| {
                            (tf.translation.truncate(), cfg.map.scrap_heap_radius)
                        }))
                        .chain(
                            nodes
                                .forests_q
                                .iter()
                                .filter(|(_, _, _, f)| f.remaining > 0.05)
                                .map(|(_, tf, _, _)| {
                                    (tf.translation.truncate(), cfg.map.forest_tile_radius)
                                }),
                        )
                        .chain(nodes.oil_wells_q.iter().map(|(_, tf, _, _)| {
                            (tf.translation.truncate(), cfg.map.oil_well_radius)
                        }))
                        .collect();
                let box_obstacles: Vec<(Vec2, Vec2)> = bldgs_q
                    .iter()
                    .map(|(_, _, b, tf, _, half_opt, ..)| {
                        (
                            tf.translation.truncate(),
                            half_opt
                                .map(|h| h.0)
                                .unwrap_or_else(|| b.kind.half_extents(&cfg)),
                        )
                    })
                    .chain(sites_q.iter().map(|(_, _, s, tf, _, half_opt, ..)| {
                        (
                            tf.translation.truncate(),
                            half_opt
                                .map(|h| h.0)
                                .unwrap_or_else(|| s.kind.half_extents(&cfg)),
                        )
                    }))
                    .chain(hubs_q.iter().filter_map(|(_, _, tf, _, hs)| {
                        if hs.mode == HubMode::Building {
                            Some((tf.translation.truncate(), hub_half))
                        } else {
                            None
                        }
                    }))
                    .collect();
                let is_land_blocked = |cell: (i32, i32)| -> bool {
                    let pos = build_grid_to_world(cell.0, cell.1, &cfg);
                    nodes
                        .terrain
                        .as_deref()
                        .is_some_and(|t| t.is_cliff_cell(cell.0, cell.1))
                        || overlaps_box_footprint(
                            pos,
                            tile_half,
                            circle_obstacles.iter().copied(),
                            box_obstacles.iter().copied(),
                        )
                };
                let is_water_blocked = |cell: (i32, i32)| -> bool {
                    let pos = build_grid_to_world(cell.0, cell.1, &cfg);
                    overlaps_box_footprint(pos, tile_half, [], box_obstacles.iter().copied())
                };
                let (_, pipe_preview) = build_blue_pipe_preview(&bldgs_q, &sites_q, &nodes, &cfg);
                if let Some((land_cell, water_cell, body_id)) = resolve_water_pump_placement(
                    wpos,
                    &water_map,
                    is_land_blocked,
                    is_water_blocked,
                    &cfg,
                ) && !pipe_preview
                    .building_conflicts_with_pipes(&[land_cell, water_cell], FluidKind::Water)
                {
                    spawn_water_pump_site(
                        &mut commands,
                        &cfg,
                        &mut queue_counter,
                        Faction::Blue,
                        WaterPumpState::new(land_cell, water_cell, body_id),
                    );
                    let keep_placing =
                        keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
                    if !keep_placing {
                        control.placing = None;
                    }
                }
                return;
            }
            let snapped = snap_building_to_grid(wpos, kind, &cfg);
            let half = kind.half_extents(&cfg);
            let hub_half = hub_half_extents(&cfg);
            let water_half = Vec2::splat(cfg.map.build_grid_size * 0.5);
            let circle_obstacles =
                nodes
                    .ores_q
                    .iter()
                    .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
                    .chain(
                        nodes.scraps_q.iter().map(|(_, tf, _)| {
                            (tf.translation.truncate(), cfg.map.scrap_heap_radius)
                        }),
                    )
                    .chain(
                        nodes
                            .forests_q
                            .iter()
                            .filter(|(_, _, _, f)| f.remaining > 0.05)
                            .map(|(_, tf, _, _)| {
                                (tf.translation.truncate(), cfg.map.forest_tile_radius)
                            }),
                    )
                    .chain(
                        nodes.oil_wells_q.iter().map(|(_, tf, _, _)| {
                            (tf.translation.truncate(), cfg.map.oil_well_radius)
                        }),
                    );
            let box_obstacles = bldgs_q
                .iter()
                .map(|(_, _, b, tf, _, half_opt, ..)| {
                    (
                        tf.translation.truncate(),
                        half_opt
                            .map(|h| h.0)
                            .unwrap_or_else(|| b.kind.half_extents(&cfg)),
                    )
                })
                .chain(sites_q.iter().map(|(_, _, s, tf, _, half_opt, ..)| {
                    (
                        tf.translation.truncate(),
                        half_opt
                            .map(|h| h.0)
                            .unwrap_or_else(|| s.kind.half_extents(&cfg)),
                    )
                }))
                .chain(
                    nodes
                        .waters_q
                        .iter()
                        .filter(|(_, _, w)| w.remaining > WATER_DRY_EPS)
                        .map(|(_, tf, _)| (tf.translation.truncate(), water_half)),
                )
                .chain(hubs_q.iter().filter_map(|(_, _, tf, _, hs)| {
                    if hs.mode == HubMode::Building {
                        Some((tf.translation.truncate(), hub_half))
                    } else {
                        None
                    }
                }));
            let mut blocked =
                overlaps_box_footprint(snapped, half, circle_obstacles, box_obstacles)
                    || nodes
                        .terrain
                        .as_deref()
                        .is_some_and(|t| t.overlaps_cliff_or_ramp_footprint(snapped, half));
            if !blocked
                && matches!(
                    kind,
                    BuildingKind::FuelingStation | BuildingKind::StorageTank
                )
            {
                let (_, pipe_preview) = build_blue_pipe_preview(&bldgs_q, &sites_q, &nodes, &cfg);
                let bldg_cells = footprint_grid_cells(snapped, half, &cfg);
                if kind == BuildingKind::FuelingStation {
                    blocked =
                        pipe_preview.building_conflicts_with_pipes(&bldg_cells, FluidKind::Diesel);
                } else if kind == BuildingKind::StorageTank {
                    blocked = pipe_preview.storage_tank_bridges_conflicting_pipes(&bldg_cells);
                }
            }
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

        // Find nearest clickable Blue entity under cursor.
        // Drones (tier 0) take click priority over solid structures/nodes (tier 1) and
        // ground tracks/trenches (tier 2) so units riding on Transport Lines or inside
        // Trenches are always cleanly clickable.
        let mut best: Option<(Entity, u8, f32)> = None;
        let mut consider_ranked = |e: Entity, tier: u8, d: f32| {
            if best.is_none_or(|(_, bt, bd)| tier < bt || (tier == bt && d < bd)) {
                best = Some((e, tier, d));
            }
        };

        for (e, f, b, tf, _, half_opt, ..) in bldgs_q.iter() {
            if *f == Faction::Blue {
                let pos = tf.translation.truncate();
                let half = half_opt
                    .map(|h| h.0)
                    .unwrap_or_else(|| b.kind.half_extents(&cfg));
                if box_signed_distance(wpos, pos, half) <= 8.0 {
                    let tier = if matches!(
                        b.kind,
                        BuildingKind::TransportLine
                            | BuildingKind::Trench
                            | BuildingKind::Pipe
                            | BuildingKind::Road
                    ) {
                        2
                    } else {
                        1
                    };
                    consider_ranked(e, tier, pos.distance(wpos));
                }
            }
        }
        for (e, f, s, tf, _, half_opt, ..) in sites_q.iter() {
            if *f == Faction::Blue {
                let pos = tf.translation.truncate();
                let half = half_opt
                    .map(|h| h.0)
                    .unwrap_or_else(|| s.kind.half_extents(&cfg));
                if box_signed_distance(wpos, pos, half) <= 8.0 {
                    let tier = if matches!(
                        s.kind,
                        BuildingKind::TransportLine
                            | BuildingKind::Trench
                            | BuildingKind::Pipe
                            | BuildingKind::Road
                    ) {
                        2
                    } else {
                        1
                    };
                    consider_ranked(e, tier, pos.distance(wpos));
                }
            }
        }
        let hub_half = hub_half_extents(&cfg);
        for (e, f, tf, br, hs) in hubs_q.iter() {
            if *f == Faction::Blue {
                let pos = tf.translation.truncate();
                if hs.mode == HubMode::Building {
                    if box_signed_distance(wpos, pos, hub_half) <= 8.0 {
                        consider_ranked(e, 1, pos.distance(wpos));
                    }
                } else {
                    let d = pos.distance(wpos);
                    if d <= br.0 + 10.0 {
                        consider_ranked(e, 0, d);
                    }
                }
            }
        }
        for (e, f, _, tf, br, _, _, _, _) in drones_q.iter() {
            if *f == Faction::Blue {
                let d = tf.translation.truncate().distance(wpos);
                if d <= br.0 + 10.0 {
                    consider_ranked(e, 0, d);
                }
            }
        }
        for (e, tf, br) in nodes.ores_q.iter() {
            let pos = tf.translation.truncate();
            if fog.is_revealed(Faction::Blue, pos) {
                let d = pos.distance(wpos);
                if d <= br.0 + 10.0 {
                    consider_ranked(e, 1, d);
                }
            }
        }
        for (e, tf, br) in nodes.scraps_q.iter() {
            let pos = tf.translation.truncate();
            if fog.is_revealed(Faction::Blue, pos) {
                let d = pos.distance(wpos);
                if d <= br.0 + 10.0 {
                    consider_ranked(e, 1, d);
                }
            }
        }
        for (e, tf, br, f) in nodes.forests_q.iter() {
            if f.remaining <= 0.05 {
                continue;
            }
            let pos = tf.translation.truncate();
            if fog.is_revealed(Faction::Blue, pos) {
                let d = pos.distance(wpos);
                if d <= br.0 + 10.0 {
                    consider_ranked(e, 1, d);
                }
            }
        }
        for (e, tf, br) in nodes.piles_q.iter() {
            let pos = tf.translation.truncate();
            if fog.is_revealed(Faction::Blue, pos) {
                let d = pos.distance(wpos);
                if d <= br.0 + 10.0 {
                    consider_ranked(e, 1, d);
                }
            }
        }
        for (e, tf, br, _) in nodes.oil_wells_q.iter() {
            let pos = tf.translation.truncate();
            if fog.is_revealed(Faction::Blue, pos) {
                let d = pos.distance(wpos);
                if d <= br.0 + 10.0 {
                    consider_ranked(e, 1, d);
                }
            }
        }
        let water_half = Vec2::splat(cfg.map.build_grid_size * 0.5);
        for (e, tf, w) in nodes.waters_q.iter() {
            if w.remaining <= WATER_DRY_EPS {
                continue;
            }
            let pos = tf.translation.truncate();
            if fog.is_revealed(Faction::Blue, pos)
                && box_signed_distance(wpos, pos, water_half) <= 2.0
            {
                consider_ranked(e, 2, pos.distance(wpos));
            }
        }

        control.selected = best.map(|(e, _, _)| e);
    }
}
