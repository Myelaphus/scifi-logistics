use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use sim::config::GameConfig;
use sim::map::{
    build_transport_line_cells, compute_trench_line, overlaps_box_footprint, snap_hub_to_grid,
    world_to_build_grid,
};
use sim::types::*;

use crate::ui::hud::spawn_styled_button;
use crate::ui::{
    SelectionActionsRoot, SelectionBodyText, SelectionHeaderText, SelectionUiTracker, UiAction,
    WorkerFocusKind,
};
use crate::{PlayerControl, TransportLineExtendEnd};

/// Returns the configurable opt-in whitelist resource options for buildings that use
/// the shared checkbox whitelist UI.
fn building_whitelist_options(kind: BuildingKind) -> Option<&'static [ResourceKind]> {
    match kind {
        BuildingKind::Warehouse => Some(&ResourceKind::ACTIVE_CARGO_TYPES),
        BuildingKind::AmmoDepot => Some(&ResourceKind::AMMO_TYPES),
        _ => None,
    }
}

fn whitelist_ui_signature(inv: &Inventory, resources: &[ResourceKind]) -> u64 {
    let mask = resources
        .iter()
        .enumerate()
        .fold(0u64, |acc, (i, r)| acc | ((inv.accepts(*r) as u64) << i));
    mask ^ ((inv.is_whitelist_enabled() as u64) << 16)
}

fn append_whitelist_status(
    lines: &mut String,
    inv: &Inventory,
    all_label: &str,
    empty_label: &str,
) {
    if !inv.is_whitelist_enabled() {
        lines.push_str(&format!("\nFilter: {all_label}"));
    } else if inv.effective_allowed_mask().count() == 0 {
        lines.push_str(&format!("\nWhitelist: None ({empty_label})"));
    } else {
        lines.push_str("\nWhitelist: Active");
    }
}

fn spawn_whitelist_controls(
    parent: &mut ChildSpawnerCommands,
    inv: &Inventory,
    resources: &[ResourceKind],
) {
    let wl_enabled = inv.is_whitelist_enabled();
    let wl_label = if wl_enabled {
        "[x] Whitelist"
    } else {
        "[ ] Whitelist"
    };
    spawn_styled_button(
        parent,
        wl_label,
        UiAction::ToggleInventoryWhitelist,
        wl_enabled,
    );
    if wl_enabled {
        for &rk in resources {
            spawn_styled_button(
                parent,
                rk.label(),
                UiAction::ToggleInventoryWhitelistItem(rk),
                inv.accepts(rk),
            );
        }
    }
}

fn removal_marks_ui_signature(inv: &Inventory) -> u64 {
    let mut present_bits = 0u64;
    let mut marked_bits = 0u64;
    for (i, &rk) in ResourceKind::ALL.iter().enumerate() {
        if inv.amount(rk) > 0.05 {
            present_bits |= 1u64 << i;
        }
        if inv.is_marked_for_removal(rk) {
            marked_bits |= 1u64 << i;
        }
    }
    present_bits ^ (marked_bits << 16)
}

fn spawn_removal_mark_controls(parent: &mut ChildSpawnerCommands, inv: &Inventory) {
    let items: Vec<ResourceKind> = ResourceKind::ALL
        .into_iter()
        .filter(|&rk| inv.amount(rk) > 0.05 || inv.is_marked_for_removal(rk))
        .collect();
    if items.is_empty() {
        return;
    }
    parent.spawn((
        Node {
            width: Val::Percent(100.0),
            margin: UiRect::top(Val::Px(4.0)),
            ..default()
        },
        Text::new("Mark for Removal:".to_string()),
        TextFont {
            font_size: FontSize::Px(11.5),
            ..default()
        },
        TextColor(Color::srgb(1.0, 0.58, 0.42)),
    ));
    for rk in items {
        let marked = inv.is_marked_for_removal(rk);
        let lbl = if marked {
            format!("[x] Remove {}", rk.label())
        } else {
            format!("Remove {}", rk.label())
        };
        spawn_styled_button(
            parent,
            &lbl,
            UiAction::ToggleInventoryRemovalMark(rk),
            marked,
        );
    }
}

type PanelHubQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Transform,
        &'static BodyRadius,
        &'static Health,
        &'static Power,
        &'static Inventory,
        &'static HubState,
        &'static ProductionPaused,
    ),
    With<Drone>,
>;

type PanelBuildingQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Transform,
        &'static BodyRadius,
        &'static Building,
        &'static Health,
        &'static PowerStatus,
        &'static Inventory,
        Option<&'static FactoryState>,
        Option<&'static ParkingStationState>,
        Option<&'static DemolitionOrder>,
        Option<&'static TrenchState>,
        Option<&'static ProductionPaused>,
        Option<&'static TransportLineTile>,
    ),
>;

type PanelSiteQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Transform,
        &'static BodyRadius,
        &'static ConstructionSite,
        Option<&'static TransportLineTile>,
    ),
>;

type PanelDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Drone,
        &'static Health,
        (Option<&'static Power>, Option<&'static Fuel>),
        &'static Inventory,
        Option<&'static CombatUnit>,
        Option<&'static WorkerTask>,
        Option<&'static TransportAssignment>,
        Option<&'static MinerAssignment>,
        Option<&'static RecyclingAssignment>,
        Option<&'static WorkerFocus>,
        Option<&'static FluidStorage>,
        (
            Option<&'static AerialFlight>,
            Option<&'static AerialTask>,
            Has<MarkedForDecommission>,
            Has<OverCapDisabled>,
            Option<&'static TroopCarrier>,
            Option<&'static EmbarkedTroops>,
            Option<&'static MountedWeapon>,
            Option<&'static sim::battle_groups::BattleGroupMember>,
        ),
    ),
    Without<HubState>,
>;

type PanelBuildingInfraQuery<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static BodyHalfExtents>,
        Option<&'static WaterPumpState>,
        Option<&'static PipeTile>,
        Option<&'static PowerPlantState>,
        Option<&'static PowerPoleNode>,
        Option<&'static RecyclingPlantState>,
        (
            Option<&'static PumpjackState>,
            Option<&'static FluidStorage>,
            Option<&'static OilRefineryState>,
            Option<&'static ChemicalPlantState>,
            Option<&'static FuelingStationState>,
            Option<&'static LaunchStationState>,
            Option<&'static DroneCenterState>,
        ),
    ),
    With<Building>,
>;

#[derive(SystemParam)]
pub(crate) struct PanelWorldNodes<'w, 's> {
    ores_q: Query<'w, 's, (&'static Transform, &'static OreDeposit)>,
    scraps_q: Query<'w, 's, (&'static Transform, &'static ScrapHeap)>,
    forests_q: Query<'w, 's, (&'static Transform, &'static ForestTile)>,
    waters_q: Query<'w, 's, (&'static Transform, &'static WaterTile)>,
    oil_wells_q: Query<'w, 's, (&'static Transform, &'static OilWell)>,
    water_bodies: Res<'w, WaterBodies>,
    oil_reservoirs: Res<'w, OilReservoirs>,
    pipe_net: Res<'w, PipeNetworkState>,
    drone_caps: Res<'w, DroneCapState>,
    bldg_infra_q: PanelBuildingInfraQuery<'w, 's>,
    piles_q: Query<'w, 's, &'static ResourcePile>,
    terrain: Option<Res<'w, sim::cliffs::TerrainElevation>>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn sync_selection_panel(
    mut commands: Commands,
    time: Res<Time<Real>>,
    cfg: Res<GameConfig>,
    control: Res<PlayerControl>,
    mut tracker: ResMut<SelectionUiTracker>,
    mut header_q: Query<&mut Text, (With<SelectionHeaderText>, Without<SelectionBodyText>)>,
    mut body_q: Query<&mut Text, (With<SelectionBodyText>, Without<SelectionHeaderText>)>,
    actions_root_q: Query<(Entity, Option<&Children>), With<SelectionActionsRoot>>,
    hub_q: PanelHubQuery,
    nodes: PanelWorldNodes,
    bldg_q: PanelBuildingQuery,
    site_q: PanelSiteQuery,
    drone_q: PanelDroneQuery,
    perf: Option<Res<sim::perf::PerfCollector>>,
) {
    let _perf = perf
        .as_deref()
        .map(|p| p.scope(sim::perf::PerfScope::AppUiPanels));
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
        let snapped = snap_hub_to_grid(hpos, &cfg);
        let hub_half = hub_half_extents(&cfg);
        let circle_obstacles = nodes
            .ores_q
            .iter()
            .map(|(tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
            .chain(
                nodes
                    .scraps_q
                    .iter()
                    .map(|(tf, _)| (tf.translation.truncate(), cfg.map.scrap_heap_radius)),
            )
            .chain(
                nodes
                    .forests_q
                    .iter()
                    .filter(|(_, f)| f.remaining > 0.05)
                    .map(|(tf, _)| (tf.translation.truncate(), cfg.map.forest_tile_radius)),
            )
            .chain(
                nodes
                    .oil_wells_q
                    .iter()
                    .map(|(tf, _)| (tf.translation.truncate(), cfg.map.oil_well_radius)),
            );
        let water_half = Vec2::splat(cfg.map.build_grid_size * 0.5);
        let box_obstacles = bldg_q
            .iter()
            .map(|(_, tf, _, b, _, _, _, _, _, _, _, _, _)| {
                (tf.translation.truncate(), b.kind.half_extents(&cfg))
            })
            .chain(
                site_q
                    .iter()
                    .map(|(_, tf, _, s, _)| (tf.translation.truncate(), s.kind.half_extents(&cfg))),
            )
            .chain(
                nodes
                    .waters_q
                    .iter()
                    .filter(|(_, w)| w.remaining > WATER_DRY_EPS)
                    .map(|(tf, _)| (tf.translation.truncate(), water_half)),
            )
            .chain(hub_q.iter().filter_map(|(he, tf, _, _, _, _, hs, _)| {
                if he != sel_e && hs.mode == HubMode::Building {
                    Some((tf.translation.truncate(), hub_half))
                } else {
                    None
                }
            }));
        overlaps_box_footprint(snapped, hub_half, circle_obstacles, box_obstacles)
            || nodes
                .terrain
                .as_deref()
                .is_some_and(|t| t.overlaps_cliff_or_ramp_footprint(snapped, hub_half))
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
            } else if let Ok((_, _, _, b, _, _, inv, fac, park, demo, _, bp, line_tile)) =
                bldg_q.get(e)
            {
                let mut s = 1000 + b.kind as u64;
                if let Some(lt) = line_tile {
                    let has_drone = drone_q.iter().any(|(df, _, _, _, _, _, _, a, ..)| {
                        *df == Faction::Blue && a.is_some_and(|asgn| asgn.line_id == lt.line_id)
                    });
                    s = s.wrapping_mul(31) ^ (lt.line_id << 1) ^ (has_drone as u64);
                }
                if let Some(f) = fac {
                    let recipe_code: u64 = match f.selected {
                        None => 0,
                        Some(FactoryRecipe::Drone(dk)) => 100 + dk as u64,
                        Some(FactoryRecipe::Ammo(rk)) => 200 + rk as u64,
                        Some(FactoryRecipe::ArmorPlate) => 300,
                        Some(FactoryRecipe::BatteryPack) => 400,
                    };
                    s = s.wrapping_mul(31) ^ recipe_code;
                }
                if let Ok((_, _, _, _, _, _, (_, tank_opt, _, chem_opt, _, _, dc_opt))) =
                    nodes.bldg_infra_q.get(e)
                {
                    if let Some(chem) = chem_opt {
                        let ccode: u64 = match chem.selected {
                            None => 0,
                            Some(ChemicalRecipe::SulfuricAcid) => 1,
                            Some(ChemicalRecipe::SodiumHydroxide) => 2,
                            Some(ChemicalRecipe::WoodPulp) => 3,
                            Some(ChemicalRecipe::Ammonia) => 4,
                            Some(ChemicalRecipe::NitricAcid) => 5,
                            Some(ChemicalRecipe::SingleBaseGunpowder) => 6,
                        };
                        s = s.wrapping_mul(31) ^ (ccode << 8);
                    }
                    if b.kind == BuildingKind::StorageTank
                        && let Some(tank) = tank_opt
                    {
                        let fcode: u64 = tank.filter.map(|fk| fk as u64 + 1).unwrap_or(0);
                        let non_empty = (!tank.is_empty()) as u64;
                        s = s.wrapping_mul(31) ^ (fcode << 12) ^ (non_empty << 16);
                    }
                    if let Some(dc) = dc_opt {
                        let mut dc_bits = 0u64;
                        for (idx, slot) in dc.slots.iter().enumerate() {
                            let code: u64 = match *slot {
                                DroneCenterModuleSlot::Empty => 0,
                                DroneCenterModuleSlot::WaitingResources { category } => {
                                    1 + category.index() as u64
                                }
                                DroneCenterModuleSlot::Constructing { category, .. } => {
                                    5 + category.index() as u64
                                }
                                DroneCenterModuleSlot::Active { category } => {
                                    9 + category.index() as u64
                                }
                                DroneCenterModuleSlot::Demolishing { category, .. } => {
                                    13 + category.index() as u64
                                }
                            };
                            dc_bits |= code << (idx * 5);
                        }
                        s = s.wrapping_mul(31) ^ (dc_bits << 20);
                    }
                }
                if let Some(p) = park {
                    let mask = DroneKind::WORKER_TYPES
                        .iter()
                        .enumerate()
                        .fold(0u64, |acc, (i, k)| acc | ((p.accepts(*k) as u64) << i));
                    s = s.wrapping_mul(31) ^ mask;
                }
                if let Some(wl_opts) = building_whitelist_options(b.kind) {
                    s = s.wrapping_mul(31) ^ whitelist_ui_signature(inv, wl_opts);
                } else if b.kind == BuildingKind::SupplyCache {
                    let mask = ResourceKind::SUPPLY_CACHE_TYPES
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
                s = s.wrapping_mul(31) ^ removal_marks_ui_signature(inv);
                s
            } else if let Ok((_, _, _, s, line_tile)) = site_q.get(e) {
                (2000 + line_tile.map(|t| t.line_id).unwrap_or(0)) ^ ((s.cancelled as u64) << 32)
            } else if let Ok((
                _,
                d,
                _,
                _,
                inv,
                c,
                _,
                assign,
                miner_assign,
                recycling_assign,
                wfocus,
                fluid_opt,
                (_, _, marked_decomm, over_cap, _, _, _, _),
            )) = drone_q.get(e)
            {
                let mut s = 3000 + d.kind as u64;
                if marked_decomm {
                    s ^= 0xD3C0;
                }
                if over_cap {
                    s ^= 0xCA95;
                }
                if d.kind == DroneKind::Tanker
                    && let Some(fs) = fluid_opt
                {
                    let fcode = fs.filter.map(|fk| fk as u64 + 1).unwrap_or(0);
                    let non_empty = (!fs.is_empty()) as u64;
                    s = s.wrapping_mul(31) ^ (fcode << 20) ^ (non_empty << 23);
                }
                if d.kind == DroneKind::Transport {
                    s = s.wrapping_mul(31)
                        ^ whitelist_ui_signature(inv, &ResourceKind::ACTIVE_CARGO_TYPES);
                }
                if d.kind == DroneKind::Supply {
                    let mask = ResourceKind::ACTIVE_SUPPLY_TYPES
                        .iter()
                        .enumerate()
                        .fold(0u64, |acc, (i, r)| acc | ((inv.accepts(*r) as u64) << i));
                    s = s.wrapping_mul(31) ^ mask;
                }
                if let Some(wf) = wfocus {
                    let fbits = (wf.harvest as u64)
                        | ((wf.transport as u64) << 1)
                        | ((wf.construction as u64) << 2);
                    s = s.wrapping_mul(31) ^ (fbits << 24);
                }
                if d.kind.is_worker_class() {
                    s = s.wrapping_mul(31) ^ removal_marks_ui_signature(inv);
                }
                if let Some(cu) = c {
                    s = s.wrapping_mul(31) ^ (cu.continuous_fire as u64);
                }
                if let Some(a) = assign {
                    s = s.wrapping_mul(31) ^ (a.line_id.wrapping_add(1) << 16);
                }
                if let Some(ma) = miner_assign {
                    s = s.wrapping_mul(31) ^ ma.ore_deposit.to_bits();
                }
                if let Some(ra) = recycling_assign {
                    s = s.wrapping_mul(31) ^ ra.plant.to_bits() ^ 0x5A5A;
                }
                if control.assigning_transport == Some(e) {
                    s ^= 0xCAFE;
                }
                if control.assigning_miner == Some(e) {
                    s ^= 0xF00D;
                }
                if control.assigning_recycling == Some(e) {
                    s ^= 0xBEE5;
                }
                if control.targeting_surveil == Some(e) {
                    s ^= 0x5047;
                }
                s
            } else if nodes.ores_q.get(e).is_ok() {
                4000
            } else if nodes.forests_q.get(e).is_ok() {
                4200
            } else if nodes.waters_q.get(e).is_ok() {
                4300
            } else if nodes.oil_wells_q.get(e).is_ok() {
                4400
            } else if nodes.piles_q.get(e).is_ok() {
                4500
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
            } else if kind == BuildingKind::TransportLine {
                if let Some(ext) = control.extending_transport_line {
                    let end_lbl = match ext.end {
                        TransportLineExtendEnd::End => "End",
                        TransportLineExtendEnd::Start => "Start",
                    };
                    header.0 = format!("Extending Line #{} ({})", ext.line_id, end_lbl);
                    let preview_end = control.cursor_world.map(|w| world_to_build_grid(w, &cfg));
                    let all_cells =
                        build_transport_line_cells(&control.transport_line_points, preview_end);
                    let added = all_cells.len().saturating_sub(1);
                    let cost = added as f32 * cfg.buildings.transport_line.metal_cost;
                    body.0 = format!(
                        "Extending from {}: +{} tiles ({:.0}m total)\nLMB elsewhere: lock waypoint | LMB terminus or Enter: build\nRight-click at any point to cancel.",
                        end_lbl, added, cost
                    );
                } else if control.transport_line_points.is_empty() {
                    body.0 = format!(
                        "Cost: {:.0} Metal / tile\nLeft-click an empty tile to start a new line,\nor click an existing line's Start/End tile to extend it.\nRight-click or Esc to cancel.",
                        cfg.buildings.transport_line.metal_cost
                    );
                } else {
                    let preview_end = control.cursor_world.map(|w| world_to_build_grid(w, &cfg));
                    let cells =
                        build_transport_line_cells(&control.transport_line_points, preview_end);
                    let cost = cells.len() as f32 * cfg.buildings.transport_line.metal_cost;
                    body.0 = format!(
                        "Drawing path: {} tiles ({:.0}m total)\nLMB elsewhere: lock waypoint | LMB terminus or Enter: build\nRight-click at any point to cancel.",
                        cells.len(),
                        cost
                    );
                }
            } else {
                body.0 = format!(
                    "Cost: {:.0} Metal (grid-snapped)\nLeft-click to place (Shift: multi).\nRight-click or Esc to cancel.",
                    kind.stats(&cfg).metal_cost
                );
            }
        } else {
            header.0 = "No Selection".into();
            body.0 = "Click Blue Hub, building, Transport Line, or drone.\nTaskbar: Buildings [B] | Army [G] | Keys 1-9, 0, -, =.".into();
        }
        return;
    };

    // Hub Drone
    if let Ok((_, htf, _, health, power, inv, hub, hub_paused)) = hub_q.get(entity) {
        let deploy_blocked =
            hub.mode == HubMode::Vehicle && hub_deploy_blocked(entity, htf.translation.truncate());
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
            "HP: {:.0}/{:.0} ({})\nPower: {:.0}/{:.0}\nMetal: {:.0}/{:.0}\nBattery Packs: {:.0}/{:.0}",
            health.current,
            health.max,
            health.tier(&cfg.health).label(),
            power.current,
            power.max,
            inv.amount(ResourceKind::Metal),
            inv.general_capacity(),
            inv.amount(ResourceKind::BatteryPack),
            inv.dedicated_capacity(ResourceKind::BatteryPack),
        );
        if inv.amount(ResourceKind::LightAmmo) > 0.1 {
            lines.push_str(&format!(
                " | Light Ammo: {:.0}",
                inv.amount(ResourceKind::LightAmmo)
            ));
        }
        if deploy_blocked {
            lines.push_str("\nCannot deploy: Area obstructed");
        }
        if hub.mode == HubMode::Building {
            if let Some(&front) = hub.build_queue.front() {
                let total_t =
                    (front.stats(&cfg).build_time * cfg.drones.hub.hub_build_time_mult).max(0.1);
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
            commands
                .entity(actions_root)
                .with_children(|a| match hub.mode {
                    HubMode::Vehicle => {
                        if deploy_blocked {
                            spawn_styled_button(a, "Deploy Blocked", UiAction::DeployHub, false);
                        } else {
                            spawn_styled_button(
                                a,
                                "Deploy to Building Mode",
                                UiAction::DeployHub,
                                true,
                            );
                        }
                    }
                    HubMode::Building => {
                        for &dk in &DroneKind::HUB_BUILDABLE {
                            let dstats = dk.stats(&cfg);
                            let lbl = if dstats.battery_pack_cost > 0.0 {
                                format!(
                                    "+ {} ({}m+{}b)",
                                    dk.label(),
                                    dstats.metal_cost as i32,
                                    dstats.battery_pack_cost as i32
                                )
                            } else {
                                format!("+ {} ({}m)", dk.label(), dstats.metal_cost as i32)
                            };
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
                        spawn_styled_button(
                            a,
                            pause_lbl,
                            UiAction::ToggleBuildingPause,
                            hub_paused.0,
                        );
                    }
                });
        }
        return;
    }

    // Completed Building
    if let Ok((
        bldg_faction,
        _,
        _,
        bldg,
        health,
        pstatus,
        inv,
        fac,
        park,
        demo,
        trench,
        prod_paused,
        line_tile,
    )) = bldg_q.get(entity)
    {
        header.0 = if let Some(lt) = line_tile {
            format!("Transport Line #{}", lt.line_id)
        } else if prod_paused.is_some_and(|p| p.0) {
            format!("{} [PAUSED]", bldg.kind.label())
        } else {
            bldg.kind.label().to_string()
        };
        let mut lines = if bldg.kind == BuildingKind::Road {
            format!(
                "Surface: Paved Road ({:.0}% ground speed)\nHealth: None (Untargetable)",
                cfg.terrain_speed.road_mult * 100.0,
            )
        } else {
            format!(
                "HP: {:.0}/{:.0} ({})\nPower Eff: {:.0}%",
                health.current,
                health.max,
                health.tier(&cfg.health).label(),
                pstatus.efficiency * 100.0,
            )
        };
        if let (Some(in_cap), Some(out_cap)) = (inv.input_cap, inv.output_cap) {
            let in_used = inv.input_used();
            let out_used = inv.output_used();
            let fac_req = if bldg.kind == BuildingKind::Factory {
                Some(
                    fac.and_then(|f| f.effective_recipe())
                        .map(|r| r.required_inputs(&cfg))
                        .unwrap_or(ResourceMask::EMPTY),
                )
            } else {
                None
            };
            let in_label = if let Some(req) = fac_req {
                if req.is_empty() {
                    "None".to_string()
                } else {
                    req.iter().map(|k| k.label()).collect::<Vec<_>>().join("/")
                }
            } else {
                inv.input_kinds_iter()
                    .map(|k| k.label())
                    .collect::<Vec<_>>()
                    .join("/")
            };
            lines.push_str(&format!(
                "\nInput ({}): {:.0}/{:.0} | Output/Sec: {:.0}/{:.0}",
                in_label, in_used, in_cap, out_used, out_cap,
            ));
            let batch_out = match bldg.kind {
                BuildingKind::Smelter => Some(cfg.buildings.smelter.metal_per_batch),
                BuildingKind::RecyclingPlant => Some(
                    cfg.buildings.recycling_plant.scrap_per_batch.max(1.0)
                        * ((if cfg.buildings.recycling_plant.metal_chance > 0.0 {
                            1.0
                        } else {
                            0.0
                        }) + (if cfg.buildings.recycling_plant.battery_pack_chance > 0.0 {
                            1.0
                        } else {
                            0.0
                        }) + (if cfg.buildings.recycling_plant.light_ammo_chance > 0.0 {
                            1.0
                        } else {
                            0.0
                        }) + (if cfg.buildings.recycling_plant.copper_wire_chance > 0.0 {
                            1.0
                        } else {
                            0.0
                        }) + (if cfg.buildings.recycling_plant.lead_chance > 0.0 {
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
                    Some(FactoryRecipe::BatteryPack) => {
                        Some(cfg.buildings.factory.battery_pack_per_batch)
                    }
                    _ => None,
                },
                BuildingKind::OilRefinery => Some(cfg.buildings.oil_refinery.sulfur_per_batch),
                _ => None,
            };
            if let Some(bo) = batch_out
                && out_cap - out_used < bo
            {
                lines.push_str("\nOutput FULL (production paused)");
            }
            for &rk in &ResourceKind::ALL {
                let single_displayed_input = if let Some(req) = fac_req {
                    req.count() == 1 && req.contains(rk)
                } else {
                    inv.input_kind_count() == 1 && inv.is_input_kind(rk)
                };
                if single_displayed_input {
                    continue;
                }
                let amt = inv.amount(rk);
                if amt > 0.1 {
                    lines.push_str(&format!(" | {}: {:.0}", rk.label(), amt));
                }
            }
        } else if inv.capacity > 0.0 {
            lines.push_str(&format!(
                "\nStorage: {:.0}/{:.0}",
                inv.total(),
                inv.capacity
            ));
            for &rk in &ResourceKind::ALL {
                let amt = inv.amount(rk);
                if amt > 0.1 {
                    lines.push_str(&format!(" | {}: {:.0}", rk.label(), amt));
                }
            }
            if bldg.kind == BuildingKind::Warehouse {
                append_whitelist_status(
                    &mut lines,
                    inv,
                    "All resources accepted",
                    "accepting nothing",
                );
            } else if bldg.kind == BuildingKind::AmmoDepot {
                if inv.infinite_supply {
                    lines.push_str("\nSupply: Infinite (does not deplete)");
                }
                append_whitelist_status(&mut lines, inv, "All ammo accepted", "accepting nothing");
            }
        }
        if let Ok((
            _,
            pump_opt,
            pipe_opt,
            plant_opt,
            pole_opt,
            rp_opt,
            (pumpjack_opt, tank_opt, refinery_opt, chem_opt, fuel_st_opt, launch_st_opt, dc_opt),
        )) = nodes.bldg_infra_q.get(entity)
        {
            if let Some(rp) = rp_opt {
                let max_w = cfg
                    .buildings
                    .recycling_plant
                    .max_workers
                    .clamp(1, BuildingKind::RECYCLING_MAX_SLOTS);
                let assigned = rp.assigned_count();
                let bay_lbl = if let Some(job) = rp.decommission_job {
                    let prefix = if job.was_enemy { "Enemy " } else { "" };
                    format!(
                        "Dismantling {}{} ({:.0}%)",
                        prefix,
                        job.drone_kind.label(),
                        job.fraction() * 100.0
                    )
                } else {
                    "Ready (2x2 Bay)".to_string()
                };
                lines.push_str(&format!(
                    "\nStaffing: {}/{} sorting ({} assigned) | Speed: {:.2}x\nDecommission Bay: {}\nUnpowered (assign Worker or Harvester drones)",
                    rp.active_workers, max_w, assigned, rp.active_sort_mult, bay_lbl
                ));
            }
            if let Some(ps) = plant_opt {
                let water_lbl = if ps.water_connected {
                    format!("Connected ({:.1}/s)", ps.water_flow)
                } else {
                    "NO WATER (connect Pipe to Water Pump)".to_string()
                };
                let gen_lbl = if ps.generating {
                    format!(
                        "Generating {:.0} MW ({:.1} wood/s)",
                        ps.current_output, ps.fuel_flow
                    )
                } else {
                    "Offline (requires Wood fuel + Water via Pipe)".to_string()
                };
                let brine_lbl = if ps.brine_pipe_connected {
                    format!(
                        "{:.0}/{:.0} ({:.2}/s, Pipe Connected)",
                        ps.brine_out, ps.brine_cap, ps.brine_flow
                    )
                } else {
                    format!(
                        "{:.0}/{:.0} ({:.2}/s, No Brine Pipe)",
                        ps.brine_out, ps.brine_cap, ps.brine_flow
                    )
                };
                lines.push_str(&format!(
                    "\nWater: {}\nOutput: {}\nBrine Byproduct: {}\nDistribute via Power Lines [P]",
                    water_lbl, gen_lbl, brine_lbl
                ));
            }
            if let Some(wp) = pump_opt {
                let status_lbl = if wp.has_water {
                    format!(
                        "Active ({:.1}/s, max {:.0}/s)",
                        wp.last_pumped_rate, cfg.buildings.water_pump.pump_rate
                    )
                } else {
                    "DRY (lake receded past intake!)".to_string()
                };
                lines.push_str(&format!(
                    "\nLake: Water Body #{}\nPump: {}",
                    wp.body_id, status_lbl
                ));
            }
            if let Some(pj) = pumpjack_opt {
                let res_lbl = if let Some(res) = nodes.oil_reservoirs.get(pj.reservoir_id) {
                    format!(
                        "Reservoir #{}: {:.0}/{:.0} ({:.0}%)",
                        pj.reservoir_id,
                        res.remaining,
                        res.max_oil,
                        res.fill_fraction() * 100.0
                    )
                } else {
                    format!("Reservoir #{}", pj.reservoir_id)
                };
                let status_lbl = if !pj.has_oil {
                    "DEPLETED (reservoir dry)".to_string()
                } else if pj.last_pumped_rate > 0.01 {
                    format!(
                        "Active ({:.1}/s, max {:.0}/s)",
                        pj.last_pumped_rate, cfg.buildings.pumpjack.pump_rate
                    )
                } else {
                    format!(
                        "No output demand (0.0/s, max {:.0}/s) — connect Pipe to Storage Tank or Oil Refinery",
                        cfg.buildings.pumpjack.pump_rate
                    )
                };
                lines.push_str(&format!("\n{}\nPump: {}", res_lbl, status_lbl));
            }
            if bldg.kind == BuildingKind::StorageTank
                && let Some(tank) = tank_opt
            {
                let contents = match tank.fluid {
                    Some(fk) if !tank.is_empty() => {
                        format!("{}: {:.0}/{:.0}", fk.label(), tank.amount, tank.capacity)
                    }
                    _ => format!("Empty (0/{:.0})", tank.capacity),
                };
                let filter_lbl = tank
                    .filter
                    .map(|fk| fk.label())
                    .unwrap_or("Any (single fluid at a time)");
                lines.push_str(&format!("\nTank: {}\nFilter: {}", contents, filter_lbl));
            }
            if let Some(ref_st) = refinery_opt {
                let pct = (ref_st.progress / cfg.buildings.oil_refinery.production_time.max(0.1)
                    * 100.0)
                    .min(100.0);
                let crude_lbl = if ref_st.crude_pipe_connected {
                    "Pipe"
                } else {
                    "Tanker / No Pipe"
                };
                let diesel_lbl = if ref_st.diesel_pipe_connected {
                    "Connected"
                } else {
                    "NO DIESEL PIPE"
                };
                lines.push_str(&format!(
                    "\nCrude Oil In: {:.0}/{:.0} ({})\nDiesel Out: {:.0}/{:.0} ({})\nRefining: {:.0}% | Solid Output: Sulfur",
                    ref_st.crude_in,
                    ref_st.crude_cap,
                    crude_lbl,
                    ref_st.diesel_out,
                    ref_st.diesel_cap,
                    diesel_lbl,
                    pct
                ));
            }
            if let Some(chem) = chem_opt {
                if chem.switch_timer > 0.0 {
                    let target_lbl = chem.selected.map(|r| r.label()).unwrap_or("Idle");
                    lines.push_str(&format!(
                        "\nRetooling -> {}: {:.1}s",
                        target_lbl, chem.switch_timer
                    ));
                } else {
                    let rec_lbl = chem.active.map(|r| r.label()).unwrap_or("Idle");
                    let pct = (chem.progress
                        / cfg.buildings.chemical_plant.production_time.max(0.1)
                        * 100.0)
                        .min(100.0);
                    lines.push_str(&format!("\nRecipe: {} ({:.0}%)", rec_lbl, pct));
                }
                if let Some(rec) = chem.effective_recipe() {
                    for &fk in rec.fluid_inputs() {
                        let pipe_lbl = if chem.input_pipes_connected[fk.index()] {
                            "Pipe"
                        } else {
                            "No Pipe"
                        };
                        lines.push_str(&format!(
                            "\n{} In: {:.0}/{:.0} ({})",
                            fk.label(),
                            chem.fluid_in_amount(fk),
                            chem.fluid_in_cap,
                            pipe_lbl
                        ));
                    }
                    let solids = rec.solid_inputs();
                    if !solids.is_empty() {
                        let req_str: Vec<String> = solids
                            .iter()
                            .map(|&rk| format!("{} ({:.0})", rk.label(), inv.amount(rk)))
                            .collect();
                        lines.push_str(&format!("\nSolid Inputs: {}", req_str.join(" + ")));
                    }
                    if let Some(of) = rec.fluid_output() {
                        let out_lbl = if chem.output_pipe_connected {
                            "Pipe Connected"
                        } else {
                            "NO OUTPUT PIPE/TANK"
                        };
                        lines.push_str(&format!(
                            "\n{} Out: {:.0}/{:.0} ({})",
                            of.label(),
                            chem.fluid_out,
                            chem.fluid_out_cap,
                            out_lbl
                        ));
                    } else if let Some(so) = rec.solid_output() {
                        lines.push_str(&format!(
                            "\nSolid Output: {} ({:.0})",
                            so.label(),
                            inv.amount(so)
                        ));
                    }
                }
            }
            if bldg.kind == BuildingKind::FuelingStation
                && let Some(fst) = fuel_st_opt
            {
                let (amt, cap) = tank_opt
                    .map(|t| (t.amount_of(FluidKind::Diesel), t.capacity))
                    .unwrap_or((0.0, cfg.buildings.fueling_station.fluid_capacity));
                let pipe_lbl = if fst.diesel_pipe_connected {
                    "Connected"
                } else {
                    "NO DIESEL PIPE (connect Pipe to Diesel Storage Tank)"
                };
                lines.push_str(&format!(
                    "\nDiesel: {:.0}/{:.0} ({})\nRefueling Bays: {}/4 occupied ({} refueling)\nPassive (4 traversable bays for Support & Combat drones)",
                    amt,
                    cap,
                    pipe_lbl,
                    fst.occupied_count(),
                    fst.active_refueling
                ));
            }
            if bldg.kind == BuildingKind::LaunchStation
                && let Some(ls) = launch_st_opt
            {
                lines.push_str(&format!(
                    "\nLaunch Pads: {}/{} assigned\nPassive (no power required; six 1-tile pads for aerial drones)",
                    ls.occupied_count(),
                    BuildingKind::LAUNCH_PAD_COUNT
                ));
            }
            if bldg.kind == BuildingKind::DroneCenter
                && let Some(dc) = dc_opt
            {
                let dcs = &cfg.buildings.drone_center;
                let total_mw = dc.total_power_draw(&cfg);
                let active_n = dc.active_module_count();
                lines.push_str(&format!(
                    "\nPower Draw: {:.0} MW (base {:.0} + {}x{:.0} modules)",
                    total_mw, dcs.power_draw, active_n, dcs.module_power_draw
                ));
                lines.push_str(&format!(
                    "\nCaps: W {}/{} | C {}/{} | S {}/{} | A {}/{}",
                    nodes.drone_caps.used(*bldg_faction, DroneCategory::Worker),
                    nodes.drone_caps.cap(*bldg_faction, DroneCategory::Worker),
                    nodes.drone_caps.used(*bldg_faction, DroneCategory::Combat),
                    nodes.drone_caps.cap(*bldg_faction, DroneCategory::Combat),
                    nodes.drone_caps.used(*bldg_faction, DroneCategory::Support),
                    nodes.drone_caps.cap(*bldg_faction, DroneCategory::Support),
                    nodes.drone_caps.used(*bldg_faction, DroneCategory::Aerial),
                    nodes.drone_caps.cap(*bldg_faction, DroneCategory::Aerial),
                ));
                lines.push_str(&format!(
                    "\nModule Cost: {:.0}m, {:.0}w ({:.0}% refund on demolish)",
                    dcs.module_metal_cost,
                    dcs.module_copper_wire_cost,
                    dcs.module_refund_fraction * 100.0
                ));
                for (idx, slot) in dc.slots.iter().enumerate() {
                    let s_lbl = match *slot {
                        DroneCenterModuleSlot::Empty => "Empty".to_string(),
                        DroneCenterModuleSlot::WaitingResources { category } => {
                            format!(
                                "{} (Waiting {:.0}m/{:.0}w)",
                                category.label(),
                                dcs.module_metal_cost,
                                dcs.module_copper_wire_cost
                            )
                        }
                        DroneCenterModuleSlot::Constructing { category, .. } => {
                            format!(
                                "{} (Building {:.0}%)",
                                category.label(),
                                slot.progress_fraction() * 100.0
                            )
                        }
                        DroneCenterModuleSlot::Active { category } => {
                            format!(
                                "{} (+{} cap)",
                                category.label(),
                                cfg.drone_caps.module_bonus(category)
                            )
                        }
                        DroneCenterModuleSlot::Demolishing { category, .. } => {
                            format!(
                                "{} (Demolishing {:.0}%)",
                                category.label(),
                                slot.progress_fraction() * 100.0
                            )
                        }
                    };
                    lines.push_str(&format!("\nSlot {}: {}", idx + 1, s_lbl));
                }
            }
            if bldg.kind == BuildingKind::Factory
                && let Some(tank) = tank_opt
            {
                if let Some((req_fl, _)) = fac
                    .and_then(|f| f.effective_recipe())
                    .and_then(|r| r.required_fluid(&cfg))
                {
                    lines.push_str(&format!(
                        "\nInternal Fluid ({}): {:.0}/{:.0}",
                        req_fl.label(),
                        tank.amount_of(req_fl),
                        tank.capacity
                    ));
                } else if let Some(cur_fl) = tank.fluid
                    && !tank.is_empty()
                {
                    lines.push_str(&format!(
                        "\nInternal Fluid ({}): {:.0}/{:.0}",
                        cur_fl.label(),
                        tank.amount,
                        tank.capacity
                    ));
                }
            }
            if let Some(pt) = pipe_opt {
                if nodes.pipe_net.conflicted_cells.contains(&pt.cell) {
                    lines.push_str(
                        "\nFlow: CONFLICT (separate pipe networks required per fluid type!)",
                    );
                } else {
                    let wet = nodes.pipe_net.pressurized_cells.contains(&pt.cell);
                    let fk = nodes.pipe_net.cell_fluids.get(&pt.cell).copied();
                    match (fk, wet) {
                        (Some(f), true) => {
                            lines.push_str(&format!("\nFlow: Pressurized ({} flowing)", f.label()));
                        }
                        (Some(f), false) => {
                            lines.push_str(&format!("\nFluid: {} (not pressurized)", f.label()));
                        }
                        (None, true) => {
                            lines.push_str("\nFlow: Pressurized (Water flowing)");
                        }
                        (None, false) => {
                            lines.push_str("\nFlow: Empty (single fluid per pipe network)");
                        }
                    }
                }
            }
            if let Some(pn) = pole_opt {
                let status_lbl = if pn.energized {
                    "Energized"
                } else {
                    "Unpowered (connect to active Power Plant)"
                };
                lines.push_str(&format!(
                    "\nGrid: {}\nCoverage Radius: {:.0} | Max Span: {:.0} | Links: {}",
                    status_lbl,
                    cfg.buildings.power_pole.service_radius,
                    cfg.buildings.power_pole.wire_max_distance,
                    pn.linked_cells.len()
                ));
            }
        }
        if let Some(f) = fac {
            if f.switch_timer > 0.0 {
                let target_lbl = f
                    .selected
                    .map(|r| format!("{} ({})", r.label(), r.section().label()))
                    .unwrap_or_else(|| "Idle".to_string());
                lines.push_str(&format!(
                    "\nRetooling -> {}: {:.1}s",
                    target_lbl, f.switch_timer
                ));
            } else if let Some(act) = f.active {
                let total_t = match act {
                    FactoryRecipe::Drone(dk) => dk.stats(&cfg).build_time.max(0.1),
                    FactoryRecipe::Ammo(_) => cfg.buildings.factory.production_time.max(0.1),
                    FactoryRecipe::ArmorPlate => cfg.buildings.factory.armor_plate_time.max(0.1),
                    FactoryRecipe::BatteryPack => cfg.buildings.factory.battery_pack_time.max(0.1),
                };
                lines.push_str(&format!(
                    "\n[{}] {}: {:.0}%",
                    act.section().label(),
                    act.label(),
                    (f.progress / total_t * 100.0).min(100.0)
                ));
                if act == FactoryRecipe::Ammo(ResourceKind::LightAmmo)
                    && act.gunpowder_input_needed(&cfg) > 0.0
                {
                    lines.push_str(&format!(
                        "\nRequires: {:.0} Metal (have {:.0}) + {:.0} Gunpowder (have {:.0})",
                        act.metal_input_needed(&cfg),
                        inv.amount(ResourceKind::Metal),
                        act.gunpowder_input_needed(&cfg),
                        inv.amount(ResourceKind::SingleBaseGunpowder),
                    ));
                }
                if act == FactoryRecipe::BatteryPack {
                    let acid_have = nodes
                        .bldg_infra_q
                        .get(entity)
                        .ok()
                        .and_then(|e| e.6.1)
                        .map(|t| t.amount_of(FluidKind::SulfuricAcid))
                        .unwrap_or(0.0);
                    lines.push_str(&format!(
                        "\nRequires: {:.0} Lead (have {:.0}) + {:.0} Sulfuric Acid (have {:.0}, via Tanker)",
                        act.lead_input_needed(&cfg),
                        inv.amount(ResourceKind::Lead),
                        act.sulfuric_acid_input_needed(&cfg),
                        acid_have
                    ));
                }
                let plate_req = act.armor_plate_input_needed(&cfg);
                let bat_req = act.battery_pack_input_needed(&cfg);
                let diesel_req = act.diesel_input_needed(&cfg);
                if plate_req > 0.0 || bat_req > 0.0 || diesel_req > 0.0 {
                    let m_cost = match act {
                        FactoryRecipe::Drone(dk) => dk.stats(&cfg).metal_cost,
                        _ => 0.0,
                    };
                    let mut parts = vec![format!("{:.0}m", m_cost)];
                    if plate_req > 0.0 {
                        parts.push(format!(
                            "{:.0} Armor Plates (have {:.0})",
                            plate_req,
                            inv.amount(ResourceKind::ArmorPlate)
                        ));
                    }
                    if bat_req > 0.0 {
                        parts.push(format!(
                            "{:.0} Battery Pack (have {:.0})",
                            bat_req,
                            inv.amount(ResourceKind::BatteryPack)
                        ));
                    }
                    if diesel_req > 0.0 {
                        let diesel_have = nodes
                            .bldg_infra_q
                            .get(entity)
                            .ok()
                            .and_then(|e| e.6.1)
                            .map(|t| t.amount_of(FluidKind::Diesel))
                            .unwrap_or(0.0);
                        parts.push(format!(
                            "{:.0} Diesel (have {:.0}, via Tanker)",
                            diesel_req, diesel_have
                        ));
                    }
                    lines.push_str(&format!("\nRequires: {}", parts.join(" + ")));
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
        let assigned_line_drone = line_tile.is_some_and(|lt| {
            drone_q.iter().any(|(df, _, _, _, _, _, _, a, ..)| {
                *df == Faction::Blue && a.is_some_and(|asgn| asgn.line_id == lt.line_id)
            })
        });
        if let Some(lt) = line_tile {
            let built_cnt = bldg_q
                .iter()
                .filter(|(bf, _, _, _, _, _, _, _, _, _, _, _, bt)| {
                    **bf == Faction::Blue && bt.is_some_and(|t| t.line_id == lt.line_id)
                })
                .count();
            let queued_cnt = site_q
                .iter()
                .filter(|(sf, _, _, _, st)| {
                    **sf == Faction::Blue && st.is_some_and(|t| t.line_id == lt.line_id)
                })
                .count();
            lines.push_str(&format!(
                "\nTiles: {} built{} | Flow: Start -> End\nTransporter: {}",
                built_cnt,
                if queued_cnt > 0 {
                    format!(" (+{} queued)", queued_cnt)
                } else {
                    String::new()
                },
                if assigned_line_drone {
                    "Assigned (1/1)"
                } else {
                    "None (0/1)"
                }
            ));
        }
        if let Some(dm) = demo {
            let stored = inv.total();
            if stored > 0.05 {
                lines.push_str(&format!(
                    "\nDEMOLITION QUEUED: Evacuating {:.1} stored resources...",
                    stored
                ));
            } else {
                let total_refund =
                    bldg.kind.stats(&cfg).metal_cost * cfg.health.demolition_refund_fraction;
                lines.push_str(&format!(
                    "\nDEMOLISHING: {:.0}% (Salvage: {:.1}/{:.1} Metal)",
                    (dm.progress / dm.duration.max(0.1) * 100.0).min(100.0),
                    dm.refund_extracted,
                    total_refund
                ));
            }
        }
        body.0 = lines;

        if needs_button_rebuild {
            commands.entity(actions_root).with_children(|a| {
                if let Some(f) = fac {
                    let spawn_section_hdr =
                        |parent: &mut ChildSpawnerCommands, title: &str, color: Color| {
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

                    let spawn_drone_recipe_btn =
                        |parent: &mut ChildSpawnerCommands, dk: DroneKind| {
                            let dstats = dk.stats(&cfg);
                            let mut costs = vec![format!("{}m", dstats.metal_cost as i32)];
                            if dstats.copper_wire_cost > 0.0 {
                                costs.push(format!("{}w", dstats.copper_wire_cost as i32));
                            }
                            if dstats.armor_plate_cost > 0.0 {
                                costs.push(format!("{}p", dstats.armor_plate_cost as i32));
                            }
                            if dstats.battery_pack_cost > 0.0 {
                                costs.push(format!("{}b", dstats.battery_pack_cost as i32));
                            }
                            if dstats.diesel_cost > 0.0 {
                                costs.push(format!("{}d", dstats.diesel_cost as i32));
                            }
                            let lbl = format!("{} ({})", dk.label(), costs.join("+"));
                            let recipe = FactoryRecipe::Drone(dk);
                            spawn_styled_button(
                                parent,
                                &lbl,
                                UiAction::SetFactoryRecipe(Some(recipe)),
                                f.selected == Some(recipe),
                            );
                        };

                    // Section 1: Worker Drones
                    spawn_section_hdr(a, "Worker Drones:", Color::srgb(0.62, 0.88, 0.96));
                    for &dk in &DroneKind::FACTORY_WORKER_DRONES {
                        spawn_drone_recipe_btn(a, dk);
                    }

                    // Section 2: Support Drones
                    spawn_section_hdr(a, "Support Drones:", Color::srgb(0.72, 0.94, 0.68));
                    for &dk in &DroneKind::FACTORY_SUPPORT_DRONES {
                        spawn_drone_recipe_btn(a, dk);
                    }

                    // Section 3: Combat Drones
                    spawn_section_hdr(a, "Combat Drones:", Color::srgb(0.98, 0.68, 0.68));
                    for &dk in &DroneKind::FACTORY_COMBAT_DRONES {
                        spawn_drone_recipe_btn(a, dk);
                    }

                    // Section 4: Aerial Drones
                    spawn_section_hdr(a, "Aerial Drones:", Color::srgb(0.45, 0.94, 0.96));
                    for &dk in &DroneKind::FACTORY_AERIAL_DRONES {
                        spawn_drone_recipe_btn(a, dk);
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
                    // Section 4: Components
                    spawn_section_hdr(a, "Components:", Color::srgb(0.55, 0.96, 0.65));
                    spawn_styled_button(
                        a,
                        "Battery Pack (Lead+Acid)",
                        UiAction::SetFactoryRecipe(Some(FactoryRecipe::BatteryPack)),
                        f.selected == Some(FactoryRecipe::BatteryPack),
                    );
                    spawn_styled_button(
                        a,
                        "Idle",
                        UiAction::SetFactoryRecipe(None),
                        f.selected.is_none(),
                    );
                }
                if let Ok((_, _, _, _, _, _, (_, tank_opt, _, chem_opt, _, _, dc_opt))) =
                    nodes.bldg_infra_q.get(entity)
                {
                    if let Some(chem) = chem_opt {
                        for &rec in &ChemicalRecipe::ALL {
                            spawn_styled_button(
                                a,
                                rec.label(),
                                UiAction::SetChemicalRecipe(Some(rec)),
                                chem.selected == Some(rec),
                            );
                        }
                        spawn_styled_button(
                            a,
                            "Idle",
                            UiAction::SetChemicalRecipe(None),
                            chem.selected.is_none(),
                        );
                    }
                    if bldg.kind == BuildingKind::StorageTank
                        && let Some(tank) = tank_opt
                    {
                        spawn_styled_button(
                            a,
                            "Any Fluid",
                            UiAction::SetFluidFilter(None),
                            tank.filter.is_none(),
                        );
                        for &fk in &FluidKind::ALL {
                            spawn_styled_button(
                                a,
                                fk.label(),
                                UiAction::SetFluidFilter(Some(fk)),
                                tank.filter == Some(fk),
                            );
                        }
                        if !tank.is_empty() {
                            spawn_styled_button(a, "Flush Tank", UiAction::FlushFluidTank, false);
                        }
                    }
                    if bldg.kind == BuildingKind::DroneCenter
                        && *bldg_faction == Faction::Blue
                        && let Some(dc) = dc_opt
                    {
                        for (idx, slot) in dc.slots.iter().enumerate() {
                            let snum = idx + 1;
                            match *slot {
                                DroneCenterModuleSlot::Empty => {
                                    for cat in [
                                        DroneCategory::Worker,
                                        DroneCategory::Support,
                                        DroneCategory::Aerial,
                                        DroneCategory::Combat,
                                    ] {
                                        let bonus = cfg.drone_caps.module_bonus(cat);
                                        let lbl =
                                            format!("S{}: {} (+{})", snum, cat.label(), bonus);
                                        spawn_styled_button(
                                            a,
                                            &lbl,
                                            UiAction::BuildDroneCenterModule {
                                                slot: idx,
                                                category: cat,
                                            },
                                            false,
                                        );
                                    }
                                }
                                DroneCenterModuleSlot::WaitingResources { category } => {
                                    let lbl = format!("Cancel S{} ({})", snum, category.label());
                                    spawn_styled_button(
                                        a,
                                        &lbl,
                                        UiAction::CancelDroneCenterModule { slot: idx },
                                        true,
                                    );
                                }
                                DroneCenterModuleSlot::Constructing { category, .. }
                                | DroneCenterModuleSlot::Active { category } => {
                                    let lbl = format!("Demolish S{} ({})", snum, category.label());
                                    spawn_styled_button(
                                        a,
                                        &lbl,
                                        UiAction::DemolishDroneCenterModule { slot: idx },
                                        false,
                                    );
                                }
                                DroneCenterModuleSlot::Demolishing { .. } => {}
                            }
                        }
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
                if let Some(wl_opts) = building_whitelist_options(bldg.kind) {
                    spawn_whitelist_controls(a, inv, wl_opts);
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
                if let Some(lt) = line_tile {
                    spawn_styled_button(
                        a,
                        "Extend from End",
                        UiAction::StartExtendTransportLine(lt.line_id, TransportLineExtendEnd::End),
                        false,
                    );
                    spawn_styled_button(
                        a,
                        "Extend from Start",
                        UiAction::StartExtendTransportLine(
                            lt.line_id,
                            TransportLineExtendEnd::Start,
                        ),
                        false,
                    );
                    spawn_styled_button(
                        a,
                        "Reverse Direction",
                        UiAction::ReverseTransportLine(lt.line_id),
                        false,
                    );
                    if assigned_line_drone {
                        spawn_styled_button(
                            a,
                            "Unassign Transport",
                            UiAction::UnassignTransportLine(lt.line_id),
                            false,
                        );
                    }
                    spawn_styled_button(
                        a,
                        "Demolish Whole Line",
                        UiAction::DemolishTransportLine(lt.line_id),
                        false,
                    );
                }
                if inv.capacity > 0.0 {
                    spawn_removal_mark_controls(a, inv);
                }
                if demo.is_none() {
                    let lbl = if line_tile.is_some() {
                        "Demolish Tile"
                    } else {
                        "Queue Demolition"
                    };
                    spawn_styled_button(a, lbl, UiAction::QueueDemolition, false);
                }
            });
        }
        return;
    }

    // Queued Construction Site
    if let Ok((_, _, _, site, line_tile)) = site_q.get(entity) {
        header.0 = if site.cancelled {
            if let Some(lt) = line_tile {
                format!("Cancelling: Transport Line #{}", lt.line_id)
            } else {
                format!("Cancelling: {}", site.kind.label())
            }
        } else if let Some(lt) = line_tile {
            format!("Queued: Transport Line #{}", lt.line_id)
        } else {
            format!("Queued: {}", site.kind.label())
        };
        body.0 = if site.cancelled {
            if site.copper_wire_delivered > 0.05 {
                format!(
                    "Evacuating delivered Metal: {:.1}, Copper Wire: {:.1}\nConstructors will return materials to storage before removal.",
                    site.metal_delivered, site.copper_wire_delivered
                )
            } else {
                format!(
                    "Evacuating delivered Metal: {:.1} remaining\nConstructors will return materials to storage before removal.",
                    site.metal_delivered
                )
            }
        } else if site.copper_wire_required > 0.0 {
            format!(
                "Queue #: {}\nMetal: {:.0}/{:.0} | Copper Wire: {:.0}/{:.0}\nBuild: {:.0}%",
                site.queue_order + 1,
                site.metal_delivered,
                site.metal_required,
                site.copper_wire_delivered,
                site.copper_wire_required,
                (site.work_done / site.work_required.max(0.1) * 100.0).min(100.0),
            )
        } else {
            format!(
                "Queue #: {}\nMetal: {:.0}/{:.0}\nBuild: {:.0}%",
                site.queue_order + 1,
                site.metal_delivered,
                site.metal_required,
                (site.work_done / site.work_required.max(0.1) * 100.0).min(100.0),
            )
        };
        if needs_button_rebuild {
            commands.entity(actions_root).with_children(|a| {
                if !site.cancelled {
                    spawn_styled_button(
                        a,
                        "Cancel Construction",
                        UiAction::CancelConstruction,
                        true,
                    );
                }
                if let Some(lt) = line_tile {
                    if !site.cancelled {
                        spawn_styled_button(
                            a,
                            "Extend from End",
                            UiAction::StartExtendTransportLine(
                                lt.line_id,
                                TransportLineExtendEnd::End,
                            ),
                            false,
                        );
                        spawn_styled_button(
                            a,
                            "Extend from Start",
                            UiAction::StartExtendTransportLine(
                                lt.line_id,
                                TransportLineExtendEnd::Start,
                            ),
                            false,
                        );
                    }
                    spawn_styled_button(
                        a,
                        "Cancel Whole Line",
                        UiAction::DemolishTransportLine(lt.line_id),
                        false,
                    );
                }
            });
        }
        return;
    }

    // Ore Deposit
    if let Ok((_, ore)) = nodes.ores_q.get(entity) {
        let rem = sanitize_non_neg(ore.remaining);
        let pct = (rem / ore.max_ore.max(1.0) * 100.0).clamp(0.0, 100.0);
        header.0 = "Ore Deposit".into();
        let mut lines = format!("Tile Ore: {:.0}/{:.0} ({:.0}%)", rem, ore.max_ore, pct);
        if ore.patch_id != 0 {
            let (mut patch_rem, mut patch_max, mut tile_cnt) = (0.0_f32, 0.0_f32, 0usize);
            for (_, o) in nodes.ores_q.iter() {
                if o.patch_id == ore.patch_id {
                    patch_rem += sanitize_non_neg(o.remaining);
                    patch_max += o.max_ore;
                    tile_cnt += 1;
                }
            }
            if tile_cnt > 1 {
                lines.push_str(&format!(
                    "\nPatch Total ({} tiles): {:.0}/{:.0}",
                    tile_cnt, patch_rem, patch_max
                ));
            }
        }
        body.0 = lines;
        return;
    }

    // Scrap Heap
    if let Ok((_, scrap)) = nodes.scraps_q.get(entity) {
        let rem = sanitize_non_neg(scrap.remaining);
        let pct = (rem / scrap.max_scrap.max(1.0) * 100.0).clamp(0.0, 100.0);
        header.0 = "Scrap Heap".into();
        let mut lines = format!(
            "Tile Scrap: {:.0}/{:.0} ({:.0}%)",
            rem, scrap.max_scrap, pct
        );
        if scrap.patch_id != 0 {
            let (mut patch_rem, mut patch_max, mut tile_cnt) = (0.0_f32, 0.0_f32, 0usize);
            for (_, s) in nodes.scraps_q.iter() {
                if s.patch_id == scrap.patch_id {
                    patch_rem += sanitize_non_neg(s.remaining);
                    patch_max += s.max_scrap;
                    tile_cnt += 1;
                }
            }
            if tile_cnt > 1 {
                lines.push_str(&format!(
                    "\nPatch Total ({} tiles): {:.0}/{:.0}",
                    tile_cnt, patch_rem, patch_max
                ));
            }
        }
        body.0 = lines;
        return;
    }

    // Forest Tile
    if let Ok((_, forest)) = nodes.forests_q.get(entity) {
        let rem = sanitize_non_neg(forest.remaining);
        let pct = (rem / forest.max_wood.max(1.0) * 100.0).clamp(0.0, 100.0);
        header.0 = "Forest".into();
        let mut lines = format!("Tile Wood: {:.0}/{:.0} ({:.0}%)", rem, forest.max_wood, pct);
        if forest.patch_id != 0 {
            let (mut patch_rem, mut patch_max, mut tile_cnt) = (0.0_f32, 0.0_f32, 0usize);
            for (_, f) in nodes.forests_q.iter() {
                if f.patch_id == forest.patch_id {
                    patch_rem += sanitize_non_neg(f.remaining);
                    patch_max += f.max_wood;
                    tile_cnt += 1;
                }
            }
            if tile_cnt > 1 {
                lines.push_str(&format!(
                    "\nPatch Total ({} tiles): {:.0}/{:.0}",
                    tile_cnt, patch_rem, patch_max
                ));
            }
        }
        body.0 = lines;
        return;
    }

    // Water Tile / Water Body
    if let Ok((_, water)) = nodes.waters_q.get(entity) {
        let tile_rem = sanitize_non_neg(water.remaining);
        header.0 = format!("Water Body #{}", water.body_id);
        let mut lines = String::new();
        if let Some(wb) = nodes.water_bodies.get(water.body_id) {
            let body_rem = sanitize_non_neg(wb.remaining);
            let pct = wb.fill_fraction() * 100.0;
            lines.push_str(&format!(
                "Body Water: {:.0}/{:.0} ({:.0}%)\nSurface Area: {}/{} tiles",
                body_rem, wb.max_water, pct, wb.active_tiles, wb.initial_tiles
            ));
        }
        if !lines.is_empty() {
            lines.push('\n');
        }
        let terrain_line = if water.is_shallow_crossing {
            "Terrain: Shallow Crossing (Passable to ground units)"
        } else {
            "Terrain: Impassable to ground units"
        };
        lines.push_str(&format!(
            "Tile Volume: {:.0}/{:.0}\n{terrain_line}",
            tile_rem, water.max_water
        ));
        body.0 = lines;
        return;
    }

    // Oil Well (shared underground reservoir)
    if let Ok((_, well)) = nodes.oil_wells_q.get(entity) {
        header.0 = format!("Oil Well (Reservoir #{})", well.reservoir_id);
        let mut lines = String::new();
        if let Some(res) = nodes.oil_reservoirs.get(well.reservoir_id) {
            let rem = sanitize_non_neg(res.remaining);
            let pct = res.fill_fraction() * 100.0;
            lines.push_str(&format!(
                "Shared Reservoir: {:.0}/{:.0} Crude Oil ({:.0}%)\nCluster Wells: {} (all draw from this reservoir)\nBuild a Pumpjack [J] on this well to extract Crude Oil.",
                rem, res.max_oil, pct, res.well_count
            ));
        } else {
            lines.push_str("Shared Reservoir: Depleted");
        }
        body.0 = lines;
        return;
    }

    // Loose Jettisoned Resource Pile or Wreckage Scrap Pile
    if let Ok(pile) = nodes.piles_q.get(entity) {
        header.0 = if pile.is_wreckage {
            if pile.merged_count > 1 {
                format!("Scrap Pile (x{})", pile.merged_count)
            } else {
                "Scrap Pile".into()
            }
        } else {
            "Resource Pile".into()
        };
        let parts: Vec<String> = ResourceKind::ALL
            .iter()
            .filter_map(|&rk| {
                let amt = sanitize_non_neg(pile.amount_of(rk));
                (amt > 0.05).then(|| format!("{}: {:.0}", rk.label(), amt))
            })
            .collect();
        let contents = if parts.is_empty() {
            "Empty".to_string()
        } else {
            parts.join(" | ")
        };
        body.0 = if pile.is_wreckage {
            format!(
                "{}\nSalvageable wreckage from a destroyed unit or structure.\nWorkers and Harvesters can gather these resources.",
                contents
            )
        } else {
            format!(
                "{}\nLoose cargo on ground.\nWorkers and Harvesters will pick this up once storage has space.",
                contents
            )
        };
        return;
    }

    // Other Drone (Worker, Transport, Support, Combat)
    if let Ok((
        dfaction,
        drone,
        health,
        (power, fuel),
        inv,
        combat,
        worker,
        assign,
        miner_assign,
        recycling_assign,
        wfocus,
        fluid_opt,
        (
            aerial_flight_opt,
            aerial_task_opt,
            marked_decomm,
            over_cap,
            troop_carrier_opt,
            embarked_troops_opt,
            mounted_weapon_opt,
            bg_member_opt,
        ),
    )) = drone_q.get(entity)
    {
        header.0 = drone.kind.label().to_string();
        let mut lines = if let Some(fl) = fuel {
            let fuel_lbl = if drone.kind == DroneKind::Tanker {
                "Own Fuel (Diesel)"
            } else {
                "Fuel (Diesel)"
            };
            format!(
                "HP: {:.0}/{:.0} ({})\n{}: {:.0}/{:.0}{}",
                health.current,
                health.max,
                health.tier(&cfg.health).label(),
                fuel_lbl,
                fl.current,
                fl.max,
                if fl.is_offline() {
                    " [OUT OF FUEL]"
                } else {
                    ""
                }
            )
        } else if let Some(p) = power {
            format!(
                "HP: {:.0}/{:.0} ({})\nPower: {:.0}/{:.0}{}",
                health.current,
                health.max,
                health.tier(&cfg.health).label(),
                p.current,
                p.max,
                if p.is_offline() { " [OFFLINE]" } else { "" }
            )
        } else {
            format!(
                "HP: {:.0}/{:.0} ({})",
                health.current,
                health.max,
                health.tier(&cfg.health).label()
            )
        };
        if drone.kind.uses_battery_packs() {
            lines.push_str("\nPower Source: Battery Pack (1 = 100%)");
        } else if drone.kind.uses_diesel() {
            lines.push_str("\nFuel Source: Diesel (Fueling Station or Tanker Drone)");
        }
        if let Some(prop) = drone.kind.propulsion() {
            let st = drone.kind.stats(&cfg);
            lines.push_str(&format!(
                "\nPropulsion: {} | Mass: {:.1}",
                prop.label(),
                st.mass
            ));
        }
        if let Some(c) = combat {
            lines.push_str(&format!(
                "\n{}: {:.0}/{:.0}{}{}{}",
                c.ammo_kind.label(),
                c.ammo,
                c.max_ammo,
                if c.trench.is_some() {
                    " [ENTRENCHED]"
                } else {
                    ""
                },
                if c.resupplying { " [RESUPPLYING]" } else { "" },
                if c.awaiting_apc_pickup {
                    " [AWAITING APC]"
                } else {
                    ""
                }
            ));
            if let Some(bg) = bg_member_opt {
                if let Some(sq) = c.squad_id {
                    lines.push_str(&format!(
                        "\nAssignment: BG {} | Squad #{}",
                        bg.group_id,
                        sq + 1
                    ));
                } else {
                    lines.push_str(&format!("\nAssignment: BG {}", bg.group_id));
                }
            }
        }
        if let Some(mw) = mounted_weapon_opt {
            lines.push_str(&format!(
                "\n{}: {:.0}/{:.0}",
                mw.ammo_kind.label(),
                mw.ammo,
                mw.max_ammo
            ));
        }
        if let Some(tc) = troop_carrier_opt {
            let count = embarked_troops_opt.map_or(0, |e| e.len());
            lines.push_str(&format!(
                "\nTroops: {}/{} Light Combat Drones",
                count, tc.capacity
            ));
        }
        if inv.capacity > 0.0 && combat.is_none() {
            if inv.has_dedicated_storage() {
                lines.push_str(&format!(
                    "\nCargo: {:.0}/{:.0}",
                    inv.general_used(),
                    inv.general_capacity()
                ));
                for &rk in &ResourceKind::ALL {
                    if inv.dedicated_capacity(rk) > 0.0 {
                        continue;
                    }
                    let amt = inv.amount(rk);
                    if amt > 0.1 {
                        lines.push_str(&format!(" | {}: {:.0}", rk.label(), amt));
                    }
                }
                for &rk in &ResourceKind::ALL {
                    let cap = inv.dedicated_capacity(rk);
                    if cap > 0.0 {
                        lines.push_str(&format!(
                            "\n{}: {:.0}/{:.0}",
                            rk.label(),
                            inv.amount(rk),
                            cap
                        ));
                    }
                }
            } else {
                lines.push_str(&format!("\nCargo: {:.0}/{:.0}", inv.total(), inv.capacity));
                for &rk in &ResourceKind::ALL {
                    let amt = inv.amount(rk);
                    if amt > 0.1 {
                        lines.push_str(&format!(" | {}: {:.0}", rk.label(), amt));
                    }
                }
            }
        }
        if drone.kind == DroneKind::Tanker
            && let Some(fs) = fluid_opt
        {
            let contents = match fs.fluid {
                Some(fk) if !fs.is_empty() => {
                    format!("{}: {:.0}/{:.0}", fk.label(), fs.amount, fs.capacity)
                }
                _ => format!("Empty (0/{:.0})", fs.capacity),
            };
            let filter_lbl = fs
                .filter
                .map(|fk| fk.label())
                .unwrap_or("Any (Crude Oil / Diesel / Sulfuric Acid)");
            lines.push_str(&format!(
                "\nCargo Fluid Tank: {}\nFilter: {}",
                contents, filter_lbl
            ));
        }
        if drone.kind == DroneKind::Worker
            && let Some(wf) = wfocus
        {
            if wf.is_all_allowed() {
                lines.push_str("\nFocus: All Tasks");
            } else {
                let mut parts = Vec::new();
                if wf.harvest {
                    parts.push("Harvest");
                }
                if wf.transport {
                    parts.push("Transport");
                }
                if wf.construction {
                    parts.push("Construction");
                }
                lines.push_str(&format!("\nFocus: {}", parts.join(", ")));
            }
        }
        if drone.kind == DroneKind::Transport {
            if let Some(a) = assign {
                lines.push_str(&format!("\nAssigned: Transport Line #{}", a.line_id));
            } else {
                lines.push_str("\nAssigned: None (Transport Line only)");
            }
            append_whitelist_status(&mut lines, inv, "All resources", "carrying nothing");
        }
        if drone.kind == DroneKind::Worker && recycling_assign.is_some() {
            lines.push_str("\nAssigned: Recycling Plant (Sorting Scrap)");
        }
        if drone.kind == DroneKind::Miner || drone.kind == DroneKind::Harvester {
            if recycling_assign.is_some() {
                lines.push_str("\nAssigned: Recycling Plant (Sorting Scrap)");
            } else if let Some(ma) = miner_assign {
                if let Ok((_, ore)) = nodes.ores_q.get(ma.ore_deposit) {
                    lines.push_str(&format!(
                        "\nAssigned: Ore Deposit ({:.0} rem)",
                        ore.remaining
                    ));
                } else if let Ok((_, scrap)) = nodes.scraps_q.get(ma.ore_deposit) {
                    lines.push_str(&format!(
                        "\nAssigned: Scrap Heap ({:.0} rem)",
                        scrap.remaining
                    ));
                } else if let Ok((_, forest)) = nodes.forests_q.get(ma.ore_deposit) {
                    lines.push_str(&format!(
                        "\nAssigned: Forest ({:.0} wood rem)",
                        forest.remaining
                    ));
                } else {
                    lines.push_str("\nAssigned: Node (Depleted)");
                }
            } else if drone.kind == DroneKind::Harvester {
                lines.push_str("\nAssigned: Auto (Nearest Scrap / Ore / Forest)");
            } else {
                lines.push_str("\nAssigned: Auto (Nearest Ore)");
            }
        }
        if let Some(wt) = worker {
            lines.push_str(&format!("\nTask: {:?}", wt.state));
        }
        if let Some(af) = aerial_flight_opt {
            let state_lbl = if af.is_airborne() {
                "Airborne (ignores obstacles)"
            } else if af.parked_on_pad {
                "Docked on Launch Pad (0 drain)"
            } else {
                "Idle on Ground (low drain)"
            };
            let pad_lbl = match af.home_pad {
                Some((_, pad_idx)) => format!("Launch Station Pad #{}", pad_idx + 1),
                None => "Unassigned (no open launch pad)".to_string(),
            };
            lines.push_str(&format!("\nFlight: {}\nHome: {}", state_lbl, pad_lbl));
            if let Some(at) = aerial_task_opt {
                lines.push_str(&format!("\nMission: {}", at.state.label()));
            }
            if drone.kind == DroneKind::Surveillance
                && let Some(p) = power
            {
                let dstats = drone.kind.stats(&cfg);
                let max_r = AerialFlight::max_surveil_radius(dstats, p.current);
                let reveal_r = AerialFlight::surveil_reveal_radius(dstats);
                lines.push_str(&format!(
                    "\nSurveil Range: {:.0}u | Reveal Radius: {:.0}u",
                    max_r, reveal_r
                ));
            }
        }
        if over_cap {
            lines.push_str(
                "\n[DISABLED: OVER DRONE CAP] Raise cap via Drone Center or decommission units",
            );
        }
        if marked_decomm {
            lines.push_str("\n[DECOMMISSIONING] Heading to Recycling Plant bay");
        }
        body.0 = lines;

        if needs_button_rebuild {
            commands.entity(actions_root).with_children(|a| {
                if drone.kind == DroneKind::Worker
                    && let Some(wf) = wfocus
                {
                    spawn_styled_button(
                        a,
                        "Harvest",
                        UiAction::ToggleWorkerFocus(WorkerFocusKind::Harvest),
                        wf.harvest,
                    );
                    spawn_styled_button(
                        a,
                        "Transport",
                        UiAction::ToggleWorkerFocus(WorkerFocusKind::Transport),
                        wf.transport,
                    );
                    spawn_styled_button(
                        a,
                        "Construction",
                        UiAction::ToggleWorkerFocus(WorkerFocusKind::Construction),
                        wf.construction,
                    );
                }
                if drone.kind == DroneKind::Transport {
                    let picking = control.assigning_transport == Some(entity);
                    let lbl = if picking {
                        "Click Transport Line..."
                    } else {
                        "Assign Line"
                    };
                    spawn_styled_button(a, lbl, UiAction::StartAssignTransport, picking);
                    if assign.is_some() {
                        spawn_styled_button(
                            a,
                            "Clear Assignment",
                            UiAction::ClearTransportAssignment,
                            false,
                        );
                    }
                    spawn_whitelist_controls(a, inv, &ResourceKind::ACTIVE_CARGO_TYPES);
                }
                if drone.kind == DroneKind::Miner || drone.kind == DroneKind::Harvester {
                    let picking = control.assigning_miner == Some(entity);
                    let lbl = if drone.kind == DroneKind::Harvester {
                        if picking {
                            "Click Scrap/Ore/Forest..."
                        } else {
                            "Assign Scrap/Ore/Forest"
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
                if drone.kind == DroneKind::Worker || drone.kind == DroneKind::Harvester {
                    let picking_rec = control.assigning_recycling == Some(entity);
                    let rec_lbl = if picking_rec {
                        "Click Recycling Plant..."
                    } else {
                        "Assign Recycling"
                    };
                    spawn_styled_button(a, rec_lbl, UiAction::StartAssignRecycling, picking_rec);
                    if recycling_assign.is_some() {
                        spawn_styled_button(
                            a,
                            "Clear Recycling",
                            UiAction::ClearRecyclingAssignment,
                            false,
                        );
                    }
                }
                if drone.kind == DroneKind::Tanker
                    && let Some(fs) = fluid_opt
                {
                    spawn_styled_button(
                        a,
                        "Any Fluid",
                        UiAction::SetFluidFilter(None),
                        fs.filter.is_none(),
                    );
                    for &fk in &FluidKind::TANKER_FLUIDS {
                        spawn_styled_button(
                            a,
                            fk.label(),
                            UiAction::SetFluidFilter(Some(fk)),
                            fs.filter == Some(fk),
                        );
                    }
                    if !fs.is_empty() {
                        spawn_styled_button(a, "Flush Tank", UiAction::FlushFluidTank, false);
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
                if drone.kind.is_worker_class() {
                    spawn_removal_mark_controls(a, inv);
                }
                if drone.kind == DroneKind::Surveillance {
                    let targeting = control.targeting_surveil == Some(entity);
                    let lbl = if targeting {
                        "Click Target (RMB/Esc Cancel)"
                    } else {
                        "Surveil"
                    };
                    spawn_styled_button(a, lbl, UiAction::StartSurveil, targeting);
                }
                if drone.kind == DroneKind::Artillery
                    && let Some(c) = combat
                {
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
                if *dfaction == Faction::Blue && drone.kind != DroneKind::Hub {
                    let lbl = if marked_decomm {
                        "Cancel Decommission"
                    } else {
                        "Decommission"
                    };
                    spawn_styled_button(a, lbl, UiAction::ToggleDecommission, marked_decomm);
                }
            });
        }
    }
}
