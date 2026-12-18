use bevy::prelude::*;
use std::collections::HashSet;

use crate::config::GameConfig;
use crate::fog::{FogCellState, FogOfWar};
use crate::logistics::dispatch::{
    pick_constructor_job, pick_fueling_station_bay, pick_hauler_job, pick_miner_job,
    pick_repair_job, pick_supply_job,
};
use crate::logistics::snapshot::{BuildingSnap, ClaimSets, HubSnap, OreSnap, SiteSnap, UnitSnap};
use crate::logistics::transport::pick_transport_job;
use crate::territory::TerritoryState;
use crate::types::*;

fn mk_bldg(
    id: u32,
    kind: BuildingKind,
    metal: f32,
    metal_free: f32,
    is_paused: bool,
) -> BuildingSnap {
    let mut amounts = [0.0; ResourceKind::COUNT];
    amounts[ResourceKind::Metal.index()] = metal;
    let mut free_space_by = [metal_free; ResourceKind::COUNT];
    free_space_by[ResourceKind::ArmorPlate.index()] = 100.0;
    free_space_by[ResourceKind::BatteryPack.index()] = 100.0;

    // Default mask: accepts non-ammo resources unless ammo explicitly inserted
    let mut accepts_mask = ResourceMask::ALL;
    for &ak in &ResourceKind::AMMO_TYPES {
        accepts_mask.remove(ak);
    }

    BuildingSnap {
        entity: Entity::from_raw_u32(id).unwrap(),
        faction: Faction::Blue,
        kind,
        pos: Vec2::ZERO,
        radius: 28.0,
        half_extents: Vec2::splat(28.0),
        service_radius: 65.0,
        health: 300.0,
        max_health: 300.0,
        power_eff: 1.0,
        amounts,
        free_space: metal_free,
        free_space_by,
        accepts_mask,
        removal_marks: ResourceMask::EMPTY,
        transporter_serviced_out: ResourceMask::EMPTY,
        transporter_serviced_in: ResourceMask::EMPTY,
        rejected_resources: Vec::new(),
        has_demo: false,
        demolition_refund_remaining: 0.0,
        is_paused,
        factory_recipe: if kind == BuildingKind::Factory {
            Some(FactoryRecipe::Drone(DroneKind::LightCombat))
        } else {
            None
        },
        chemical_recipe: if kind == BuildingKind::ChemicalPlant {
            Some(ChemicalRecipe::SulfuricAcid)
        } else {
            None
        },
        needs_metal: if kind == BuildingKind::Factory {
            24.0
        } else {
            0.0
        },
        needs_copper_wire: 0.0,
        needs_armor_plates: 0.0,
        needs_battery_packs: 0.0,
        needs_lead: 0.0,
        needs_gunpowder: 0.0,
        needs_sulfuric_acid: 0.0,
        needs_diesel: 0.0,
        fluid: None,
        fluid_amount: 0.0,
        fluid_capacity: 0.0,
        fluid_filter: None,
        fluid_producer_fed: false,
        fluid_network_id: 0,
        refinery_crude_in: 0.0,
        refinery_crude_cap: 0.0,
        refinery_crude_piped: false,
        refinery_crude_network_id: 0,
        chem_fluid_in: [0.0; FluidKind::COUNT],
        chem_fluid_in_cap: 0.0,
        chem_fluid_piped: [false; FluidKind::COUNT],
        chem_fluid_nets: [0; FluidKind::COUNT],
        parking_free: false,
        parking_allowed: None,
        recycling_decommission_busy: false,
        recycling_decommission_needed: false,
        dc_needs_metal: 0.0,
        dc_needs_copper_wire: 0.0,
    }
}

fn mk_hub(id: u32, metal: f32, queued_metal_needed: f32, is_paused: bool) -> HubSnap {
    let mut amounts = [0.0; ResourceKind::COUNT];
    amounts[ResourceKind::Metal.index()] = metal;
    HubSnap {
        entity: Entity::from_raw_u32(id).unwrap(),
        faction: Faction::Blue,
        pos: Vec2::ZERO,
        radius: 40.0,
        half_extents: Vec2::splat(40.0),
        metal,
        metal_incoming: 0.0,
        metal_outgoing: 0.0,
        free_space: 300.0,
        battery_free_space: 40.0,
        queued_metal_needed,
        queued_battery_needed: 0.0,
        battery_incoming: 0.0,
        battery_outgoing: 0.0,
        removal_marks: ResourceMask::EMPTY,
        transporter_serviced_out: ResourceMask::EMPTY,
        transporter_serviced_in: ResourceMask::EMPTY,
        rejected_resources: Vec::new(),
        is_paused,
        amounts,
    }
}

#[test]
fn transport_prioritizes_hub_with_queued_deficit_and_deprioritizes_paused_buildings() {
    let empty_inv = Inventory::new(45.0);
    let wh = mk_bldg(1, BuildingKind::Warehouse, 200.0, 100.0, false);
    let paused_df = mk_bldg(2, BuildingKind::Factory, 0.0, 160.0, true);
    let active_df = mk_bldg(3, BuildingKind::Factory, 20.0, 140.0, false);

    // 1. Active Hub with queued drones & insufficient metal takes highest priority
    let hub_needing = mk_hub(4, 10.0, 50.0, false);
    let job = pick_transport_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        &[wh.clone(), paused_df.clone(), active_df.clone()],
        std::slice::from_ref(&hub_needing),
        &[],
    );
    assert!(matches!(
        job,
        Some(WorkerBehavior::TransportPickup { dest, resource: ResourceKind::Metal, .. })
            if dest == Entity::from_raw_u32(4).unwrap()
    ));

    // 2. Hub with NO queued drones yields to active Factory, which beats paused Factory
    let hub_idle = mk_hub(4, 10.0, 0.0, false);
    let job2 = pick_transport_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        &[wh.clone(), paused_df.clone(), active_df.clone()],
        std::slice::from_ref(&hub_idle),
        &[],
    );
    assert!(matches!(
        job2,
        Some(WorkerBehavior::TransportPickup { dest, resource: ResourceKind::Metal, .. })
            if dest == Entity::from_raw_u32(3).unwrap()
    ));

    // 3. When only paused Factory needs metal, transport serves it at lowest priority
    let job3 = pick_transport_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        &[wh, paused_df],
        std::slice::from_ref(&hub_idle),
        &[],
    );
    assert!(matches!(
        job3,
        Some(WorkerBehavior::TransportPickup { dest, resource: ResourceKind::Metal, .. })
            if dest == Entity::from_raw_u32(2).unwrap()
    ));
}

#[test]
fn warehouse_evicts_excluded_resources_and_constructor_falls_back_to_smelter() {
    let empty_inv = Inventory::new(45.0);
    let mut wh1 = mk_bldg(10, BuildingKind::Warehouse, 0.0, 200.0, false);
    wh1.rejected_resources.push((ResourceKind::LightAmmo, 40.0));
    let mut depot = mk_bldg(11, BuildingKind::AmmoDepot, 0.0, 300.0, false);
    depot.accepts_mask.insert(ResourceKind::LightAmmo);

    let job = pick_transport_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        &[wh1.clone(), depot],
        &[],
        &[],
    );
    assert!(matches!(
        job,
        Some(WorkerBehavior::TransportPickup {
            source,
            dest,
            resource: ResourceKind::LightAmmo,
            ..
        }) if source == Entity::from_raw_u32(10).unwrap()
            && dest == Entity::from_raw_u32(11).unwrap()
    ));

    let smelter = mk_bldg(12, BuildingKind::Smelter, 30.0, 30.0, false);
    let empty_hub = mk_hub(13, 0.0, 0.0, false);
    let site = SiteSnap {
        entity: Entity::from_raw_u32(14).unwrap(),
        faction: Faction::Blue,
        kind: BuildingKind::Warehouse,
        pos: Vec2::ZERO,
        half_extents: Vec2::splat(40.0),
        queue_order: 0,
        cancelled: false,
        metal_delivered: 0.0,
        metal_outgoing: 0.0,
        metal_needed: 25.0,
        metal_incoming: 0.0,
        copper_wire_delivered: 0.0,
        copper_wire_outgoing: 0.0,
        copper_wire_needed: 0.0,
        copper_wire_incoming: 0.0,
    };
    let cfg = GameConfig::load_from_disk();
    let fog = FogOfWar::new(&cfg);
    let territory = TerritoryState::new(&cfg);
    let mut claimed = HashSet::new();
    let cjob = pick_constructor_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        &[wh1, smelter],
        std::slice::from_ref(&empty_hub),
        std::slice::from_ref(&site),
        &[],
        &fog,
        &territory,
        &mut claimed,
    );
    assert!(matches!(
        cjob,
        Some(WorkerBehavior::FetchingMetalForBuild { source, .. })
            if source == Entity::from_raw_u32(12).unwrap()
    ));
}

#[test]
fn transport_with_leftover_undeliverable_ammo_still_hauls_metal_to_drone_factory() {
    let mut t_inv = Inventory::new(45.0);
    t_inv.add_unfiltered(ResourceKind::LightAmmo, 9.0);

    let wh = mk_bldg(20, BuildingKind::Warehouse, 285.0, 15.0, false);
    let mut full_depot = mk_bldg(21, BuildingKind::AmmoDepot, 0.0, 0.0, false);
    full_depot.accepts_mask.insert(ResourceKind::LightAmmo);
    let df = mk_bldg(22, BuildingKind::Factory, 15.0, 145.0, false);

    let job = pick_transport_job(
        Faction::Blue,
        Vec2::ZERO,
        &t_inv,
        &[wh, full_depot, df],
        &[],
        &[],
    );
    assert!(matches!(
        job,
        Some(WorkerBehavior::TransportPickup {
            source,
            dest,
            resource: ResourceKind::Metal,
            ..
        }) if source == Entity::from_raw_u32(20).unwrap()
            && dest == Entity::from_raw_u32(22).unwrap()
    ));
}

#[test]
fn transport_line_moves_requested_resources_strictly_start_to_end_including_warehouses() {
    use crate::logistics::lines::{build_transport_line_snaps, pick_line_transport_job};
    use crate::logistics::snapshot::{ClaimSets, WorldSnapshot};
    use std::collections::HashMap;

    let cfg = GameConfig::load_from_disk();
    let empty_inv = Inventory::new(45.0);

    // Directed 3-tile line from Start (0,0) -> (1,0) -> End (2,0) (x = 20, 60, 100, y = 20)
    let tiles = [
        (Faction::Blue, 1u64, 0usize, Vec2::new(20.0, 20.0), 1.0),
        (Faction::Blue, 1u64, 1usize, Vec2::new(60.0, 20.0), 1.0),
        (Faction::Blue, 1u64, 2usize, Vec2::new(100.0, 20.0), 1.0),
    ];

    // Warehouse A touching start tile 0 on the west (x = -40, y = 20) with Metal & Ore
    let mut wh_start = mk_bldg(30, BuildingKind::Warehouse, 60.0, 100.0, false);
    wh_start.pos = Vec2::new(-40.0, 20.0);
    wh_start.half_extents = Vec2::splat(40.0);
    *wh_start.amount_mut(ResourceKind::Ore) = 80.0;

    // Warehouse B touching end tile 2 on the east (x = 160, y = 20), filtered to ONLY accept Metal
    let mut wh_end = mk_bldg(31, BuildingKind::Warehouse, 0.0, 200.0, false);
    wh_end.pos = Vec2::new(160.0, 20.0);
    wh_end.half_extents = Vec2::splat(40.0);
    wh_end.accepts_mask = ResourceMask::EMPTY;
    wh_end.accepts_mask.insert(ResourceKind::Metal);
    *wh_end.amount_mut(ResourceKind::BatteryPack) = 15.0; // must NOT flow backward to wh_start!

    // Disconnected Factory far away -> must be ignored
    let mut far_df = mk_bldg(32, BuildingKind::Factory, 0.0, 160.0, false);
    far_df.pos = Vec2::new(500.0, 500.0);
    far_df.half_extents = Vec2::splat(40.0);

    let bldgs = vec![wh_start.clone(), wh_end.clone(), far_df];
    let lines = build_transport_line_snaps(&tiles, &bldgs, &[], &[], &cfg);
    let line = lines
        .get(&(Faction::Blue, 1))
        .expect("line should exist")
        .clone();
    assert!(line.is_downstream(wh_start.entity, wh_end.entity));
    assert!(!line.is_downstream(wh_end.entity, wh_start.entity));
    assert!(!line.is_connected(Entity::from_raw_u32(32).unwrap()));

    let snap = WorldSnapshot {
        bldgs,
        hubs: Vec::new(),
        sites: Vec::new(),
        lines: lines.clone(),
        pending_line_ids: HashSet::new(),
        ores: Vec::new(),
        scraps: Vec::new(),
        forests: Vec::new(),
        piles: Vec::new(),
        node_patches: HashMap::new(),
        units: Vec::new(),
        bg_delivery_anchors: HashMap::new(),
        bg_hold_cells: HashMap::new(),
        claims: ClaimSets::default(),
    };

    // 1. Start -> End: moves Metal from Warehouse A -> Warehouse B (respecting B's filter)
    let job_fwd = pick_line_transport_job(
        Faction::Blue,
        Vec2::new(60.0, 20.0),
        &empty_inv,
        &line,
        &snap,
        &cfg,
    );
    assert!(
        matches!(
            job_fwd,
            Some(WorkerBehavior::TransportPickup {
                source,
                dest,
                resource: ResourceKind::Metal,
                ..
            }) if source == wh_start.entity && dest == wh_end.entity
        ),
        "Expected Start -> End Metal transfer between Warehouses, got {:?}",
        job_fwd
    );

    // 2. When Warehouse A has no Metal left (only Ore, which B rejects) and Warehouse B has BatteryPacks
    //    (which A accepts), NOTHING moves backward End -> Start!
    let mut wh_start_no_metal = wh_start.clone();
    *wh_start_no_metal.amount_mut(ResourceKind::Metal) = 0.0;
    let snap2 = WorldSnapshot {
        bldgs: vec![wh_start_no_metal, wh_end],
        hubs: Vec::new(),
        sites: Vec::new(),
        lines,
        pending_line_ids: HashSet::new(),
        ores: Vec::new(),
        scraps: Vec::new(),
        forests: Vec::new(),
        piles: Vec::new(),
        node_patches: HashMap::new(),
        units: Vec::new(),
        bg_delivery_anchors: HashMap::new(),
        bg_hold_cells: HashMap::new(),
        claims: ClaimSets::default(),
    };
    let job_rev = pick_line_transport_job(
        Faction::Blue,
        Vec2::new(60.0, 20.0),
        &empty_inv,
        &line,
        &snap2,
        &cfg,
    );
    assert!(
        job_rev.is_none(),
        "Directed Transport Line must NEVER haul upstream (End -> Start) or send filtered-out Ore, got {:?}",
        job_rev
    );
}

#[test]
fn flush_adjacent_warehouses_connected_by_short_bridge_and_u_loop_transfer_right_to_left() {
    use crate::logistics::lines::{build_transport_line_snaps, pick_line_transport_job};
    use crate::logistics::snapshot::{ClaimSets, WorldSnapshot};
    use std::collections::HashMap;

    let cfg = GameConfig::load_from_disk();
    let g = cfg.map.build_grid_size; // 40.0
    let empty_inv = Inventory::new(45.0);

    // Two flush-adjacent 2x2 Warehouses sharing the vertical grid edge x = 0:
    // Left WH: x in [-2g, 0], y in [-g, g] -> center (-g, 0)
    // Right WH: x in [0, 2g], y in [-g, g] -> center (+g, 0)
    let mut left_wh = mk_bldg(40, BuildingKind::Warehouse, 0.0, 300.0, false);
    left_wh.pos = Vec2::new(-g, 0.0);
    left_wh.half_extents = Vec2::splat(g);
    left_wh.accepts_mask = ResourceMask::EMPTY;
    left_wh.accepts_mask.insert(ResourceKind::Metal);

    let mut right_wh = mk_bldg(41, BuildingKind::Warehouse, 300.0, 0.0, false);
    right_wh.pos = Vec2::new(g, 0.0);
    right_wh.half_extents = Vec2::splat(g);
    right_wh.accepts_mask = ResourceMask::EMPTY;
    right_wh.accepts_mask.insert(ResourceKind::Metal);

    // Top 2-tile bridge right -> left: cell (0, 1) -> (-1, 1)
    let top_tiles = [
        (
            Faction::Blue,
            1u64,
            0usize,
            Vec2::new(0.5 * g, 1.5 * g),
            1.0,
        ),
        (
            Faction::Blue,
            1u64,
            1usize,
            Vec2::new(-0.5 * g, 1.5 * g),
            1.0,
        ),
    ];
    // Bottom 4-tile U-loop right -> left: (0,-2) -> (0,-3) -> (-1,-3) -> (-1,-2)
    let bot_tiles = [
        (
            Faction::Blue,
            2u64,
            0usize,
            Vec2::new(0.5 * g, -1.5 * g),
            1.0,
        ),
        (
            Faction::Blue,
            2u64,
            1usize,
            Vec2::new(0.5 * g, -2.5 * g),
            1.0,
        ),
        (
            Faction::Blue,
            2u64,
            2usize,
            Vec2::new(-0.5 * g, -2.5 * g),
            1.0,
        ),
        (
            Faction::Blue,
            2u64,
            3usize,
            Vec2::new(-0.5 * g, -1.5 * g),
            1.0,
        ),
    ];

    let all_tiles: Vec<_> = top_tiles.into_iter().chain(bot_tiles).collect();
    let bldgs = vec![left_wh.clone(), right_wh.clone()];
    let lines = build_transport_line_snaps(&all_tiles, &bldgs, &[], &[], &cfg);
    let snap = WorldSnapshot {
        bldgs,
        hubs: Vec::new(),
        sites: Vec::new(),
        lines: lines.clone(),
        pending_line_ids: HashSet::new(),
        ores: Vec::new(),
        scraps: Vec::new(),
        forests: Vec::new(),
        piles: Vec::new(),
        node_patches: HashMap::new(),
        units: Vec::new(),
        bg_delivery_anchors: HashMap::new(),
        bg_hold_cells: HashMap::new(),
        claims: ClaimSets::default(),
    };

    for (line_id, probe_pos) in [
        (1u64, Vec2::new(-0.5 * g, 1.5 * g)),
        (2u64, Vec2::new(0.5 * g, -1.5 * g)),
    ] {
        let line = lines.get(&(Faction::Blue, line_id)).unwrap();
        assert!(
            line.is_downstream(right_wh.entity, left_wh.entity),
            "Line #{line_id}: right_wh should be strictly upstream of left_wh (conns={:?})",
            line.connections
        );
        let job = pick_line_transport_job(Faction::Blue, probe_pos, &empty_inv, line, &snap, &cfg);
        assert!(
            matches!(
                job,
                Some(WorkerBehavior::TransportPickup {
                    source,
                    dest,
                    resource: ResourceKind::Metal,
                    ..
                }) if source == right_wh.entity && dest == left_wh.entity
            ),
            "Line #{line_id} should haul Metal from right_wh to left_wh, got {:?}",
            job
        );
    }
}

#[test]
fn transport_pulls_metal_directly_from_smelter_when_warehouses_full_of_ore() {
    let empty_inv = Inventory::new(45.0);
    let mut wh = mk_bldg(40, BuildingKind::Warehouse, 0.0, 0.0, false);
    *wh.amount_mut(ResourceKind::Ore) = 300.0;
    wh.free_space_by[ResourceKind::Ore.index()] = 0.0;
    wh.free_space_by[ResourceKind::Metal.index()] = 0.0;

    let mut smelter = mk_bldg(41, BuildingKind::Smelter, 60.0, 0.0, false);
    *smelter.amount_mut(ResourceKind::Ore) = 60.0;
    smelter.free_space_by[ResourceKind::Ore.index()] = 0.0;
    smelter.free_space_by[ResourceKind::Metal.index()] = 0.0;

    let df = mk_bldg(42, BuildingKind::Factory, 0.0, 160.0, false);

    let job = pick_transport_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        &[wh, smelter.clone(), df.clone()],
        &[],
        &[],
    );
    assert!(
        matches!(
            job,
            Some(WorkerBehavior::TransportPickup {
                source,
                dest,
                resource: ResourceKind::Metal,
                ..
            }) if source == smelter.entity && dest == df.entity
        ),
        "Expected direct Smelter -> Factory Metal job, got {:?}",
        job
    );
}

#[test]
fn assigned_miner_only_mines_its_assigned_ore_deposit() {
    let fog = FogOfWar {
        cols: 4,
        rows: 4,
        cell_size: 200.0,
        map_width: 800.0,
        map_height: 800.0,
        blue: vec![FogCellState::Visible; 16],
        red: vec![FogCellState::Visible; 16],
        debug_reveal_all: true,
        timer: 0.0,
        version: 1,
        blue_explored_version: 1,
        red_explored_version: 1,
        blue_seen_buildings: HashSet::new(),
    };

    let empty_inv = Inventory::new(30.0);
    let mut smelter = mk_bldg(60, BuildingKind::Smelter, 0.0, 60.0, false);
    smelter.free_space_by[ResourceKind::Ore.index()] = 60.0;

    let near_ore = OreSnap {
        entity: Entity::from_raw_u32(61).unwrap(),
        pos: Vec2::new(50.0, 0.0),
        remaining: 2000.0,
        patch_id: 1,
    };
    let far_ore = OreSnap {
        entity: Entity::from_raw_u32(62).unwrap(),
        pos: Vec2::new(400.0, 0.0),
        remaining: 2000.0,
        patch_id: 2,
    };

    let territory = TerritoryState::new(&GameConfig::load_from_disk());
    let auto_job = pick_miner_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        std::slice::from_ref(&smelter),
        &[],
        &[],
        &[near_ore.clone(), far_ore.clone()],
        &[],
        &fog,
        &territory,
        None,
    );
    assert!(matches!(auto_job, Some(WorkerBehavior::Mining(e)) if e == near_ore.entity));

    let assigned_job = pick_miner_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        std::slice::from_ref(&smelter),
        &[],
        &[],
        &[near_ore, far_ore.clone()],
        &[],
        &fog,
        &territory,
        Some(far_ore.entity),
    );
    assert!(matches!(assigned_job, Some(WorkerBehavior::Mining(e)) if e == far_ore.entity));
}

#[test]
fn support_drones_pick_fueling_station_bay_never_hub_or_power_plant() {
    let cfg = GameConfig::load_from_disk();
    let mut pp = mk_bldg(70, BuildingKind::PowerPlant, 0.0, 0.0, false);
    pp.pos = Vec2::new(20.0, 0.0);
    let mut fs = mk_bldg(71, BuildingKind::FuelingStation, 0.0, 0.0, false);
    fs.pos = Vec2::new(220.0, 0.0);
    fs.fluid = Some(FluidKind::Diesel);
    fs.fluid_amount = 80.0;
    fs.fluid_capacity = 200.0;

    let claims = ClaimSets::default();
    let fs_e = fs.entity;

    let picked =
        pick_fueling_station_bay(Faction::Blue, Vec2::ZERO, &[pp.clone(), fs], &claims, &cfg);
    assert!(matches!(picked, Some((e, 0, _)) if e == fs_e));

    let picked_none = pick_fueling_station_bay(
        Faction::Blue,
        Vec2::ZERO,
        std::slice::from_ref(&pp),
        &claims,
        &cfg,
    );
    assert!(picked_none.is_none());
}

#[test]
fn only_constructors_repair_and_demolish_buildings() {
    let mut loaded_inv = Inventory::new(35.0);
    loaded_inv.add_unfiltered(ResourceKind::Metal, 20.0);

    let mut damaged_bldg = mk_bldg(80, BuildingKind::Smelter, 0.0, 60.0, false);
    damaged_bldg.health = 150.0;
    damaged_bldg.max_health = 320.0;

    let mut demo_bldg = mk_bldg(81, BuildingKind::Warehouse, 0.0, 300.0, false);
    demo_bldg.has_demo = true;

    let cfg = GameConfig::load_from_disk();
    let territory = TerritoryState::new(&cfg);
    let mut claimed = HashSet::new();

    let repair_drone_job = pick_repair_job(
        Faction::Blue,
        Vec2::ZERO,
        &loaded_inv,
        std::slice::from_ref(&damaged_bldg),
        &[],
        &[],
        &territory,
        &mut claimed,
    );
    assert!(repair_drone_job.is_none());

    let fog = FogOfWar::new(&cfg);
    let ctor_repair = pick_constructor_job(
        Faction::Blue,
        Vec2::ZERO,
        &loaded_inv,
        std::slice::from_ref(&damaged_bldg),
        &[],
        &[],
        &[],
        &fog,
        &territory,
        &mut claimed,
    );
    assert!(
        matches!(ctor_repair, Some(WorkerBehavior::RepairingTarget(e)) if e == damaged_bldg.entity)
    );

    let ctor_demo = pick_constructor_job(
        Faction::Blue,
        Vec2::ZERO,
        &loaded_inv,
        std::slice::from_ref(&demo_bldg),
        &[],
        &[],
        &[],
        &fog,
        &territory,
        &mut claimed,
    );
    assert!(matches!(ctor_demo, Some(WorkerBehavior::Demolishing(e)) if e == demo_bldg.entity));
}

#[test]
fn hauler_ignores_disabled_unit_already_inside_repair_station_radius() {
    let mut repair_st = mk_bldg(90, BuildingKind::RepairStation, 50.0, 70.0, false);
    repair_st.pos = Vec2::new(100.0, 0.0);
    repair_st.service_radius = 85.0;

    let unit_at_station = UnitSnap {
        entity: Entity::from_raw_u32(91).unwrap(),
        faction: Faction::Blue,
        kind: DroneKind::LightCombat,
        pos: Vec2::new(148.0, 0.0),
        health_frac: 0.10,
        health_tier: DamageTier::Heavy,
        power_frac: 0.5,
        power_current: 18.0,
        power_max: 36.0,
        is_carried: false,
        is_moving: false,
        is_rail_snapped: false,
        is_airborne: false,
        marked_for_decommission: false,
        is_offline: false,
        over_cap_disabled: false,
        marked_removal_cargo: Vec::new(),
        ammo_kind: Some(ResourceKind::LightAmmo),
        ammo_frac: 0.5,
        ammo_current: 18.0,
        ammo_max: 36.0,
        ready_to_deploy: true,
        battle_group: None,
        awaiting_apc_pickup: false,
    };
    let unit_in_field = UnitSnap {
        entity: Entity::from_raw_u32(92).unwrap(),
        faction: Faction::Blue,
        kind: DroneKind::LightCombat,
        pos: Vec2::new(500.0, 0.0),
        health_frac: 0.10,
        health_tier: DamageTier::Heavy,
        power_frac: 0.5,
        power_current: 18.0,
        power_max: 36.0,
        is_carried: false,
        is_moving: false,
        is_rail_snapped: false,
        is_airborne: false,
        marked_for_decommission: false,
        is_offline: false,
        over_cap_disabled: false,
        marked_removal_cargo: Vec::new(),
        ammo_kind: Some(ResourceKind::LightAmmo),
        ammo_frac: 0.5,
        ammo_current: 18.0,
        ammo_max: 36.0,
        ready_to_deploy: true,
        battle_group: None,
        awaiting_apc_pickup: false,
    };

    let cfg = GameConfig::load_from_disk();
    let territory = TerritoryState::new(&cfg);
    let mut fog = FogOfWar::new(&cfg);
    fog.debug_reveal_all = true;

    let mut claimed = HashSet::new();
    let job_none = pick_hauler_job(
        Faction::Blue,
        Vec2::new(150.0, 0.0),
        std::slice::from_ref(&repair_st),
        std::slice::from_ref(&unit_at_station),
        &territory,
        &fog,
        &cfg,
        &mut claimed,
    );
    assert!(job_none.is_none());

    let job_field = pick_hauler_job(
        Faction::Blue,
        Vec2::new(150.0, 0.0),
        std::slice::from_ref(&repair_st),
        &[unit_at_station, unit_in_field.clone()],
        &territory,
        &fog,
        &cfg,
        &mut claimed,
    );
    assert!(
        matches!(job_field, Some(WorkerBehavior::FetchingDisabledUnit(e)) if e == unit_in_field.entity)
    );
}

#[test]
fn transport_delivers_armor_plates_to_heavy_factory_without_stealing_back() {
    let empty_inv = Inventory::new(45.0);
    let mut plate_maker = mk_bldg(101, BuildingKind::Factory, 45.0, 95.0, false);
    plate_maker.factory_recipe = Some(FactoryRecipe::ArmorPlate);
    plate_maker.needs_armor_plates = 0.0;
    *plate_maker.amount_mut(ResourceKind::ArmorPlate) = 10.0;

    let mut heavy_maker = mk_bldg(102, BuildingKind::Factory, 100.0, 40.0, false);
    heavy_maker.factory_recipe = Some(FactoryRecipe::Drone(DroneKind::HeavyCombat));
    heavy_maker.needs_armor_plates = 6.0;
    *heavy_maker.amount_mut(ResourceKind::ArmorPlate) = 0.0;

    let wh = mk_bldg(103, BuildingKind::Warehouse, 100.0, 200.0, false);

    let job = pick_transport_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        &[plate_maker.clone(), heavy_maker.clone(), wh.clone()],
        &[],
        &[],
    );
    assert!(
        matches!(
            job,
            Some(WorkerBehavior::TransportPickup {
                source,
                dest,
                resource: ResourceKind::ArmorPlate,
                ..
            }) if source == plate_maker.entity && dest == heavy_maker.entity
        ),
        "Expected Transport to deliver ArmorPlate from plate_maker -> heavy_maker, got {:?}",
        job
    );

    *heavy_maker.amount_mut(ResourceKind::ArmorPlate) = 12.0;
    *plate_maker.amount_mut(ResourceKind::ArmorPlate) = 0.0;
    let job_after = pick_transport_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        &[plate_maker, heavy_maker.clone(), wh],
        &[],
        &[],
    );
    assert!(
        !matches!(
            job_after,
            Some(WorkerBehavior::TransportPickup {
                source,
                resource: ResourceKind::ArmorPlate,
                ..
            }) if source == heavy_maker.entity
        ),
        "Transport must NOT steal ArmorPlate inputs from a HeavyCombat Factory, got {:?}",
        job_after
    );
}

#[test]
fn transport_delivers_metal_to_queued_construction_sites_in_fifo_order() {
    let empty_inv = Inventory::new(45.0);
    let wh = mk_bldg(201, BuildingKind::Warehouse, 100.0, 200.0, false);
    let starved_fac = mk_bldg(202, BuildingKind::Factory, 10.0, 150.0, false);
    let buffered_fac = mk_bldg(206, BuildingKind::Factory, 50.0, 110.0, false);
    let site1 = SiteSnap {
        entity: Entity::from_raw_u32(203).unwrap(),
        faction: Faction::Blue,
        kind: BuildingKind::Warehouse,
        pos: Vec2::new(120.0, 0.0),
        half_extents: Vec2::splat(40.0),
        queue_order: 0,
        cancelled: false,
        metal_delivered: 0.0,
        metal_outgoing: 0.0,
        metal_needed: 35.0,
        metal_incoming: 0.0,
        copper_wire_delivered: 0.0,
        copper_wire_outgoing: 0.0,
        copper_wire_needed: 0.0,
        copper_wire_incoming: 0.0,
    };
    let site2 = SiteSnap {
        entity: Entity::from_raw_u32(204).unwrap(),
        faction: Faction::Blue,
        kind: BuildingKind::Warehouse,
        pos: Vec2::new(220.0, 0.0),
        half_extents: Vec2::splat(40.0),
        queue_order: 1,
        cancelled: false,
        metal_delivered: 0.0,
        metal_outgoing: 0.0,
        metal_needed: 25.0,
        metal_incoming: 0.0,
        copper_wire_delivered: 0.0,
        copper_wire_outgoing: 0.0,
        copper_wire_needed: 0.0,
        copper_wire_incoming: 0.0,
    };

    // 0. Critically starved active Factory (<35m) is fed first
    let job_crit = pick_transport_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        &[wh.clone(), starved_fac],
        &[],
        &[site1.clone(), site2.clone()],
    );
    assert!(matches!(
        job_crit,
        Some(WorkerBehavior::TransportPickup {
            dest,
            resource: ResourceKind::Metal,
            ..
        }) if dest == Entity::from_raw_u32(202).unwrap()
    ));

    // 1. Once Factory has working buffer (>=35m), Transport supplies earliest queued site (site1)
    let job1 = pick_transport_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        &[wh.clone(), buffered_fac.clone()],
        &[],
        &[site1.clone(), site2.clone()],
    );
    assert!(matches!(
        job1,
        Some(WorkerBehavior::TransportPickup {
            source,
            dest,
            resource: ResourceKind::Metal,
            amount,
        }) if source == wh.entity && dest == site1.entity && (amount - 35.0).abs() < 0.01
    ));

    // 2. Once site1's metal is incoming, second Transport supplies site2 in FIFO order
    let mut site1_covered = site1.clone();
    site1_covered.metal_incoming = 35.0;
    let job2 = pick_transport_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        &[wh.clone(), buffered_fac],
        &[],
        &[site1_covered.clone(), site2.clone()],
    );
    assert!(matches!(
        job2,
        Some(WorkerBehavior::TransportPickup {
            source,
            dest,
            resource: ResourceKind::Metal,
            amount,
        }) if source == wh.entity && dest == site2.entity && (amount - 25.0).abs() < 0.01
    ));

    // 3. Constructor heads straight to site1 without fetching metal when Transport covers it
    let cfg = GameConfig::load_from_disk();
    let fog = FogOfWar::new(&cfg);
    let territory = TerritoryState::new(&cfg);
    let mut claimed = HashSet::new();
    let cjob = pick_constructor_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        std::slice::from_ref(&wh),
        &[],
        std::slice::from_ref(&site1_covered),
        &[],
        &fog,
        &territory,
        &mut claimed,
    );
    assert!(matches!(cjob, Some(WorkerBehavior::BuildingSite(e)) if e == site1.entity));

    // 4. With no Warehouse/Smelter, Transport pulls Hub surplus without touching Hub's reserve
    let hub = mk_hub(205, 80.0, 50.0, false);
    let job_hub = pick_transport_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        &[],
        std::slice::from_ref(&hub),
        std::slice::from_ref(&site1),
    );
    assert!(matches!(
        job_hub,
        Some(WorkerBehavior::TransportPickup {
            source,
            dest,
            resource: ResourceKind::Metal,
            amount,
        }) if source == hub.entity && dest == site1.entity && (amount - 30.0).abs() < 0.01
    ));
}

#[test]
fn supply_drone_picks_battery_source_even_when_ammo_bay_is_full() {
    let mut inv = Inventory::new_with_dedicated(120.0, &[(ResourceKind::BatteryPack, 12.0)]);
    inv.set_allowed_slice(&ResourceKind::ACTIVE_SUPPLY_TYPES);
    assert_eq!(inv.add(ResourceKind::LightAmmo, 120.0), 120.0);

    let mut depot = mk_bldg(301, BuildingKind::AmmoDepot, 0.0, 200.0, false);
    depot.pos = Vec2::new(40.0, 0.0);
    depot.accepts_mask.insert(ResourceKind::LightAmmo);
    *depot.amount_mut(ResourceKind::LightAmmo) = 200.0;

    let mut wh = mk_bldg(302, BuildingKind::Warehouse, 0.0, 200.0, false);
    wh.pos = Vec2::new(160.0, 0.0);
    *wh.amount_mut(ResourceKind::BatteryPack) = 10.0;

    let territory = TerritoryState::new(&GameConfig::load_from_disk());
    let mut claimed = HashSet::new();
    let job = pick_supply_job(
        Faction::Blue,
        Vec2::ZERO,
        &inv,
        &[depot.clone(), wh.clone()],
        &[],
        &[],
        &territory,
        None,
        None,
        &mut claimed,
    );
    assert!(
        matches!(job, Some(WorkerBehavior::RefillingSupply(e)) if e == wh.entity),
        "With full ammo bay and empty dedicated battery bay, Supply Drone must pick BatteryPack source instead of AmmoDepot, got {:?}",
        job
    );

    // Once dedicated BatteryPack bay is also full, Supply Drone should not loop back to refill
    assert_eq!(inv.add(ResourceKind::BatteryPack, 12.0), 12.0);
    let job_full = pick_supply_job(
        Faction::Blue,
        Vec2::ZERO,
        &inv,
        &[depot, wh],
        &[],
        &[],
        &territory,
        None,
        None,
        &mut claimed,
    );
    assert!(
        job_full.is_none(),
        "Fully stocked Supply Drone should not pick a refill job, got {:?}",
        job_full
    );
}

#[test]
fn factory_inputs_depend_only_on_current_recipe_and_evacuate_unused_resources() {
    let empty_inv = Inventory::new(45.0);

    // 1. Idle Factory must not accept or request Metal (even when Warehouse has plenty)
    let mut idle_fac = mk_bldg(310, BuildingKind::Factory, 0.0, 140.0, false);
    idle_fac.factory_recipe = None;
    idle_fac.needs_metal = 0.0;
    idle_fac.needs_armor_plates = 0.0;
    idle_fac.needs_battery_packs = 0.0;

    let mut wh = mk_bldg(311, BuildingKind::Warehouse, 200.0, 100.0, false);
    *wh.amount_mut(ResourceKind::BatteryPack) = 10.0;
    *wh.amount_mut(ResourceKind::ArmorPlate) = 10.0;

    assert!(!idle_fac.accepts_as_input(ResourceKind::Metal, 1.0));
    assert!(!idle_fac.accepts_as_input(ResourceKind::BatteryPack, 1.0));
    assert!(!idle_fac.accepts_as_input(ResourceKind::ArmorPlate, 1.0));

    let job_idle_auto = pick_transport_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        &[wh.clone(), idle_fac.clone()],
        &[],
        &[],
    );
    assert!(
        job_idle_auto.is_none(),
        "Idle Factory must not emit Metal or component input requests, got {:?}",
        job_idle_auto
    );

    // 2. Factory producing LightAmmo with leftover BatteryPacks evacuates them to a LightCombat Factory or Warehouse
    let mut ammo_fac = mk_bldg(312, BuildingKind::Factory, 60.0, 80.0, false);
    ammo_fac.factory_recipe = Some(FactoryRecipe::Ammo(ResourceKind::LightAmmo));
    ammo_fac.needs_metal = 5.0;
    ammo_fac.needs_armor_plates = 0.0;
    ammo_fac.needs_battery_packs = 0.0;
    *ammo_fac.amount_mut(ResourceKind::BatteryPack) = 6.0;
    ammo_fac
        .rejected_resources
        .push((ResourceKind::BatteryPack, 6.0));

    assert!(ammo_fac.accepts_as_input(ResourceKind::Metal, 1.0));
    assert!(!ammo_fac.accepts_as_input(ResourceKind::BatteryPack, 1.0));
    assert!(!ammo_fac.accepts_as_input(ResourceKind::ArmorPlate, 1.0));
    assert!(ammo_fac.offers_as_output(ResourceKind::BatteryPack, 1.0));
    assert!(!ammo_fac.offers_as_output(ResourceKind::Metal, 1.0));

    let job_evac_wh = pick_transport_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        &[wh.clone(), ammo_fac.clone()],
        &[],
        &[],
    );
    assert!(
        matches!(
            job_evac_wh,
            Some(WorkerBehavior::TransportPickup {
                source,
                dest,
                resource: ResourceKind::BatteryPack,
                ..
            }) if source == ammo_fac.entity && dest == wh.entity
        ),
        "LightAmmo Factory should evacuate leftover BatteryPacks to Warehouse, got {:?}",
        job_evac_wh
    );

    // If a LightCombat Factory is present, leftover BatteryPacks route directly to it
    let mut lc_fac = mk_bldg(313, BuildingKind::Factory, 60.0, 80.0, false);
    lc_fac.factory_recipe = Some(FactoryRecipe::Drone(DroneKind::LightCombat));
    lc_fac.needs_metal = 24.0;
    lc_fac.needs_battery_packs = 1.0;

    let job_evac_lc = pick_transport_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        &[wh, ammo_fac.clone(), lc_fac.clone()],
        &[],
        &[],
    );
    assert!(
        matches!(
            job_evac_lc,
            Some(WorkerBehavior::TransportPickup {
                source,
                dest,
                resource: ResourceKind::BatteryPack,
                ..
            }) if source == ammo_fac.entity && dest == lc_fac.entity
        ),
        "LightAmmo Factory should evacuate leftover BatteryPacks directly to LightCombat Factory, got {:?}",
        job_evac_lc
    );
}

#[test]
fn transport_whitelist_filters_both_autonomous_and_line_pickups_while_delivering_carried_cargo() {
    use crate::logistics::lines::{build_transport_line_snaps, pick_line_transport_job};
    use crate::logistics::snapshot::{ClaimSets, WorldSnapshot};
    use std::collections::HashMap;

    let cfg = GameConfig::load_from_disk();
    let g = cfg.map.build_grid_size;

    // Recycling Plant with BOTH Metal and BatteryPacks, connected to a Warehouse accepting all
    let mut rp = mk_bldg(401, BuildingKind::RecyclingPlant, 0.0, 60.0, false);
    rp.pos = Vec2::new(0.0, 0.0);
    rp.half_extents = Vec2::splat(g);
    rp.amounts[ResourceKind::Metal.index()] = 20.0;
    rp.amounts[ResourceKind::BatteryPack.index()] = 15.0;

    let mut wh = mk_bldg(402, BuildingKind::Warehouse, 0.0, 300.0, false);
    wh.pos = Vec2::new(g * 4.0, 0.0);
    wh.half_extents = Vec2::splat(g);

    let tiles = vec![
        (Faction::Blue, 1u64, 0usize, Vec2::new(g * 1.5, 0.0), 1.0),
        (Faction::Blue, 1u64, 1usize, Vec2::new(g * 2.5, 0.0), 1.0),
    ];
    let bldgs = vec![rp.clone(), wh.clone()];
    let lines = build_transport_line_snaps(&tiles, &bldgs, &[], &[], &cfg);
    let line = lines.get(&(Faction::Blue, 1)).expect("line should exist");
    let snap = WorldSnapshot {
        bldgs: bldgs.clone(),
        hubs: Vec::new(),
        sites: Vec::new(),
        lines: HashMap::new(),
        pending_line_ids: HashSet::new(),
        ores: Vec::new(),
        scraps: Vec::new(),
        forests: Vec::new(),
        piles: Vec::new(),
        node_patches: HashMap::new(),
        units: Vec::new(),
        bg_delivery_anchors: HashMap::new(),
        bg_hold_cells: HashMap::new(),
        claims: ClaimSets::default(),
    };

    // 1. Default (whitelist off): carries Metal/BatteryPack normally
    let mut t_inv = Inventory::new(45.0);
    assert!(pick_transport_job(Faction::Blue, Vec2::ZERO, &t_inv, &bldgs, &[], &[]).is_some());
    assert!(
        pick_line_transport_job(
            Faction::Blue,
            Vec2::new(g * 1.5, 0.0),
            &t_inv,
            line,
            &snap,
            &cfg
        )
        .is_some()
    );

    // 2. Whitelist ON (empty by default): picks up NOTHING on auto or line
    t_inv.toggle_whitelist();
    assert!(pick_transport_job(Faction::Blue, Vec2::ZERO, &t_inv, &bldgs, &[], &[]).is_none());
    assert!(
        pick_line_transport_job(
            Faction::Blue,
            Vec2::new(g * 1.5, 0.0),
            &t_inv,
            line,
            &snap,
            &cfg
        )
        .is_none()
    );

    // 3. Whitelist ON with only BatteryPack selected: skips Metal and picks up ONLY BatteryPack
    t_inv.toggle_whitelist_item(ResourceKind::BatteryPack);
    let auto_job = pick_transport_job(Faction::Blue, Vec2::ZERO, &t_inv, &bldgs, &[], &[]);
    assert!(
        matches!(
            auto_job,
            Some(WorkerBehavior::TransportPickup {
                resource: ResourceKind::BatteryPack,
                ..
            })
        ),
        "Autonomous transport whitelisted for BatteryPack should pick BatteryPack, got {:?}",
        auto_job
    );
    let line_job = pick_line_transport_job(
        Faction::Blue,
        Vec2::new(g * 1.5, 0.0),
        &t_inv,
        line,
        &snap,
        &cfg,
    );
    assert!(
        matches!(
            line_job,
            Some(WorkerBehavior::TransportPickup {
                resource: ResourceKind::BatteryPack,
                ..
            })
        ),
        "Line transport whitelisted for BatteryPack should pick BatteryPack, got {:?}",
        line_job
    );

    // 4. Even when Metal is NOT whitelisted, already-carried Metal is still delivered so cargo isn't trapped
    t_inv.add_unfiltered(ResourceKind::Metal, 10.0);
    let deliver_auto = pick_transport_job(Faction::Blue, Vec2::ZERO, &t_inv, &bldgs, &[], &[]);
    assert!(matches!(
        deliver_auto,
        Some(WorkerBehavior::TransportDeliver {
            resource: ResourceKind::Metal,
            ..
        })
    ));
    let deliver_line = pick_line_transport_job(
        Faction::Blue,
        Vec2::new(g * 1.5, 0.0),
        &t_inv,
        line,
        &snap,
        &cfg,
    );
    assert!(matches!(
        deliver_line,
        Some(WorkerBehavior::TransportDeliver {
            resource: ResourceKind::Metal,
            ..
        })
    ));
}

#[test]
fn per_resource_directional_service_masks_block_only_covered_flows() {
    use crate::logistics::lines::{apply_transporter_service_masks, build_transport_line_snaps};
    use crate::logistics::transport::pick_worker_transport_job;

    let cfg = GameConfig::load_from_disk();
    let g = cfg.map.build_grid_size;

    // Upstream Smelter -> Downstream Warehouse on line 1 (assigned Transport allows Metal only)
    let mut smelter_on_line = mk_bldg(501, BuildingKind::Smelter, 30.0, 60.0, false);
    smelter_on_line.pos = Vec2::new(0.0, 0.0);
    smelter_on_line.half_extents = Vec2::splat(g);

    let mut wh_on_line = mk_bldg(502, BuildingKind::Warehouse, 0.0, 200.0, false);
    wh_on_line.pos = Vec2::new(g * 4.0, 0.0);
    wh_on_line.half_extents = Vec2::splat(g);

    // Off-line Smelter with Metal & off-line RecyclingPlant with CopperWire
    let mut offline_smelter = mk_bldg(503, BuildingKind::Smelter, 30.0, 60.0, false);
    offline_smelter.pos = Vec2::new(g * 4.0, g * 5.0);
    offline_smelter.half_extents = Vec2::splat(g);

    let mut offline_rp = mk_bldg(504, BuildingKind::RecyclingPlant, 0.0, 60.0, false);
    offline_rp.pos = Vec2::new(g * 8.0, g * 5.0);
    offline_rp.half_extents = Vec2::splat(g);
    offline_rp.amounts[ResourceKind::CopperWire.index()] = 20.0;

    let mut bldgs = vec![smelter_on_line, wh_on_line, offline_smelter, offline_rp];
    let mut hubs = Vec::new();
    let tiles = vec![
        (Faction::Blue, 1u64, 0usize, Vec2::new(g * 1.5, 0.0), 1.0),
        (Faction::Blue, 1u64, 1usize, Vec2::new(g * 2.5, 0.0), 1.0),
    ];
    let lines = build_transport_line_snaps(&tiles, &bldgs, &hubs, &[], &cfg);
    apply_transporter_service_masks(
        &lines,
        &[(
            Faction::Blue,
            1u64,
            Vec2::new(g * 1.5, 0.0),
            ResourceMask::ALL,
        )],
        &mut bldgs,
        &mut hubs,
        &[],
        &cfg,
    );

    // smelter_on_line: Metal is outbound-serviced; inbound is empty (Workers can still feed Ore)
    assert!(
        bldgs[0]
            .transporter_serviced_out
            .contains(ResourceKind::Metal)
    );
    assert!(!bldgs[0].transporter_serviced_in.contains(ResourceKind::Ore));

    // wh_on_line: Metal is inbound-serviced (from smelter_on_line), CopperWire is NOT inbound-serviced,
    // and outbound is completely empty (nothing downstream of wh_on_line).
    assert!(
        bldgs[1]
            .transporter_serviced_in
            .contains(ResourceKind::Metal)
    );
    assert!(
        !bldgs[1]
            .transporter_serviced_in
            .contains(ResourceKind::CopperWire)
    );
    assert_eq!(bldgs[1].transporter_serviced_out, ResourceMask::EMPTY);

    // Worker dispatch:
    // - Should NOT unload Metal from offline_smelter into wh_on_line (Metal is inbound-serviced on wh_on_line),
    // - SHOULD unload CopperWire from offline_rp into wh_on_line (CopperWire is NOT inbound-serviced on wh_on_line)!
    let worker_inv = Inventory::new(20.0);
    let job = pick_worker_transport_job(
        Faction::Blue,
        Vec2::ZERO,
        &worker_inv,
        &bldgs,
        &hubs,
        &[],
        true,
    );
    assert!(
        matches!(
            job,
            Some(WorkerBehavior::TransportPickup {
                source,
                dest,
                resource: ResourceKind::CopperWire,
                ..
            }) if source == bldgs[3].entity && dest == bldgs[1].entity
        ),
        "Worker should skip Metal delivery to inbound-serviced Warehouse and deliver unserviced CopperWire instead, got {:?}",
        job
    );
}

#[test]
fn supply_drone_rotates_across_specialized_ammo_depots_for_balanced_load() {
    let mut inv = Inventory::new_with_dedicated(120.0, &[(ResourceKind::BatteryPack, 12.0)]);
    inv.set_allowed_slice(&ResourceKind::ACTIVE_SUPPLY_TYPES);
    assert_eq!(inv.add(ResourceKind::BatteryPack, 12.0), 12.0);
    // Already loaded 1/3 share (40) of LightAmmo from nearest depot
    assert_eq!(inv.add(ResourceKind::LightAmmo, 40.0), 40.0);

    let mut d_light = mk_bldg(401, BuildingKind::AmmoDepot, 0.0, 0.0, false);
    d_light.pos = Vec2::new(20.0, 0.0);
    d_light.accepts_mask = ResourceMask::from_kind(ResourceKind::LightAmmo);
    *d_light.amount_mut(ResourceKind::LightAmmo) = 400.0;

    let mut d_shell = mk_bldg(402, BuildingKind::AmmoDepot, 0.0, 0.0, false);
    d_shell.pos = Vec2::new(80.0, 0.0);
    d_shell.accepts_mask = ResourceMask::from_kind(ResourceKind::LightShell);
    *d_shell.amount_mut(ResourceKind::LightShell) = 400.0;

    let mut d_exp = mk_bldg(403, BuildingKind::AmmoDepot, 0.0, 0.0, false);
    d_exp.pos = Vec2::new(140.0, 0.0);
    d_exp.accepts_mask = ResourceMask::from_kind(ResourceKind::ExplodingShell);
    *d_exp.amount_mut(ResourceKind::ExplodingShell) = 400.0;

    let territory = TerritoryState::new(&GameConfig::load_from_disk());
    let mut claimed = HashSet::new();
    let job = pick_supply_job(
        Faction::Blue,
        Vec2::ZERO,
        &inv,
        &[d_light.clone(), d_shell.clone(), d_exp.clone()],
        &[],
        &[],
        &territory,
        None,
        None,
        &mut claimed,
    );
    assert!(
        matches!(job, Some(WorkerBehavior::RefillingSupply(e)) if e == d_shell.entity),
        "With 40/40 LightAmmo already loaded, Supply Drone must pick the LightShell depot next instead of looping on LightAmmo, got {:?}",
        job
    );

    // Once LightShell is also at 40, must pick ExplodingShell depot next
    assert_eq!(inv.add(ResourceKind::LightShell, 40.0), 40.0);
    let job2 = pick_supply_job(
        Faction::Blue,
        Vec2::ZERO,
        &inv,
        &[d_light, d_shell, d_exp.clone()],
        &[],
        &[],
        &territory,
        None,
        None,
        &mut claimed,
    );
    assert!(
        matches!(job2, Some(WorkerBehavior::RefillingSupply(e)) if e == d_exp.entity),
        "With LightAmmo & LightShell at 40 each, Supply Drone must pick ExplodingShell depot next, got {:?}",
        job2
    );
}

#[test]
fn supply_drone_finishes_sweeping_active_battle_group_before_refilling() {
    let mut inv = Inventory::new_with_dedicated(120.0, &[(ResourceKind::BatteryPack, 12.0)]);
    inv.set_allowed_slice(&ResourceKind::ACTIVE_SUPPLY_TYPES);
    // Partially loaded Supply Drone (39 LightAmmo, 0 LightShell, 40 ExplodingShell -> 41 free space)
    assert_eq!(inv.add(ResourceKind::LightAmmo, 39.0), 39.0);
    assert_eq!(inv.add(ResourceKind::ExplodingShell, 40.0), 40.0);

    let mut d_shell = mk_bldg(501, BuildingKind::AmmoDepot, 0.0, 0.0, false);
    d_shell.pos = Vec2::new(-800.0, 0.0);
    d_shell.accepts_mask = ResourceMask::from_kind(ResourceKind::LightShell);
    *d_shell.amount_mut(ResourceKind::LightShell) = 400.0;

    // Two Light Combat drones in BG 1 sitting at 34/36 (94.4% — above global 85% trigger,
    // but missing ammo while the Supply Drone is already servicing BG 1!).
    let mk_lcd = |id: u32, pos: Vec2, ammo: f32, bg: u32| UnitSnap {
        entity: Entity::from_raw_u32(id).unwrap(),
        faction: Faction::Blue,
        kind: DroneKind::LightCombat,
        pos,
        health_frac: 1.0,
        health_tier: DamageTier::Nominal,
        power_frac: 1.0,
        power_current: 90.0,
        power_max: 90.0,
        is_carried: false,
        is_moving: false,
        is_rail_snapped: false,
        is_airborne: false,
        marked_for_decommission: false,
        is_offline: false,
        over_cap_disabled: false,
        marked_removal_cargo: Vec::new(),
        ammo_kind: Some(ResourceKind::LightAmmo),
        ammo_frac: ammo / 36.0,
        ammo_current: ammo,
        ammo_max: 36.0,
        ready_to_deploy: true,
        battle_group: Some(bg),
        awaiting_apc_pickup: false,
    };
    let lcd_near = mk_lcd(502, Vec2::new(100.0, 40.0), 34.0, 1);
    let lcd_far = mk_lcd(503, Vec2::new(100.0, 180.0), 34.0, 1);
    let lcd_full = mk_lcd(504, Vec2::new(100.0, 0.0), 36.0, 1);

    let territory = TerritoryState::new(&GameConfig::load_from_disk());
    let mut claimed = HashSet::new();
    // Already servicing BG 1 -> MUST top off the nearest 34/36 LCD in BG 1 instead of refilling!
    let job = pick_supply_job(
        Faction::Blue,
        Vec2::new(80.0, 10.0),
        &inv,
        &[d_shell.clone()],
        &[],
        &[lcd_full.clone(), lcd_far.clone(), lcd_near.clone()],
        &territory,
        Some(1),
        Some(Vec2::new(100.0, 0.0)),
        &mut claimed,
    );
    assert!(
        matches!(job, Some(WorkerBehavior::ResupplyingUnit(e)) if e == lcd_near.entity),
        "While already servicing BG 1, Supply Drone must deliver remaining LightAmmo to 34/36 BG mates before refilling, got {:?}",
        job
    );

    // Once all BG 1 units are full, THEN it schedules RefillingSupply at the missing LightShell depot
    let mut lcd_near_full = lcd_near;
    lcd_near_full.ammo_current = 36.0;
    lcd_near_full.ammo_frac = 1.0;
    let mut lcd_far_full = lcd_far;
    lcd_far_full.ammo_current = 36.0;
    lcd_far_full.ammo_frac = 1.0;
    claimed.clear();
    let job_after = pick_supply_job(
        Faction::Blue,
        Vec2::new(80.0, 10.0),
        &inv,
        &[d_shell.clone()],
        &[],
        &[lcd_full, lcd_near_full, lcd_far_full],
        &territory,
        Some(1),
        Some(Vec2::new(100.0, 180.0)),
        &mut claimed,
    );
    assert!(
        matches!(job_after, Some(WorkerBehavior::RefillingSupply(e)) if e == d_shell.entity),
        "Once BG 1 is topped off, Supply Drone should return to refill missing LightShell, got {:?}",
        job_after
    );
}

#[test]
fn workers_and_support_drones_ignore_targets_in_enemy_territory_and_route_around_salient() {
    use crate::logistics::dispatch::pick_resource_pile_job;
    use crate::logistics::exec::{is_in_enemy_territory, move_toward};
    use crate::logistics::snapshot::PileSnap;
    use crate::nav::{NavGrid, NavPath};

    let cfg = GameConfig::load_from_disk();
    let mut fog = FogOfWar::new(&cfg);
    fog.debug_reveal_all = true;

    let mut territory = TerritoryState::new(&cfg);
    // Paint a Red-owned territory block in the middle: x in [100..=380], y in [-140..=140]
    let paint_red = |t: &mut TerritoryState, min: Vec2, max: Vec2| {
        for cy in 0..t.rows {
            for cx in 0..t.cols {
                let wx = -t.map_width * 0.5 + (cx as f32 + 0.5) * t.cell_size;
                let wy = -t.map_height * 0.5 + (cy as f32 + 0.5) * t.cell_size;
                if wx >= min.x && wx <= max.x && wy >= min.y && wy <= max.y {
                    t.owners[cy * t.cols + cx] = Some(Faction::Red);
                }
            }
        }
        t.sync_known_from_owners();
    };
    paint_red(
        &mut territory,
        Vec2::new(100.0, -140.0),
        Vec2::new(380.0, 140.0),
    );

    // 1. Loose Scrap pile inside Red territory must NOT be picked by Blue Workers/Harvesters
    let mut wh = mk_bldg(601, BuildingKind::Warehouse, 0.0, 200.0, false);
    wh.pos = Vec2::new(-100.0, 0.0);
    wh.accepts_mask = ResourceMask::ALL;
    let mut enemy_pile = PileSnap {
        entity: Entity::from_raw_u32(602).unwrap(),
        amounts: [0.0; ResourceKind::COUNT],
        pos: Vec2::new(240.0, 0.0),
        radius: 14.0,
        cell: (0, 0),
    };
    enemy_pile.amounts[ResourceKind::Scrap.index()] = 25.0;
    let empty_inv = Inventory::new(40.0);
    let pile_job = pick_resource_pile_job(
        Faction::Blue,
        Vec2::ZERO,
        &empty_inv,
        ResourceMask::ALL,
        std::slice::from_ref(&wh),
        &[],
        &[],
        std::slice::from_ref(&enemy_pile),
        &fog,
        &territory,
    );
    assert!(
        pile_job.is_none(),
        "Blue worker must ignore scrap pile inside Red territory, got {:?}",
        pile_job
    );

    // 2. Supply & Repair drones must NOT target friendly units sitting inside Red territory
    let unit_in_red = UnitSnap {
        entity: Entity::from_raw_u32(603).unwrap(),
        faction: Faction::Blue,
        kind: DroneKind::LightCombat,
        pos: Vec2::new(240.0, 0.0),
        health_frac: 0.65,
        health_tier: DamageTier::Minor,
        power_frac: 1.0,
        power_current: 90.0,
        power_max: 90.0,
        is_carried: false,
        is_moving: false,
        is_rail_snapped: false,
        is_airborne: false,
        marked_for_decommission: false,
        is_offline: false,
        over_cap_disabled: false,
        marked_removal_cargo: Vec::new(),
        ammo_kind: Some(ResourceKind::LightAmmo),
        ammo_frac: 0.25,
        ammo_current: 9.0,
        ammo_max: 36.0,
        ready_to_deploy: true,
        battle_group: Some(1),
        awaiting_apc_pickup: false,
    };
    let mut supply_inv = Inventory::new_with_dedicated(120.0, &[(ResourceKind::BatteryPack, 12.0)]);
    supply_inv.set_allowed_slice(&ResourceKind::ACTIVE_SUPPLY_TYPES);
    supply_inv.add(ResourceKind::LightAmmo, 40.0);
    supply_inv.add(ResourceKind::BatteryPack, 12.0);
    let mut claimed = HashSet::new();
    let sup_job = pick_supply_job(
        Faction::Blue,
        Vec2::ZERO,
        &supply_inv,
        &[],
        &[],
        std::slice::from_ref(&unit_in_red),
        &territory,
        Some(1),
        Some(Vec2::new(240.0, 0.0)),
        &mut claimed,
    );
    assert!(
        sup_job.is_none(),
        "Blue Supply Drone must ignore combat unit inside Red territory, got {:?}",
        sup_job
    );
    let mut repair_inv = Inventory::new(60.0);
    repair_inv.add(ResourceKind::Metal, 40.0);
    let rep_job = pick_repair_job(
        Faction::Blue,
        Vec2::ZERO,
        &repair_inv,
        &[],
        &[],
        std::slice::from_ref(&unit_in_red),
        &territory,
        &mut claimed,
    );
    assert!(
        rep_job.is_none(),
        "Blue Repair Drone must ignore damaged unit inside Red territory, got {:?}",
        rep_job
    );

    // 3. Pathfinding: moving from West of the Red salient (x=0, y=0) to a safe goal East of it
    //    (x=480, y=0) must route cleanly AROUND the Red salient without ever stepping inside Red!
    let mut nav = NavGrid::new(&cfg);
    nav.rebuild_from_shapes_and_water(&[], &[], &[]);
    let mut nav_path = NavPath::default();
    let mut pos = Vec2::new(0.0, 0.0);
    let goal = Vec2::new(480.0, 0.0);
    for _ in 0..240 {
        pos = move_toward(
            Faction::Blue,
            &territory,
            &nav,
            &mut nav_path,
            pos,
            goal,
            100.0,
            0.05,
            &cfg,
            11.0,
        );
        assert!(
            !is_in_enemy_territory(Faction::Blue, pos, &territory),
            "Worker/Support drone stepped into Red territory at {pos:?} while routing around salient!"
        );
        if pos.distance(goal) <= 20.0 {
            break;
        }
    }
    assert!(
        pos.distance(goal) <= 24.0,
        "Worker/Support drone should reach safe goal {goal:?} by routing around enemy salient (ended at {pos:?})"
    );
}
