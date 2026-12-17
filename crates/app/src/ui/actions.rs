use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use sim::battle_groups::BattleGroupsState;
use sim::cliffs::TerrainElevation;
use sim::config::{EnemyAiDifficulty, EnemyAiMode, GameConfig};
use sim::core::MatchRestartRequest;
use sim::fog::FogOfWar;
use sim::map::{overlaps_box_footprint, snap_hub_to_grid};
use sim::perf::{PerfCollector, PerfScope};
use sim::types::*;

use crate::ui::{
    PendingUiActions, RightMenuUiTracker, SelectionUiTracker, UiAction, WorkerFocusKind,
};
use crate::{PlayerControl, SectorAssignMode, TransportLineExtend, TransportLineExtendEnd};

#[derive(SystemParam)]
pub(crate) struct UiWorldState<'w> {
    cfg: ResMut<'w, GameConfig>,
    control: ResMut<'w, PlayerControl>,
    sim: ResMut<'w, SimSpeed>,
    fog: ResMut<'w, FogOfWar>,
    battle_groups: ResMut<'w, BattleGroupsState>,
    restart: ResMut<'w, MatchRestartRequest>,
    tracker: ResMut<'w, SelectionUiTracker>,
    menu_tracker: ResMut<'w, RightMenuUiTracker>,
    terrain: Option<Res<'w, TerrainElevation>>,
}

type ActionSiteQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Transform,
        &'static BodyRadius,
        &'static mut ConstructionSite,
        Option<&'static mut TransportLineTile>,
    ),
    Without<Building>,
>;

type ActionBuildingQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Transform,
        &'static BodyRadius,
        &'static Building,
        Option<&'static mut TransportLineTile>,
    ),
    Without<ConstructionSite>,
>;

#[allow(clippy::type_complexity)]
type ActionHubQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut Transform,
        &'static BodyRadius,
        &'static mut HubState,
    ),
    (
        Without<OreDeposit>,
        Without<ScrapHeap>,
        Without<ForestTile>,
        Without<WaterTile>,
        Without<OilWell>,
        Without<ConstructionSite>,
        Without<Building>,
    ),
>;

#[derive(SystemParam)]
pub(crate) struct UiEntityQueries<'w, 's> {
    hubs_q: ActionHubQuery<'w, 's>,
    ores_q: Query<'w, 's, &'static Transform, With<OreDeposit>>,
    scraps_q: Query<'w, 's, &'static Transform, With<ScrapHeap>>,
    forests_q: Query<'w, 's, (&'static Transform, &'static ForestTile)>,
    waters_q: Query<'w, 's, (&'static Transform, &'static WaterTile)>,
    oil_wells_q: Query<'w, 's, &'static Transform, With<OilWell>>,
    factory_q: Query<'w, 's, &'static mut FactoryState>,
    chemical_q: Query<'w, 's, &'static mut ChemicalPlantState>,
    drone_center_q: Query<'w, 's, &'static mut DroneCenterState>,
    fluid_q: Query<'w, 's, &'static mut FluidStorage>,
    inv_q: Query<'w, 's, &'static mut Inventory>,
    park_q: Query<'w, 's, &'static mut ParkingStationState>,
    combat_q: Query<'w, 's, &'static mut CombatUnit>,
    paused_q: Query<'w, 's, &'static mut ProductionPaused>,
    assign_q: Query<'w, 's, (Entity, &'static Faction, &'static TransportAssignment)>,
    worker_q: Query<'w, 's, &'static mut WorkerTask>,
    focus_q: Query<'w, 's, &'static mut WorkerFocus>,
    drones_q: Query<
        'w,
        's,
        (&'static Faction, &'static Drone, Has<MarkedForDecommission>),
        Without<HubState>,
    >,
    sites_q: ActionSiteQuery<'w, 's>,
    bldgs_q: ActionBuildingQuery<'w, 's>,
}

pub(crate) fn process_pending_ui_actions(
    mut commands: Commands,
    mut pending: ResMut<PendingUiActions>,
    perf: Option<Res<PerfCollector>>,
    mut state: UiWorldState,
    mut queries: UiEntityQueries,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::AppUiInput));
    if pending.queue.is_empty() {
        return;
    }
    let actions: Vec<UiAction> = std::mem::take(&mut pending.queue);

    for action in actions {
        state.tracker.last_signature = u64::MAX; // force selection panel refresh
        state.menu_tracker.last_signature = u64::MAX; // force right-side menu refresh
        match action {
            UiAction::ToggleRightMenu(menu) => {
                if state.control.open_menu == Some(menu) {
                    state.control.open_menu = None;
                    state.control.assigning_sector = None;
                    state.control.sector_line_draft.clear();
                } else {
                    state.control.open_menu = Some(menu);
                    if menu != crate::RightMenu::Army {
                        state.control.assigning_sector = None;
                        state.control.sector_line_draft.clear();
                    }
                }
            }
            UiAction::CloseRightMenu => {
                state.control.open_menu = None;
                state.control.assigning_sector = None;
                state.control.sector_line_draft.clear();
                state.control.sector_flip_facing = false;
            }
            UiAction::SelectBuild(kind) => {
                state.control.assigning_transport = None;
                state.control.assigning_miner = None;
                state.control.assigning_recycling = None;
                state.control.targeting_surveil = None;
                state.control.assigning_sector = None;
                state.control.sector_line_draft.clear();
                state.control.sector_flip_facing = false;
                state.control.trench_start = None;
                state.control.transport_line_points.clear();
                state.control.extending_transport_line = None;
                state.control.pipe_points.clear();
                state.control.road_points.clear();
                state.control.power_pole_points.clear();
                state.control.power_pole_anchor_existing = None;
                state.control.placing = Some(kind);
            }
            UiAction::SetRoadChunkSize(size) => {
                state.control.road_chunk_size = size;
                state.control.road_points.clear();
            }
            UiAction::CancelPlacement => {
                state.control.placing = None;
                state.control.trench_start = None;
                state.control.transport_line_points.clear();
                state.control.extending_transport_line = None;
                state.control.pipe_points.clear();
                state.control.road_points.clear();
                state.control.power_pole_points.clear();
                state.control.power_pole_anchor_existing = None;
                state.control.assigning_transport = None;
                state.control.assigning_miner = None;
                state.control.assigning_recycling = None;
                state.control.targeting_surveil = None;
                state.control.assigning_sector = None;
                state.control.sector_line_draft.clear();
                state.control.sector_flip_facing = false;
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
            UiAction::CycleEnemyAi => {
                match (state.cfg.enemy_ai.mode, state.cfg.enemy_ai.difficulty) {
                    (EnemyAiMode::Disabled, _) => {
                        state.cfg.enemy_ai.mode = EnemyAiMode::Spawner;
                        state.cfg.enemy_ai.difficulty = EnemyAiDifficulty::Easy;
                    }
                    (EnemyAiMode::Spawner, EnemyAiDifficulty::Easy) => {
                        state.cfg.enemy_ai.difficulty = EnemyAiDifficulty::Medium;
                    }
                    (EnemyAiMode::Spawner, EnemyAiDifficulty::Medium) => {
                        state.cfg.enemy_ai.difficulty = EnemyAiDifficulty::Hard;
                    }
                    (EnemyAiMode::Spawner, EnemyAiDifficulty::Hard)
                    | (EnemyAiMode::FullEconomy, _) => {
                        state.cfg.enemy_ai.mode = EnemyAiMode::Disabled;
                    }
                }
            }
            UiAction::RestartMatch => {
                state.restart.requested = true;
                state.restart.reload_config_from_disk = true;
                state.restart.next_seed = Some(crate::fresh_random_seed());
            }
            UiAction::DeployHub => {
                if let Some(sel) = state.control.selected {
                    let hub_half = hub_half_extents(&state.cfg);
                    let other_hubs: Vec<(Vec2, Vec2)> = queries
                        .hubs_q
                        .iter()
                        .filter(|(e, _, _, hs)| *e != sel && hs.mode == HubMode::Building)
                        .map(|(_, tf, _, _)| (tf.translation.truncate(), hub_half))
                        .collect();
                    if let Ok((_, mut htf, _, mut hub)) = queries.hubs_q.get_mut(sel) {
                        let snapped = snap_hub_to_grid(htf.translation.truncate(), &state.cfg);
                        let circle_obstacles = queries
                            .ores_q
                            .iter()
                            .map(|tf| (tf.translation.truncate(), state.cfg.map.ore_deposit_radius))
                            .chain(queries.scraps_q.iter().map(|tf| {
                                (tf.translation.truncate(), state.cfg.map.scrap_heap_radius)
                            }))
                            .chain(
                                queries
                                    .forests_q
                                    .iter()
                                    .filter(|(_, f)| f.remaining > 0.05)
                                    .map(|(tf, _)| {
                                        (
                                            tf.translation.truncate(),
                                            state.cfg.map.forest_tile_radius,
                                        )
                                    }),
                            )
                            .chain(queries.oil_wells_q.iter().map(|tf| {
                                (tf.translation.truncate(), state.cfg.map.oil_well_radius)
                            }));
                        let water_half = Vec2::splat(state.cfg.map.build_grid_size * 0.5);
                        let box_obstacles = queries
                            .bldgs_q
                            .iter()
                            .map(|(_, _, tf, _, b, _)| {
                                (tf.translation.truncate(), b.kind.half_extents(&state.cfg))
                            })
                            .chain(queries.sites_q.iter().map(|(_, _, tf, _, s, _)| {
                                (tf.translation.truncate(), s.kind.half_extents(&state.cfg))
                            }))
                            .chain(
                                queries
                                    .waters_q
                                    .iter()
                                    .filter(|(_, w)| w.remaining > WATER_DRY_EPS)
                                    .map(|(tf, _)| (tf.translation.truncate(), water_half)),
                            )
                            .chain(other_hubs);
                        let blocked = overlaps_box_footprint(
                            snapped,
                            hub_half,
                            circle_obstacles,
                            box_obstacles,
                        ) || state
                            .terrain
                            .as_deref()
                            .is_some_and(|t| t.overlaps_cliff_or_ramp_footprint(snapped, hub_half));
                        if !blocked {
                            htf.translation.x = snapped.x;
                            htf.translation.y = snapped.y;
                            hub.mode = HubMode::Building;
                            hub.move_target = None;
                        }
                    }
                }
            }
            UiAction::QueueHubDrone(kind) => {
                if let Some(sel) = state.control.selected
                    && let Ok((_, _, _, mut hub)) = queries.hubs_q.get_mut(sel)
                {
                    hub.build_queue.push_back(kind);
                }
            }
            UiAction::CancelHubLast => {
                if let Some(sel) = state.control.selected
                    && let Ok((_, _, _, mut hub)) = queries.hubs_q.get_mut(sel)
                {
                    hub.build_queue.pop_back();
                    if hub.build_queue.is_empty() {
                        hub.production_progress = 0.0;
                    }
                }
            }
            UiAction::ClearHubQueue => {
                if let Some(sel) = state.control.selected
                    && let Ok((_, _, _, mut hub)) = queries.hubs_q.get_mut(sel)
                {
                    hub.build_queue.clear();
                    hub.production_progress = 0.0;
                }
            }
            UiAction::SetBattleGroupStance(group_id, stance) => {
                state
                    .battle_groups
                    .set_group_stance(Faction::Blue, group_id, stance);
            }
            UiAction::SelectBattleGroup(group_id) => {
                state.control.assigning_sector = None;
                state.control.sector_line_draft.clear();
                state.control.sector_flip_facing = false;
                state.control.selected_battle_group =
                    if state.control.selected_battle_group == Some(group_id) {
                        None
                    } else {
                        Some(group_id)
                    };
            }
            UiAction::StartAssignHoldSector(group_id) => {
                if let Some(group) = state.battle_groups.group(Faction::Blue, group_id)
                    && group.command_ready
                {
                    state.control.selected_battle_group = Some(group_id);
                    state.control.single_sector_orientation = group.hold_single_orientation;
                    state.control.placing = None;
                    state.control.trench_start = None;
                    state.control.transport_line_points.clear();
                    state.control.extending_transport_line = None;
                    state.control.pipe_points.clear();
                    state.control.road_points.clear();
                    state.control.power_pole_points.clear();
                    state.control.power_pole_anchor_existing = None;
                    state.control.assigning_transport = None;
                    state.control.assigning_miner = None;
                    state.control.assigning_recycling = None;
                    state.control.targeting_surveil = None;
                    state.control.sector_line_draft.clear();
                    state.control.sector_flip_facing = false;
                    state.control.assigning_sector = if state.control.assigning_sector
                        == Some((group_id, SectorAssignMode::Hold))
                    {
                        None
                    } else {
                        Some((group_id, SectorAssignMode::Hold))
                    };
                }
            }
            UiAction::StartAssignRetreatSector(group_id) => {
                if let Some(group) = state.battle_groups.group(Faction::Blue, group_id)
                    && group.command_ready
                    && group.has_hold_sector_line()
                {
                    state.control.selected_battle_group = Some(group_id);
                    state.control.single_sector_orientation = group.retreat_single_orientation;
                    state.control.placing = None;
                    state.control.trench_start = None;
                    state.control.transport_line_points.clear();
                    state.control.extending_transport_line = None;
                    state.control.pipe_points.clear();
                    state.control.road_points.clear();
                    state.control.power_pole_points.clear();
                    state.control.power_pole_anchor_existing = None;
                    state.control.assigning_transport = None;
                    state.control.assigning_miner = None;
                    state.control.assigning_recycling = None;
                    state.control.targeting_surveil = None;
                    state.control.sector_line_draft.clear();
                    state.control.sector_flip_facing = false;
                    state.control.assigning_sector = if state.control.assigning_sector
                        == Some((group_id, SectorAssignMode::Retreat))
                    {
                        None
                    } else {
                        Some((group_id, SectorAssignMode::Retreat))
                    };
                }
            }
            UiAction::ClearHoldSector(group_id) => {
                state.battle_groups.set_group_hold_line(
                    Faction::Blue,
                    group_id,
                    Vec::new(),
                    None,
                    &state.cfg,
                );
                if state.control.assigning_sector == Some((group_id, SectorAssignMode::Retreat)) {
                    state.control.assigning_sector = None;
                    state.control.sector_line_draft.clear();
                }
            }
            UiAction::ClearRetreatSector(group_id) => {
                state.battle_groups.set_group_retreat_line(
                    Faction::Blue,
                    group_id,
                    Vec::new(),
                    None,
                    &state.cfg,
                );
            }
            UiAction::ToggleHoldOrientation(group_id) => {
                state
                    .battle_groups
                    .toggle_group_hold_orientation(Faction::Blue, group_id);
                if let Some(g) = state.battle_groups.group(Faction::Blue, group_id)
                    && state.control.assigning_sector == Some((group_id, SectorAssignMode::Hold))
                {
                    state.control.single_sector_orientation = g.hold_single_orientation;
                }
            }
            UiAction::ToggleRetreatOrientation(group_id) => {
                state
                    .battle_groups
                    .toggle_group_retreat_orientation(Faction::Blue, group_id);
                if let Some(g) = state.battle_groups.group(Faction::Blue, group_id)
                    && state.control.assigning_sector == Some((group_id, SectorAssignMode::Retreat))
                {
                    state.control.single_sector_orientation = g.retreat_single_orientation;
                }
            }
            UiAction::FlipHoldFacing(group_id) => {
                state
                    .battle_groups
                    .flip_group_hold_facing(Faction::Blue, group_id);
            }
            UiAction::FlipRetreatFacing(group_id) => {
                state
                    .battle_groups
                    .flip_group_retreat_facing(Faction::Blue, group_id);
            }
            UiAction::ToggleBlueSpawner => {
                state.cfg.enemy_ai.spawner.blue_spawner_enabled =
                    !state.cfg.enemy_ai.spawner.blue_spawner_enabled;
            }
            UiAction::SetFactoryRecipe(opt) => {
                if let Some(sel) = state.control.selected
                    && let Ok(mut fac) = queries.factory_q.get_mut(sel)
                {
                    fac.selected = opt;
                    if opt.is_none() {
                        fac.active = None;
                        fac.switching_to = None;
                        fac.switch_timer = 0.0;
                        fac.progress = 0.0;
                    }
                }
            }
            UiAction::SetChemicalRecipe(opt) => {
                if let Some(sel) = state.control.selected
                    && let Ok(mut chem) = queries.chemical_q.get_mut(sel)
                    && chem.selected != opt
                {
                    chem.selected = opt;
                    if opt.is_none() {
                        chem.active = None;
                        chem.switching_to = None;
                        chem.switch_timer = 0.0;
                        chem.progress = 0.0;
                    }
                }
            }
            UiAction::SetFluidFilter(opt) => {
                if let Some(sel) = state.control.selected
                    && let Ok(mut fl) = queries.fluid_q.get_mut(sel)
                {
                    fl.filter = opt;
                    if let Ok(mut wt) = queries.worker_q.get_mut(sel)
                        && let WorkerBehavior::TankerPickup { fluid, .. } = wt.state
                        && opt.is_some_and(|f| f != fluid)
                    {
                        wt.state = WorkerBehavior::Idle;
                    }
                }
            }
            UiAction::FlushFluidTank => {
                if let Some(sel) = state.control.selected
                    && let Ok(mut fl) = queries.fluid_q.get_mut(sel)
                {
                    fl.flush();
                    if let Ok(mut wt) = queries.worker_q.get_mut(sel)
                        && matches!(wt.state, WorkerBehavior::TankerDeliver { .. })
                    {
                        wt.state = WorkerBehavior::Idle;
                    }
                }
            }
            UiAction::ToggleBuildingPause => {
                if let Some(sel) = state.control.selected
                    && let Ok(mut p) = queries.paused_q.get_mut(sel)
                {
                    p.0 = !p.0;
                }
            }
            UiAction::ToggleInventoryWhitelist => {
                if let Some(sel) = state.control.selected
                    && let Ok(mut inv) = queries.inv_q.get_mut(sel)
                {
                    inv.toggle_whitelist();
                    if let Ok(mut wt) = queries.worker_q.get_mut(sel)
                        && let WorkerBehavior::TransportPickup { resource, .. } = wt.state
                        && !inv.accepts(resource)
                    {
                        wt.state = WorkerBehavior::Idle;
                    }
                }
            }
            UiAction::ToggleInventoryWhitelistItem(res) => {
                if let Some(sel) = state.control.selected
                    && let Ok(mut inv) = queries.inv_q.get_mut(sel)
                {
                    inv.toggle_whitelist_item(res);
                    if let Ok(mut wt) = queries.worker_q.get_mut(sel)
                        && let WorkerBehavior::TransportPickup { resource, .. } = wt.state
                        && !inv.accepts(resource)
                    {
                        wt.state = WorkerBehavior::Idle;
                    }
                }
            }
            UiAction::ToggleInventoryRemovalMark(res) => {
                if let Some(sel) = state.control.selected
                    && queries.hubs_q.get(sel).is_err()
                    && let Ok(mut inv) = queries.inv_q.get_mut(sel)
                {
                    inv.toggle_removal_mark(res);
                    if inv.is_marked_for_removal(res)
                        && let Ok(mut wt) = queries.worker_q.get_mut(sel)
                        && matches!(
                            wt.state,
                            WorkerBehavior::Mining(_)
                                | WorkerBehavior::HarvestingScrap(_)
                                | WorkerBehavior::HarvestingWood(_)
                                | WorkerBehavior::MovingToPark(_)
                                | WorkerBehavior::Parked(_)
                        )
                    {
                        wt.state = WorkerBehavior::Idle;
                    }
                }
            }
            UiAction::ToggleWorkerFocus(focus_kind) => {
                if let Some(sel) = state.control.selected
                    && let Ok(mut focus) = queries.focus_q.get_mut(sel)
                {
                    match focus_kind {
                        WorkerFocusKind::Harvest => focus.harvest = !focus.harvest,
                        WorkerFocusKind::Transport => focus.transport = !focus.transport,
                        WorkerFocusKind::Construction => focus.construction = !focus.construction,
                    }
                    if let Ok(mut wt) = queries.worker_q.get_mut(sel)
                        && !matches!(
                            wt.state,
                            WorkerBehavior::SeekingRecharge(_)
                                | WorkerBehavior::SeekingFuel { .. }
                                | WorkerBehavior::TransportDeliver { .. }
                                | WorkerBehavior::DeliveringBatteryToWorker(_)
                        )
                    {
                        wt.state = WorkerBehavior::Idle;
                    }
                }
            }
            UiAction::ToggleSupplyCacheFilter(rk) => {
                if let Some(sel) = state.control.selected
                    && let Ok(mut inv) = queries.inv_q.get_mut(sel)
                {
                    inv.toggle_filter(rk, &ResourceKind::SUPPLY_CACHE_TYPES);
                }
            }
            UiAction::ToggleParkingFilter(dk) => {
                if let Some(sel) = state.control.selected
                    && let Ok(mut park) = queries.park_q.get_mut(sel)
                {
                    park.toggle_allowed(dk);
                }
            }
            UiAction::ToggleSupplyDroneFilter(rk) => {
                if let Some(sel) = state.control.selected
                    && let Ok(mut inv) = queries.inv_q.get_mut(sel)
                {
                    inv.toggle_filter(rk, &ResourceKind::ACTIVE_SUPPLY_TYPES);
                }
            }
            UiAction::ToggleArtilleryContinuous => {
                if let Some(sel) = state.control.selected
                    && let Ok(mut c) = queries.combat_q.get_mut(sel)
                {
                    c.continuous_fire = !c.continuous_fire;
                }
            }
            UiAction::StartAssignTransport => {
                if let Some(sel) = state.control.selected {
                    state.control.placing = None;
                    state.control.trench_start = None;
                    state.control.transport_line_points.clear();
                    state.control.extending_transport_line = None;
                    state.control.assigning_miner = None;
                    state.control.assigning_recycling = None;
                    state.control.targeting_surveil = None;
                    state.control.assigning_transport = Some(sel);
                }
            }
            UiAction::ClearTransportAssignment => {
                if let Some(sel) = state.control.selected {
                    if let Ok(mut wt) = queries.worker_q.get_mut(sel) {
                        commands.entity(sel).try_remove::<TransportAssignment>();
                        if matches!(
                            wt.state,
                            WorkerBehavior::TransportPickup { .. }
                                | WorkerBehavior::TransportDeliver { .. }
                        ) {
                            wt.state = WorkerBehavior::Idle;
                        }
                    }
                    state.control.assigning_transport = None;
                }
            }
            UiAction::UnassignTransportLine(line_id) => {
                let assigned_drones: Vec<Entity> = queries
                    .assign_q
                    .iter()
                    .filter(|(_, f, a)| **f == Faction::Blue && a.line_id == line_id)
                    .map(|(e, _, _)| e)
                    .collect();
                for de in assigned_drones {
                    commands.entity(de).try_remove::<TransportAssignment>();
                    if let Ok(mut wt) = queries.worker_q.get_mut(de)
                        && matches!(
                            wt.state,
                            WorkerBehavior::TransportPickup { .. }
                                | WorkerBehavior::TransportDeliver { .. }
                        )
                    {
                        wt.state = WorkerBehavior::Idle;
                    }
                }
            }
            UiAction::ReverseTransportLine(line_id) => {
                let mut max_order = 0usize;
                let mut found = false;
                for (_, f, _, _, _, tile) in queries.bldgs_q.iter() {
                    if *f == Faction::Blue
                        && let Some(t) = tile
                        && t.line_id == line_id
                    {
                        max_order = max_order.max(t.order);
                        found = true;
                    }
                }
                for (_, f, _, _, _, tile) in queries.sites_q.iter() {
                    if *f == Faction::Blue
                        && let Some(t) = tile
                        && t.line_id == line_id
                    {
                        max_order = max_order.max(t.order);
                        found = true;
                    }
                }
                if found {
                    for (_, f, _, _, _, tile) in queries.bldgs_q.iter_mut() {
                        if *f == Faction::Blue
                            && let Some(mut t) = tile
                            && t.line_id == line_id
                        {
                            t.order = max_order.saturating_sub(t.order);
                        }
                    }
                    for (_, f, _, _, _, tile) in queries.sites_q.iter_mut() {
                        if *f == Faction::Blue
                            && let Some(mut t) = tile
                            && t.line_id == line_id
                        {
                            t.order = max_order.saturating_sub(t.order);
                        }
                    }
                    let assigned_drones: Vec<Entity> = queries
                        .assign_q
                        .iter()
                        .filter(|(_, f, a)| **f == Faction::Blue && a.line_id == line_id)
                        .map(|(e, _, _)| e)
                        .collect();
                    for de in assigned_drones {
                        if let Ok(mut wt) = queries.worker_q.get_mut(de)
                            && matches!(wt.state, WorkerBehavior::TransportPickup { .. })
                        {
                            wt.state = WorkerBehavior::Idle;
                        }
                    }
                }
            }
            UiAction::StartExtendTransportLine(line_id, end) => {
                let mut best: Option<(usize, (i32, i32))> = None;
                let mut consider = |t: &TransportLineTile| {
                    if t.line_id != line_id {
                        return;
                    }
                    let better = match (best, end) {
                        (None, _) => true,
                        (Some((ord, _)), TransportLineExtendEnd::Start) => t.order < ord,
                        (Some((ord, _)), TransportLineExtendEnd::End) => t.order > ord,
                    };
                    if better {
                        best = Some((t.order, t.cell));
                    }
                };
                for (_, f, _, _, _, tile) in queries.bldgs_q.iter() {
                    if *f == Faction::Blue
                        && let Some(t) = tile
                    {
                        consider(t);
                    }
                }
                for (_, f, _, _, s, tile) in queries.sites_q.iter() {
                    if *f == Faction::Blue
                        && !s.cancelled
                        && let Some(t) = tile
                    {
                        consider(t);
                    }
                }
                if let Some((_, anchor_cell)) = best {
                    state.control.selected = None;
                    state.control.assigning_transport = None;
                    state.control.assigning_miner = None;
                    state.control.assigning_recycling = None;
                    state.control.targeting_surveil = None;
                    state.control.trench_start = None;
                    state.control.placing = Some(BuildingKind::TransportLine);
                    state.control.extending_transport_line =
                        Some(TransportLineExtend { line_id, end });
                    state.control.transport_line_points = vec![anchor_cell];
                }
            }
            UiAction::DemolishTransportLine(line_id) => {
                for (be, f, _, _, _, tile) in queries.bldgs_q.iter() {
                    if *f == Faction::Blue && tile.is_some_and(|t| t.line_id == line_id) {
                        commands
                            .entity(be)
                            .try_insert(DemolitionOrder::new(state.cfg.health.demolition_time));
                    }
                }
                for (se, f, _, _, mut site, tile) in queries.sites_q.iter_mut() {
                    if *f == Faction::Blue && tile.is_some_and(|t| t.line_id == line_id) {
                        if site.total_delivered() > 0.05 {
                            site.cancelled = true;
                        } else {
                            commands.entity(se).try_despawn();
                            if state.control.selected == Some(se) {
                                state.control.selected = None;
                            }
                        }
                    }
                }
            }
            UiAction::StartAssignMiner => {
                if let Some(sel) = state.control.selected {
                    state.control.placing = None;
                    state.control.trench_start = None;
                    state.control.transport_line_points.clear();
                    state.control.extending_transport_line = None;
                    state.control.assigning_transport = None;
                    state.control.assigning_recycling = None;
                    state.control.targeting_surveil = None;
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
            UiAction::StartAssignRecycling => {
                if let Some(sel) = state.control.selected {
                    state.control.placing = None;
                    state.control.trench_start = None;
                    state.control.transport_line_points.clear();
                    state.control.extending_transport_line = None;
                    state.control.assigning_transport = None;
                    state.control.assigning_miner = None;
                    state.control.assigning_recycling = Some(sel);
                    state.control.targeting_surveil = None;
                }
            }
            UiAction::ClearRecyclingAssignment => {
                if let Some(sel) = state.control.selected {
                    if let Ok(mut wt) = queries.worker_q.get_mut(sel) {
                        commands.entity(sel).try_remove::<RecyclingAssignment>();
                        if matches!(wt.state, WorkerBehavior::SortingScrap { .. }) {
                            wt.state = WorkerBehavior::Idle;
                        }
                    }
                    state.control.assigning_recycling = None;
                    state.control.targeting_surveil = None;
                }
            }
            UiAction::StartSurveil => {
                if let Some(sel) = state.control.selected {
                    state.control.placing = None;
                    state.control.trench_start = None;
                    state.control.transport_line_points.clear();
                    state.control.extending_transport_line = None;
                    state.control.pipe_points.clear();
                    state.control.road_points.clear();
                    state.control.power_pole_points.clear();
                    state.control.power_pole_anchor_existing = None;
                    state.control.assigning_transport = None;
                    state.control.assigning_miner = None;
                    state.control.assigning_recycling = None;
                    state.control.targeting_surveil =
                        if state.control.targeting_surveil == Some(sel) {
                            None
                        } else {
                            Some(sel)
                        };
                }
            }
            UiAction::ToggleDecommission => {
                if let Some(sel) = state.control.selected
                    && let Ok((faction, drone, marked)) = queries.drones_q.get(sel)
                    && *faction == Faction::Blue
                    && drone.kind != DroneKind::Hub
                {
                    if marked {
                        commands.entity(sel).try_remove::<MarkedForDecommission>();
                    } else {
                        commands.entity(sel).try_insert(MarkedForDecommission);
                        commands.entity(sel).try_remove::<TransportAssignment>();
                        commands.entity(sel).try_remove::<RailSnapped>();
                        commands.entity(sel).try_remove::<MinerAssignment>();
                        commands.entity(sel).try_remove::<RecyclingAssignment>();
                        if let Ok(mut wt) = queries.worker_q.get_mut(sel) {
                            wt.state = WorkerBehavior::Idle;
                        }
                        if state.control.assigning_transport == Some(sel) {
                            state.control.assigning_transport = None;
                        }
                        if state.control.assigning_miner == Some(sel) {
                            state.control.assigning_miner = None;
                        }
                        if state.control.assigning_recycling == Some(sel) {
                            state.control.assigning_recycling = None;
                        }
                        if state.control.targeting_surveil == Some(sel) {
                            state.control.targeting_surveil = None;
                        }
                    }
                }
            }
            UiAction::BuildDroneCenterModule { slot, category } => {
                if let Some(sel) = state.control.selected
                    && let Ok(mut dc) = queries.drone_center_q.get_mut(sel)
                {
                    dc.request_module(slot, category);
                }
            }
            UiAction::CancelDroneCenterModule { slot } => {
                if let Some(sel) = state.control.selected
                    && let Ok(mut dc) = queries.drone_center_q.get_mut(sel)
                {
                    dc.cancel_waiting_module(slot);
                }
            }
            UiAction::DemolishDroneCenterModule { slot } => {
                if let Some(sel) = state.control.selected
                    && let Ok(mut dc) = queries.drone_center_q.get_mut(sel)
                {
                    dc.start_demolish_module(slot, &state.cfg);
                }
            }
            UiAction::QueueDemolition => {
                if let Some(sel) = state.control.selected
                    && queries.bldgs_q.get(sel).is_ok()
                {
                    commands
                        .entity(sel)
                        .try_insert(DemolitionOrder::new(state.cfg.health.demolition_time));
                }
            }
            UiAction::CancelConstruction => {
                if let Some(sel) = state.control.selected
                    && let Ok((_, _, _, _, mut site, _)) = queries.sites_q.get_mut(sel)
                {
                    if site.total_delivered() > 0.05 {
                        site.cancelled = true;
                    } else {
                        commands.entity(sel).try_despawn();
                        state.control.selected = None;
                    }
                }
            }
        }
    }
}
