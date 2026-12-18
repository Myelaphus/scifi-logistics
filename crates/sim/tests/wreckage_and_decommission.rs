mod common;

use bevy::prelude::*;
use sim::config::GameConfig;
use sim::core::SimRng;
use sim::fog::FogOfWar;
use sim::logistics::dispatch::is_enemy_salvage_safe;
use sim::logistics::snapshot::UnitSnap;
use sim::map::{roll_drone_wreckage, spawn_completed_building, spawn_drone};
use sim::nav::NavGrid;
use sim::territory::TerritoryState;
use sim::types::*;

fn step(app: &mut App, ticks: usize) {
    for _ in 0..ticks {
        app.update();
    }
}

fn clear_non_hub_entities(app: &mut App) {
    let to_despawn: Vec<Entity> = app
        .world_mut()
        .query_filtered::<Entity, (
            Or<(
                With<Drone>,
                With<Building>,
                With<ConstructionSite>,
                With<ResourcePile>,
            )>,
            Without<HubState>,
        )>()
        .iter(app.world())
        .collect();
    for e in to_despawn {
        app.world_mut().entity_mut(e).despawn();
    }
    app.world_mut().resource_mut::<FogOfWar>().debug_reveal_all = true;
}

#[test]
fn destroyed_drones_and_buildings_spawn_wreckage_scrap_piles_gathered_by_workers_and_harvesters() {
    let mut app = common::build_sim_app();
    app.update();
    clear_non_hub_entities(&mut app);

    let cfg = app.world().resource::<GameConfig>().clone();
    let grid = cfg.map.build_grid_size;

    // 1. Verify wreckage RNG rolls: guaranteed Metal every roll, low-probability BatteryPack
    let mut rng = SimRng::from_seed(777);
    let mut bat_hits = 0usize;
    let trials = 200;
    for _ in 0..trials {
        let rolled = roll_drone_wreckage(DroneKind::LightCombat, None, None, &cfg, &mut rng.rng);
        assert!(
            rolled[ResourceKind::Metal.index()] >= 1.0,
            "Destroyed LightCombat wreckage must always contain Metal"
        );
        if rolled[ResourceKind::BatteryPack.index()] >= 1.0 {
            bat_hits += 1;
        }
    }
    assert!(
        bat_hits > 10 && bat_hits < 95,
        "LightCombat battery pack wreckage chance should be probabilistic and low (got {bat_hits}/{trials})"
    );

    // 2. Destroy a friendly LightCombat drone, an enemy HeavyCombat drone, and an enemy Factory
    let p_drone = Vec2::new(-14.0 * grid, -8.0 * grid);
    let p_enemy_drone = Vec2::new(-10.0 * grid, -8.0 * grid);
    let p_enemy_bldg = Vec2::new(-12.0 * grid, -4.0 * grid);
    let wh_pos = Vec2::new(-14.0 * grid, -12.0 * grid);

    let (wh, d_friendly, d_enemy, b_enemy) = {
        let mut commands = app.world_mut().commands();
        let wh = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            wh_pos,
        );
        let d_friendly = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            p_drone,
        );
        let d_enemy = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Red,
            DroneKind::HeavyCombat,
            p_enemy_drone,
        );
        let b_enemy = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Red,
            BuildingKind::Factory,
            p_enemy_bldg,
        );
        (wh, d_friendly, d_enemy, b_enemy)
    };
    app.world_mut().flush();

    // Give destroyed entities some loaded ammo / inventory and set HP = 0
    app.world_mut()
        .get_mut::<CombatUnit>(d_friendly)
        .unwrap()
        .ammo = 12.0;
    app.world_mut()
        .get_mut::<Health>(d_friendly)
        .unwrap()
        .current = 0.0;
    app.world_mut().get_mut::<Health>(d_enemy).unwrap().current = 0.0;
    app.world_mut()
        .get_mut::<Inventory>(b_enemy)
        .unwrap()
        .add_unfiltered(ResourceKind::CopperWire, 14.0);
    app.world_mut().get_mut::<Health>(b_enemy).unwrap().current = 0.0;

    step(&mut app, 3);

    // Verify all 3 spawned wreckage scrap piles containing Metal
    let wreckage_piles: Vec<(Vec2, f32, bool)> = app
        .world_mut()
        .query::<(&Transform, &ResourcePile)>()
        .iter(app.world())
        .map(|(tf, p)| {
            (
                tf.translation.truncate(),
                p.amount_of(ResourceKind::Metal),
                p.is_wreckage,
            )
        })
        .collect();
    assert_eq!(
        wreckage_piles.len(),
        3,
        "Destroyed friendly drone, enemy drone, and enemy building must each spawn a wreckage scrap pile"
    );
    for (pos, metal, is_wreckage) in &wreckage_piles {
        assert!(
            *is_wreckage,
            "Spawned pile at {pos:?} must be marked is_wreckage"
        );
        assert!(
            *metal >= 1.0,
            "Wreckage pile at {pos:?} must contain guaranteed Metal (got {metal:.1})"
        );
    }

    // 3. Verify both a Harvester and a Worker gather wreckage resources into the Warehouse
    let (_worker, _harvester) = {
        let mut commands = app.world_mut().commands();
        let w = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            wh_pos + Vec2::new(-grid, grid),
        );
        commands.entity(w).insert(WorkerFocus {
            transport: true,
            ..Default::default()
        });
        let h = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Harvester,
            wh_pos + Vec2::new(grid, grid),
        );
        (w, h)
    };
    app.world_mut().flush();

    step(&mut app, 260);

    let wh_metal = app
        .world()
        .entity(wh)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Metal);
    let remaining_piles = app
        .world_mut()
        .query::<&ResourcePile>()
        .iter(app.world())
        .count();
    assert!(
        wh_metal >= 15.0,
        "Workers and Harvesters should gather wreckage Metal into Warehouse (got {wh_metal:.1})"
    );
    assert!(
        remaining_piles < 3,
        "Wreckage piles should be consumed by gathering drones (remaining={remaining_piles})"
    );
}

#[test]
fn recycling_plant_6x2_decommission_bay_self_drive_queuing_and_worker_speed_scaling() {
    let mut app = common::build_sim_app();
    app.update();
    clear_non_hub_entities(&mut app);

    let cfg = app.world().resource::<GameConfig>().clone();
    let grid = cfg.map.build_grid_size;

    // 1. Verify 6x2 RecyclingPlant footprint & partial passability (left 2x2 solid, middle 2x2 sorting + right 2x2 decomm bay passable)
    assert_eq!(cfg.buildings.recycling_plant.grid_w, 6);
    assert_eq!(cfg.buildings.recycling_plant.grid_h, 2);

    let rp_pos = Vec2::new(-12.0 * grid, -8.0 * grid);
    common::clear_procedural_terrain_near(&mut app, rp_pos, 520.0);
    let rp = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::RecyclingPlant,
            rp_pos,
        )
    };
    app.world_mut().flush();
    step(&mut app, 2);

    let (solid_c, _) = BuildingKind::recycling_solid_box(rp_pos, &cfg);
    let slots = BuildingKind::recycling_work_slots(rp_pos, &cfg);
    let (bay_c, _) = BuildingKind::recycling_decommission_bay(rp_pos, &cfg);
    {
        let nav = app.world().resource::<NavGrid>();
        assert!(
            nav.exact_clearance(solid_c) <= 0.0,
            "Left 2x2 structure of RecyclingPlant must be impassable"
        );
        for &sp in &slots {
            assert!(
                nav.exact_clearance(sp) > 0.0,
                "Middle 2x2 sorting tile {sp:?} must be passable"
            );
        }
        assert!(
            nav.exact_clearance(bay_c) > 0.0,
            "Right 2x2 decommissioning bay {bay_c:?} must be passable"
        );
    }

    // 2. Spawn 2 healthy friendly drones marked for decommissioning, with NO workers present yet:
    //    First enters bay, second waits/joins; neither gets converted until a worker arrives!
    let (d1, d2) = {
        let mut commands = app.world_mut().commands();
        let d1 = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            bay_c + Vec2::new(grid * 2.5, 0.0),
        );
        commands.entity(d1).insert(MarkedForDecommission);
        let d2 = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            bay_c + Vec2::new(grid * 4.5, grid),
        );
        commands.entity(d2).insert(MarkedForDecommission);
        (d1, d2)
    };
    app.world_mut().flush();
    app.world_mut().get_mut::<CombatUnit>(d1).unwrap().ammo = 15.0;
    app.world_mut()
        .get_mut::<Inventory>(d2)
        .unwrap()
        .add_unfiltered(ResourceKind::CopperWire, 9.0);

    step(&mut app, 45);
    assert!(
        app.world()
            .entity(rp)
            .get::<RecyclingPlantState>()
            .unwrap()
            .decommission_job
            .is_none(),
        "Decommissioning must NOT begin while 0 Workers/Harvesters are present at the RecyclingPlant"
    );
    let d1_dist = app
        .world()
        .entity(d1)
        .get::<Transform>()
        .unwrap()
        .translation
        .truncate()
        .distance(bay_c);
    assert!(
        d1_dist <= grid * 1.2,
        "Healthy marked drone should drive itself into the decommissioning bay (dist={d1_dist:.1})"
    );

    // 3. Add 1 Worker at the plant: d1 converts into a visual-only DecommissionJob while d2 queues outside
    let sorter1 = {
        let mut commands = app.world_mut().commands();
        let s = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            slots[0],
        );
        commands.entity(s).insert(RecyclingAssignment { plant: rp });
        s
    };
    app.world_mut().flush();

    step(&mut app, 4);
    let job_active = app
        .world()
        .entity(rp)
        .get::<RecyclingPlantState>()
        .unwrap()
        .decommission_job;
    assert!(
        job_active.is_some(),
        "Once a Worker is present in the plant, marked drone in bay must convert into a visual DecommissionJob"
    );
    assert!(
        app.world().get_entity(d1).is_err(),
        "Converted drone entity must be despawned when converted into the bay scrap pile"
    );
    assert!(
        app.world().get_entity(d2).is_ok(),
        "Second marked drone must remain queued while bay is occupied"
    );

    // Measure progress rate with 1 Worker vs 1 Worker + 2 Harvesters
    let p_before_1w = app
        .world()
        .entity(rp)
        .get::<RecyclingPlantState>()
        .unwrap()
        .decommission_job
        .unwrap()
        .progress;
    step(&mut app, 10);
    let p_after_1w = app
        .world()
        .entity(rp)
        .get::<RecyclingPlantState>()
        .unwrap()
        .decommission_job
        .unwrap()
        .progress;
    let delta_1w = p_after_1w - p_before_1w;
    assert!(
        delta_1w > 0.05,
        "1 Worker should advance decommission progress"
    );

    let (_h1, _h2) = {
        let mut commands = app.world_mut().commands();
        let h1 = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Harvester,
            slots[1],
        );
        commands
            .entity(h1)
            .insert(RecyclingAssignment { plant: rp });
        let h2 = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Harvester,
            slots[2],
        );
        commands
            .entity(h2)
            .insert(RecyclingAssignment { plant: rp });
        (h1, h2)
    };
    app.world_mut().flush();
    step(&mut app, 2);
    let p_before_3 = app
        .world()
        .entity(rp)
        .get::<RecyclingPlantState>()
        .unwrap()
        .decommission_job
        .unwrap()
        .progress;
    step(&mut app, 10);
    let p_after_3 = app
        .world()
        .entity(rp)
        .get::<RecyclingPlantState>()
        .unwrap()
        .decommission_job
        .map(|j| j.progress)
        .unwrap_or(999.0);
    assert!(
        (p_after_3 - p_before_3) > delta_1w * 2.5,
        "Additional Harvesters must significantly speed up decommissioning (1w={delta_1w:.2}, 3={:.2})",
        p_after_3 - p_before_3
    );

    // Keep sorter powered and let BOTH d1 and queued d2 finish dismantling!
    for _ in 0..260 {
        if let Some(mut p) = app.world_mut().get_mut::<Power>(sorter1) {
            p.current = p.max;
        }
        app.update();
    }

    assert!(
        app.world().get_entity(d2).is_err(),
        "Queued second drone must enter the bay after the first finishes and be dismantled"
    );
    assert!(
        app.world()
            .entity(rp)
            .get::<RecyclingPlantState>()
            .unwrap()
            .decommission_job
            .is_none(),
        "Bay must clear to Ready once all queued drones finish decommissioning"
    );
    let rp_inv = app.world().entity(rp).get::<Inventory>().unwrap();
    assert!(
        rp_inv.amount(ResourceKind::Metal) >= 20.0,
        "RecyclingPlant should receive recovered build Metal from both drones (got {:.1})",
        rp_inv.amount(ResourceKind::Metal)
    );
    assert!(
        (rp_inv.amount(ResourceKind::LightAmmo) - 15.0).abs() < 0.1,
        "RecyclingPlant must recover 100% of d1's loaded LightAmmo (got {:.1})",
        rp_inv.amount(ResourceKind::LightAmmo)
    );
    assert!(
        (rp_inv.amount(ResourceKind::CopperWire) - 9.0).abs() < 0.1,
        "RecyclingPlant must recover 100% of d2's carried CopperWire (got {:.1})",
        rp_inv.amount(ResourceKind::CopperWire)
    );
}

#[test]
fn hauler_delivers_immobile_marked_drone_and_salvages_safe_enemy_below_friendly_rescue_priority() {
    let mut app = common::build_sim_app();
    app.update();
    clear_non_hub_entities(&mut app);

    let cfg = app.world().resource::<GameConfig>().clone();
    let grid = cfg.map.build_grid_size;

    // 1. Unit-check frontline safety helper: active enemy combat unit or enemy territory blocks salvage
    let safe_pos = Vec2::new(-10.0 * grid, -8.0 * grid);
    let mut territory = TerritoryState::new(&cfg);
    assert!(
        is_enemy_salvage_safe(Faction::Blue, safe_pos, &[], &territory, &cfg),
        "Isolated position away from enemy units and territory should be safe"
    );
    let active_enemy_snap = UnitSnap {
        entity: Entity::from_raw_u32(701).unwrap(),
        faction: Faction::Red,
        kind: DroneKind::LightCombat,
        pos: safe_pos + Vec2::new(150.0, 0.0),
        health_frac: 1.0,
        health_tier: DamageTier::Nominal,
        power_frac: 1.0,
        power_current: 100.0,
        power_max: 100.0,
        is_carried: false,
        is_moving: false,
        is_rail_snapped: false,
        is_airborne: false,
        marked_for_decommission: false,
        is_offline: false,
        over_cap_disabled: false,
        marked_removal_cargo: Vec::new(),
        ammo_kind: Some(ResourceKind::LightAmmo),
        ammo_frac: 1.0,
        ammo_current: 36.0,
        ammo_max: 36.0,
        ready_to_deploy: true,
        battle_group: None,
        awaiting_apc_pickup: false,
    };
    assert!(
        !is_enemy_salvage_safe(
            Faction::Blue,
            safe_pos,
            std::slice::from_ref(&active_enemy_snap),
            &territory,
            &cfg
        ),
        "Salvage must be avoided when an active enemy combat drone is nearby"
    );
    territory.red_border_segments.push((
        safe_pos + Vec2::new(60.0, -30.0),
        safe_pos + Vec2::new(60.0, 30.0),
    ));
    assert!(
        !is_enemy_salvage_safe(Faction::Blue, safe_pos, &[], &territory, &cfg),
        "Salvage must be avoided when disabled enemy drone is near the enemy frontline border"
    );

    // Clear enemy territory/borders in world for clean end-to-end Hauler test
    app.world_mut()
        .resource_mut::<TerritoryState>()
        .rebuild(&cfg);

    // 2. End-to-end priority & Hauler execution test
    let rp_pos = Vec2::new(-16.0 * grid, -10.0 * grid);
    common::clear_procedural_terrain_near(&mut app, rp_pos + Vec2::new(160.0, 120.0), 640.0);
    let repair_pos = Vec2::new(-16.0 * grid, -4.0 * grid);
    let hauler_pos = Vec2::new(-10.0 * grid, -7.0 * grid);
    let friendly_disabled_pos = Vec2::new(-7.0 * grid, -4.0 * grid);
    let enemy_disabled_pos = Vec2::new(-9.0 * grid, -10.0 * grid); // closer to Hauler than friendly!
    let slots = BuildingKind::recycling_work_slots(rp_pos, &cfg);

    let (rp, _repair_st, hauler, friendly_dis, enemy_dis, sorter) = {
        let mut commands = app.world_mut().commands();
        let rp = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::RecyclingPlant,
            rp_pos,
        );
        let repair_st = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::RepairStation,
            repair_pos,
        );
        let hauler = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Hauler,
            hauler_pos,
        );
        let friendly_dis = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            friendly_disabled_pos,
        );
        let enemy_dis = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Red,
            DroneKind::HeavyCombat,
            enemy_disabled_pos,
        );
        let sorter = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Harvester,
            slots[0],
        );
        commands
            .entity(sorter)
            .insert(RecyclingAssignment { plant: rp });
        (rp, repair_st, hauler, friendly_dis, enemy_dis, sorter)
    };
    app.world_mut().flush();

    // Disable both friendly and enemy drones (HP = 5 -> DamageTier::Heavy)
    app.world_mut()
        .get_mut::<Health>(friendly_dis)
        .unwrap()
        .current = 5.0;
    app.world_mut()
        .get_mut::<Health>(enemy_dis)
        .unwrap()
        .current = 5.0;
    app.world_mut()
        .get_mut::<CombatUnit>(enemy_dis)
        .unwrap()
        .ammo = 10.0;

    // On the first dispatch tick, Hauler MUST pick friendly_dis over closer enemy_dis!
    step(&mut app, 2);
    let hauler_task = app
        .world()
        .entity(hauler)
        .get::<WorkerTask>()
        .unwrap()
        .state
        .clone();
    assert!(
        matches!(hauler_task, WorkerBehavior::FetchingDisabledUnit(e) if e == friendly_dis),
        "Hauler must prioritize rescuing friendly disabled drone over salvaging closer enemy drone (got {hauler_task:?})"
    );

    // Let Hauler finish rescuing friendly_dis, then salvage safe enemy_dis into RecyclingPlant bay,
    // and let the Harvester dismantle it!
    for _ in 0..580 {
        if let Some(mut f) = app.world_mut().get_mut::<Fuel>(hauler) {
            f.current = f.max;
        }
        if let Some(mut p) = app.world_mut().get_mut::<Power>(sorter) {
            p.current = p.max;
        }
        app.update();
    }

    assert!(
        app.world().get_entity(enemy_dis).is_err(),
        "Hauler should deliver safe disabled enemy drone to RecyclingPlant bay for dismantling"
    );
    let rp_inv = app.world().entity(rp).get::<Inventory>().unwrap();
    let enemy_metal = rp_inv.amount(ResourceKind::Metal);
    let enemy_expected_max = cfg.drones.heavy_combat.metal_cost
        * cfg.buildings.recycling_plant.decommission_healthy_recovery;
    assert!(
        enemy_metal >= 1.0 && enemy_metal < enemy_expected_max,
        "Dismantled enemy HeavyCombat should recover lower Metal fraction ({enemy_metal:.1}) than healthy decommission (< {enemy_expected_max:.1})"
    );
    assert!(
        (rp_inv.amount(ResourceKind::LightShell) - 10.0).abs() < 0.1,
        "Dismantled enemy HeavyCombat must add 100% of its carried ammo (got {:.1})",
        rp_inv.amount(ResourceKind::LightShell)
    );

    // 3. Verify Hauler also delivers an immobile (disabled) friendly drone marked for decommission to RecyclingPlant
    let immobile_friendly = {
        let mut commands = app.world_mut().commands();
        let d = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            enemy_disabled_pos,
        );
        commands.entity(d).insert(MarkedForDecommission);
        d
    };
    app.world_mut().flush();
    app.world_mut()
        .get_mut::<Health>(immobile_friendly)
        .unwrap()
        .current = 5.0;

    for _ in 0..320 {
        if let Some(mut f) = app.world_mut().get_mut::<Fuel>(hauler) {
            f.current = f.max;
        }
        if let Some(mut p) = app.world_mut().get_mut::<Power>(sorter) {
            p.current = p.max;
        }
        app.update();
    }

    assert!(
        app.world().get_entity(immobile_friendly).is_err(),
        "Hauler must haul immobile friendly drone marked for decommission to RecyclingPlant bay for dismantling"
    );
}

#[test]
fn clustered_wreckage_scrap_piles_merge_at_threshold_preserving_inventories_and_worker_targets() {
    use sim::map::spawn_wreckage_pile;

    let mut app = common::build_sim_app();
    app.update();
    clear_non_hub_entities(&mut app);

    let cfg = app.world().resource::<GameConfig>().clone();
    assert_eq!(cfg.health.wreckage_merge_threshold, 3);
    let anchor_pos = Vec2::new(120.0, -80.0);
    let distant_pos = anchor_pos + Vec2::new(cfg.health.wreckage_merge_radius * 3.0, 0.0);

    let make_amounts = |metal: f32, bat: f32, plates: f32| {
        let mut a = [0.0f32; ResourceKind::COUNT];
        a[ResourceKind::Metal.index()] = metal;
        a[ResourceKind::BatteryPack.index()] = bat;
        a[ResourceKind::ArmorPlate.index()] = plates;
        a
    };

    // 1. Two nearby wreckage piles (below threshold 3) remain separate
    let (p1, p2, p_far) = {
        let mut commands = app.world_mut().commands();
        let e1 = spawn_wreckage_pile(
            &mut commands,
            &cfg,
            anchor_pos,
            make_amounts(10.0, 1.0, 0.0),
        )
        .unwrap();
        let e2 = spawn_wreckage_pile(
            &mut commands,
            &cfg,
            anchor_pos + Vec2::new(14.0, -8.0),
            make_amounts(12.0, 0.0, 2.0),
        )
        .unwrap();
        let ef = spawn_wreckage_pile(
            &mut commands,
            &cfg,
            distant_pos,
            make_amounts(9.0, 0.0, 0.0),
        )
        .unwrap();
        (e1, e2, ef)
    };
    app.world_mut().flush();
    step(&mut app, 2);

    let count_before = app
        .world_mut()
        .query::<&ResourcePile>()
        .iter(app.world())
        .count();
    assert_eq!(
        count_before, 3,
        "2 nearby piles (< threshold 3) + 1 distant pile must not merge yet"
    );

    // Point a worker at `p2` (which will be absorbed when `p3` pushes the cluster to 3)
    let worker = {
        let mut commands = app.world_mut().commands();
        let w = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            anchor_pos + Vec2::new(-180.0, 0.0),
        );
        commands.entity(w).insert(WorkerTask {
            state: WorkerBehavior::TransportPickup {
                source: p2,
                dest: p_far,
                resource: ResourceKind::Metal,
                amount: 10.0,
            },
            ..Default::default()
        });
        w
    };

    // 2. Spawning a 3rd nearby pile reaches threshold -> merges all 3 into `p1`
    let p3 = {
        let mut commands = app.world_mut().commands();
        spawn_wreckage_pile(
            &mut commands,
            &cfg,
            anchor_pos + Vec2::new(-10.0, 12.0),
            make_amounts(8.0, 1.0, 1.0),
        )
        .unwrap()
    };
    app.world_mut().flush();
    step(&mut app, 2);

    assert!(
        app.world().get_entity(p1).is_ok(),
        "Anchor pile p1 must survive"
    );
    assert!(
        app.world().get_entity(p2).is_err(),
        "Victim pile p2 must despawn"
    );
    assert!(
        app.world().get_entity(p3).is_err(),
        "Victim pile p3 must despawn"
    );
    assert!(
        app.world().get_entity(p_far).is_ok(),
        "Distant pile outside merge radius must remain separate"
    );

    let merged = *app.world().entity(p1).get::<ResourcePile>().unwrap();
    assert_eq!(merged.merged_count, 3);
    assert!((merged.amount_of(ResourceKind::Metal) - 30.0).abs() < 0.05);
    assert!((merged.amount_of(ResourceKind::BatteryPack) - 2.0).abs() < 0.05);
    assert!((merged.amount_of(ResourceKind::ArmorPlate) - 3.0).abs() < 0.05);
    let base_r = cfg.map.build_grid_size * 0.36;
    assert!(
        app.world().entity(p1).get::<BodyRadius>().unwrap().0 > base_r,
        "Merged scrap pile radius should scale up gently"
    );

    // Worker targeting absorbed `p2` must be seamlessly redirected to surviving `p1`
    match app
        .world()
        .entity(worker)
        .get::<WorkerTask>()
        .unwrap()
        .state
    {
        WorkerBehavior::TransportPickup { source, .. } => {
            assert_eq!(
                source, p1,
                "In-flight worker targeting absorbed pile p2 must redirect to surviving pile p1"
            );
        }
        ref other => panic!("Expected redirected TransportPickup, got {other:?}"),
    }

    // 3. A 4th nearby pile immediately merges into the already-consolidated pile `p1`
    let p4 = {
        let mut commands = app.world_mut().commands();
        spawn_wreckage_pile(
            &mut commands,
            &cfg,
            anchor_pos + Vec2::new(6.0, 6.0),
            make_amounts(5.0, 0.0, 0.0),
        )
        .unwrap()
    };
    app.world_mut().flush();
    step(&mut app, 2);

    assert!(
        app.world().get_entity(p4).is_err(),
        "4th nearby pile should merge into existing consolidated pile"
    );
    let merged4 = *app.world().entity(p1).get::<ResourcePile>().unwrap();
    assert_eq!(merged4.merged_count, 4);
    assert!((merged4.amount_of(ResourceKind::Metal) - 35.0).abs() < 0.05);
}
