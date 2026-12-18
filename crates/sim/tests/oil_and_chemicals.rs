mod common;

use std::collections::HashMap;

use bevy::prelude::*;
use sim::config::GameConfig;
use sim::map::{
    build_grid_to_world, spawn_completed_building, spawn_completed_pipe, spawn_completed_pumpjack,
    spawn_completed_water_pump, spawn_drone, spawn_oil_field,
};
use sim::types::*;
use sim::water::spawn_water_body;

fn step(app: &mut App, ticks: usize) {
    for _ in 0..ticks {
        app.update();
    }
}

#[test]
fn oil_wells_spawn_in_non_contiguous_clusters_sharing_reservoirs() {
    let mut app = common::build_sim_app();
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let start_x = sim::map::effective_start_x_offset(&cfg);
    let blue_start = Vec2::new(-start_x, 0.0);
    let red_start = Vec2::new(start_x, 0.0);
    let mut clusters: HashMap<u32, Vec<(i32, i32)>> = HashMap::new();
    for (tf, well) in app
        .world_mut()
        .query::<(&Transform, &OilWell)>()
        .iter(app.world())
    {
        let wpos = tf.translation.truncate();
        assert!(
            wpos.distance(blue_start) >= cfg.map.oil_min_start_dist - 0.5
                && wpos.distance(red_start) >= cfg.map.oil_min_start_dist - 0.5,
            "Every OilWell ({wpos:?}) must be at least oil_min_start_dist ({}) from both player starts",
            cfg.map.oil_min_start_dist
        );
        clusters
            .entry(well.reservoir_id)
            .or_default()
            .push(well.cell);
    }

    assert!(
        !clusters.is_empty(),
        "Match map must spawn oil well clusters"
    );

    let reservoirs = app.world().resource::<OilReservoirs>();
    for (&res_id, cells) in &clusters {
        assert!(
            cells.len() >= cfg.map.oil_wells_per_patch_min,
            "Oil cluster #{res_id} should have at least {} wells, got {}",
            cfg.map.oil_wells_per_patch_min,
            cells.len()
        );
        let res = reservoirs
            .get(res_id)
            .expect("Every OilWell cluster must have a registered shared OilReservoir");
        assert_eq!(res.well_count, cells.len());
        assert!(res.remaining > 0.0);

        // Verify wells in the cluster are NOT visually contiguous (Chebyshev distance >= 2)
        // yet remain clustered near each other.
        for i in 0..cells.len() {
            for j in (i + 1)..cells.len() {
                let cheb = (cells[i].0 - cells[j].0)
                    .abs()
                    .max((cells[i].1 - cells[j].1).abs());
                assert!(
                    cheb >= 2,
                    "Oil wells {:?} and {:?} in cluster #{res_id} must not be contiguous (cheb={cheb})",
                    cells[i],
                    cells[j]
                );
                assert!(
                    cheb <= 14,
                    "Oil wells {:?} and {:?} in cluster #{res_id} should remain clustered (cheb={cheb})",
                    cells[i],
                    cells[j]
                );
            }
        }
    }

    // Two Pumpjacks on two different wells of the SAME cluster drain the exact same OilReservoir
    let origin = Vec2::new(-160.0, -400.0);
    common::clear_procedural_terrain_near(&mut app, origin, 420.0);
    let well_a = (-4, -10);
    let well_b = (-2, -10); // non-contiguous (Chebyshev distance 2)
    let mut oil_res_copy = app.world().resource::<OilReservoirs>().clone();
    let res_id = {
        let mut commands = app.world_mut().commands();
        spawn_oil_field(
            &mut commands,
            &cfg,
            &mut oil_res_copy,
            &[well_a, well_b],
            2000.0,
        )
    };
    *app.world_mut().resource_mut::<OilReservoirs>() = oil_res_copy;

    // Power grid covering both pumpjacks
    common::spawn_supplied_power_grid(
        &mut app,
        Faction::Blue,
        build_grid_to_world(-10, -10, &cfg),
        &[build_grid_to_world(-4, -8, &cfg)],
    );

    let tank_e = {
        let mut commands = app.world_mut().commands();
        spawn_completed_pumpjack(
            &mut commands,
            &cfg,
            Faction::Blue,
            PumpjackState::new(well_a, res_id),
        );
        spawn_completed_pumpjack(
            &mut commands,
            &cfg,
            Faction::Blue,
            PumpjackState::new(well_b, res_id),
        );
        // Connect both pumpjacks via pipes into a shared 2x2 StorageTank at (-3.5, -12.5)
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (-4, -11));
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (-3, -11));
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (-2, -11));
        // StorageTank is 2x2; center at grid intersection (-3, -12) covers (-4,-12), (-3,-12), (-4,-13), (-3,-13)
        let g = cfg.map.build_grid_size;
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::StorageTank,
            Vec2::new(-3.0 * g, -12.0 * g),
        )
    };
    app.world_mut().flush();

    let initial_oil = app
        .world()
        .resource::<OilReservoirs>()
        .get(res_id)
        .unwrap()
        .remaining;
    step(&mut app, 60); // 3.0s

    let after_oil = app
        .world()
        .resource::<OilReservoirs>()
        .get(res_id)
        .unwrap()
        .remaining;
    let extracted = initial_oil - after_oil;
    let tank = app.world().entity(tank_e).get::<FluidStorage>().unwrap();
    assert_eq!(tank.fluid, Some(FluidKind::CrudeOil));
    assert!(
        tank.amount > cfg.buildings.pumpjack.pump_rate * 2.5,
        "Two powered pumpjacks should pump faster than one into shared tank (got {:.1}, extracted {:.1})",
        tank.amount,
        extracted
    );
    assert!(
        (extracted - tank.amount).abs() < 1.0,
        "Shared reservoir drawdown ({extracted:.1}) should match CrudeOil delivered to tank ({:.1})",
        tank.amount
    );
}

#[test]
fn pipe_network_enforces_single_fluid_and_rejects_mixing() {
    let mut app = common::build_sim_app();
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.update();
    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;
    let origin = Vec2::new(200.0, -400.0);
    common::clear_procedural_terrain_near(&mut app, origin, 420.0);

    let mut oil_res_copy = app.world().resource::<OilReservoirs>().clone();
    let res_id = {
        let mut commands = app.world_mut().commands();
        spawn_oil_field(&mut commands, &cfg, &mut oil_res_copy, &[(5, -10)], 1500.0)
    };
    *app.world_mut().resource_mut::<OilReservoirs>() = oil_res_copy;

    common::spawn_supplied_power_grid(
        &mut app,
        Faction::Blue,
        build_grid_to_world(12, -10, &cfg),
        &[build_grid_to_world(6, -10, &cfg)],
    );

    let tank_e = {
        let mut commands = app.world_mut().commands();
        spawn_completed_pumpjack(
            &mut commands,
            &cfg,
            Faction::Blue,
            PumpjackState::new((5, -10), res_id),
        );
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (6, -10));
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (7, -10));
        // 2x2 tank covering (8,-10),(9,-10),(8,-11),(9,-11) -> center (9*g, -10*g)
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::StorageTank,
            Vec2::new(9.0 * g, -10.0 * g),
        )
    };
    app.world_mut().flush();

    step(&mut app, 30);
    let crude_before = app
        .world()
        .entity(tank_e)
        .get::<FluidStorage>()
        .unwrap()
        .amount_of(FluidKind::CrudeOil);
    assert!(crude_before > 5.0, "Tank should fill with CrudeOil first");
    assert_eq!(
        app.world()
            .resource::<PipeNetworkState>()
            .cell_fluids
            .get(&(6, -10)),
        Some(&FluidKind::CrudeOil)
    );

    // Now tie a WaterPump directly into the SAME pipe network at (6, -9) -> conflict!
    let mut wb = app.world().resource::<WaterBodies>().clone();
    {
        let mut commands = app.world_mut().commands();
        let body_id = spawn_water_body(&mut commands, &cfg, &mut wb, &[(6, -8)], 20_000.0);
        spawn_completed_water_pump(
            &mut commands,
            &cfg,
            Faction::Blue,
            WaterPumpState::new((6, -9), (6, -8), body_id),
        );
    }
    *app.world_mut().resource_mut::<WaterBodies>() = wb;
    app.world_mut().flush();

    step(&mut app, 20);
    let pipe_net = app.world().resource::<PipeNetworkState>();
    assert!(
        pipe_net.conflicted_cells.contains(&(6, -10))
            && pipe_net.conflicted_cells.contains(&(7, -10)),
        "Mixing Water and CrudeOil on one pipe network must flag conflicted_cells"
    );
    let tank = app.world().entity(tank_e).get::<FluidStorage>().unwrap();
    assert_eq!(
        tank.fluid,
        Some(FluidKind::CrudeOil),
        "StorageTank must never mix fluid types"
    );
    assert!(
        (tank.amount - crude_before).abs() < 0.1,
        "Conflicted pipe network must halt fluid flow (before={crude_before:.1}, now={:.1})",
        tank.amount
    );
}

#[test]
fn oil_refinery_produces_diesel_via_separate_pipe_and_sulfur_for_workers() {
    let mut app = common::build_sim_app();
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.update();
    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;
    let origin = Vec2::new(-400.0, 200.0);
    common::clear_procedural_terrain_near(&mut app, origin, 480.0);

    let mut oil_res_copy = app.world().resource::<OilReservoirs>().clone();
    let res_id = {
        let mut commands = app.world_mut().commands();
        spawn_oil_field(&mut commands, &cfg, &mut oil_res_copy, &[(-14, 5)], 2000.0)
    };
    *app.world_mut().resource_mut::<OilReservoirs>() = oil_res_copy;

    common::spawn_supplied_power_grid(
        &mut app,
        Faction::Blue,
        build_grid_to_world(-14, 11, &cfg),
        &[build_grid_to_world(-11, 7, &cfg)],
    );

    // OilRefinery is 3x3 centered at cell (-10, 5) -> occupies x in [-11..-9], y in [4..6].
    // Crude pipe on west side: (-14, 5) [Pumpjack] -> (-13, 5) -> (-12, 5) [touches (-11, 5)].
    // Separate Diesel pipe on east side: (-8, 5) [touches (-9, 5)] -> (-7, 5) -> StorageTank at (-5.5, 5.5) covering (-6..=-5, 5..=6).
    let (refinery_e, diesel_tank_e, warehouse_e) = {
        let mut commands = app.world_mut().commands();
        spawn_completed_pumpjack(
            &mut commands,
            &cfg,
            Faction::Blue,
            PumpjackState::new((-14, 5), res_id),
        );
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (-13, 5));
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (-12, 5));

        let refinery = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::OilRefinery,
            build_grid_to_world(-10, 5, &cfg),
        );

        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (-8, 5));
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (-7, 5));
        let diesel_tank = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::StorageTank,
            Vec2::new(-5.0 * g, 6.0 * g),
        );

        let warehouse = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            Vec2::new(-10.0 * g, 1.0 * g),
        );
        let worker = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            build_grid_to_world(-10, 3, &cfg),
        );
        commands.entity(worker).insert(WorkerFocus {
            harvest: false,
            transport: true,
            construction: false,
        });
        (refinery, diesel_tank, warehouse)
    };
    app.world_mut().flush();

    // Run 12 seconds of sim time
    step(&mut app, 340);

    let pipe_net = app.world().resource::<PipeNetworkState>();
    assert_eq!(
        pipe_net.cell_fluids.get(&(-12, 5)),
        Some(&FluidKind::CrudeOil)
    );
    assert_eq!(pipe_net.cell_fluids.get(&(-8, 5)), Some(&FluidKind::Diesel));
    assert!(pipe_net.conflicted_cells.is_empty());

    let diesel_tank = app
        .world()
        .entity(diesel_tank_e)
        .get::<FluidStorage>()
        .unwrap();
    assert_eq!(diesel_tank.fluid, Some(FluidKind::Diesel));
    assert!(
        diesel_tank.amount > 10.0,
        "OilRefinery should pump Diesel via separate pipe into StorageTank (got {:.1})",
        diesel_tank.amount
    );

    let ref_sulfur = app
        .world()
        .entity(refinery_e)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Sulfur);
    let wh_sulfur = app
        .world()
        .entity(warehouse_e)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Sulfur);
    assert!(
        wh_sulfur > 0.5,
        "Worker should pick up solid Sulfur from OilRefinery and deliver to Warehouse (wh={wh_sulfur:.1}, ref={ref_sulfur:.1})"
    );
}

#[test]
fn chemical_plant_produces_sulfuric_acid_from_water_and_sulfur_into_storage_tank() {
    let mut app = common::build_sim_app();
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.update();
    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;
    let origin = Vec2::new(400.0, 200.0);
    common::clear_procedural_terrain_near(&mut app, origin, 480.0);

    common::spawn_supplied_power_grid(
        &mut app,
        Faction::Blue,
        build_grid_to_world(10, 12, &cfg),
        &[build_grid_to_world(10, 7, &cfg)],
    );

    // ChemicalPlant is 3x3 at (10, 5) -> occupies x in [9..11], y in [4..6].
    // WaterPump on west side: water (6, 5), land (7, 5) -> pipe (8, 5) -> touches (9, 5).
    let mut wb = app.world().resource::<WaterBodies>().clone();
    let chem_e = {
        let mut commands = app.world_mut().commands();
        let body_id = spawn_water_body(&mut commands, &cfg, &mut wb, &[(6, 5)], 50_000.0);
        spawn_completed_water_pump(
            &mut commands,
            &cfg,
            Faction::Blue,
            WaterPumpState::new((7, 5), (6, 5), body_id),
        );
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (8, 5));
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::ChemicalPlant,
            build_grid_to_world(10, 5, &cfg),
        )
    };
    *app.world_mut().resource_mut::<WaterBodies>() = wb;
    app.world_mut().flush();

    // Load solid Sulfur into the ChemicalPlant
    app.world_mut()
        .get_mut::<Inventory>(chem_e)
        .unwrap()
        .add_unfiltered(ResourceKind::Sulfur, 40.0);

    // Before connecting an output pipe + StorageTank, SulfuricAcid cannot be produced
    step(&mut app, 60);
    {
        let st = app
            .world()
            .entity(chem_e)
            .get::<ChemicalPlantState>()
            .unwrap();
        assert!(
            st.input_pipes_connected[FluidKind::Water.index()],
            "ChemicalPlant should receive Water via pipe"
        );
        assert!(
            !st.output_pipe_connected,
            "ChemicalPlant should not report output_pipe_connected without output pipes & tank"
        );
        assert!(
            st.fluid_out < 0.01,
            "ChemicalPlant must require connected output pipe/tank to produce SulfuricAcid"
        );
    }

    // Now connect a SEPARATE output pipe on the east side: (12, 5) -> (13, 5) -> StorageTank covering (14..=15, 5..=6)
    let acid_tank_e = {
        let mut commands = app.world_mut().commands();
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (12, 5));
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (13, 5));
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::StorageTank,
            Vec2::new(15.0 * g, 6.0 * g),
        )
    };
    app.world_mut().flush();

    step(&mut app, 140);

    let pipe_net = app.world().resource::<PipeNetworkState>();
    assert_eq!(pipe_net.cell_fluids.get(&(8, 5)), Some(&FluidKind::Water));
    assert_eq!(
        pipe_net.cell_fluids.get(&(12, 5)),
        Some(&FluidKind::SulfuricAcid)
    );

    let acid_tank = app
        .world()
        .entity(acid_tank_e)
        .get::<FluidStorage>()
        .unwrap();
    assert_eq!(acid_tank.fluid, Some(FluidKind::SulfuricAcid));
    assert!(
        acid_tank.amount > 10.0,
        "ChemicalPlant should produce SulfuricAcid into connected StorageTank (got {:.1})",
        acid_tank.amount
    );

    // Switching recipe to None (Idle) stops further production
    let acid_before_idle = acid_tank.amount;
    app.world_mut()
        .get_mut::<ChemicalPlantState>(chem_e)
        .unwrap()
        .selected = None;
    step(&mut app, 80);
    let acid_after_idle = app
        .world()
        .entity(acid_tank_e)
        .get::<FluidStorage>()
        .unwrap()
        .amount;
    assert!(
        acid_after_idle <= acid_before_idle + cfg.buildings.chemical_plant.sulfuric_acid_per_batch,
        "Idle ChemicalPlant must stop producing new SulfuricAcid"
    );
}

#[test]
fn tanker_drone_hauls_fluids_and_enables_factory_battery_pack_production() {
    assert!(
        DroneKind::FACTORY_SUPPORT_DRONES.contains(&DroneKind::Tanker),
        "Tanker Drone must be classified under Factory Support Drones"
    );

    let mut app = common::build_sim_app();
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.update();
    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;
    let origin = Vec2::new(0.0, 400.0);
    common::clear_procedural_terrain_near(&mut app, origin, 520.0);

    common::spawn_supplied_power_grid(
        &mut app,
        Faction::Blue,
        build_grid_to_world(-2, 13, &cfg),
        &[
            build_grid_to_world(0, 10, &cfg),
            build_grid_to_world(3, 10, &cfg),
        ],
    );

    // 1) SulfuricAcid StorageTank + Lead Warehouse + BatteryPack Factory + Tanker + Worker
    let (acid_tank_e, lead_wh_e, factory_e, tanker_e) = {
        let mut commands = app.world_mut().commands();
        let acid_tank = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::StorageTank,
            Vec2::new(-4.0 * g, 10.0 * g),
        );
        let lead_wh = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            Vec2::new(1.0 * g, 14.0 * g),
        );
        let factory = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            Vec2::new(4.0 * g, 10.0 * g),
        );
        let tanker = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Tanker,
            Vec2::new(0.0, 10.0 * g),
        );
        let worker = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            Vec2::new(2.0 * g, 12.0 * g),
        );
        commands.entity(worker).insert(WorkerFocus {
            harvest: false,
            transport: true,
            construction: false,
        });
        (acid_tank, lead_wh, factory, tanker)
    };
    app.world_mut().flush();

    app.world_mut()
        .get_mut::<FluidStorage>(acid_tank_e)
        .unwrap()
        .add(FluidKind::SulfuricAcid, 120.0);
    app.world_mut()
        .get_mut::<Inventory>(lead_wh_e)
        .unwrap()
        .add_unfiltered(ResourceKind::Lead, 40.0);
    {
        let mut fstate = app.world_mut().get_mut::<FactoryState>(factory_e).unwrap();
        fstate.selected = Some(FactoryRecipe::BatteryPack);
        fstate.active = Some(FactoryRecipe::BatteryPack);
        fstate.switch_timer = 0.0;
    }

    step(&mut app, 360); // 18s

    let total_batteries: f32 = app
        .world_mut()
        .query::<(&Faction, &Inventory)>()
        .iter(app.world())
        .filter(|(f, _)| **f == Faction::Blue)
        .map(|(_, inv)| inv.amount(ResourceKind::BatteryPack))
        .sum::<f32>()
        - cfg.drones.hub.starting_battery_packs;
    let acid_left = app
        .world()
        .entity(acid_tank_e)
        .get::<FluidStorage>()
        .unwrap()
        .amount_of(FluidKind::SulfuricAcid);
    assert!(
        acid_left < 115.0,
        "Tanker should draw SulfuricAcid from StorageTank (still {acid_left:.1})"
    );
    assert!(
        total_batteries >= 1.9,
        "Factory should produce BatteryPacks using Lead + Tanker-delivered SulfuricAcid (got {total_batteries:.1})"
    );

    // 2) Tanker also transports Diesel between StorageTanks (single fluid at a time)
    // Pause factory so Tanker picks up the Diesel transfer job next.
    app.world_mut()
        .get_mut::<FactoryState>(factory_e)
        .unwrap()
        .selected = None;
    app.world_mut()
        .get_mut::<FactoryState>(factory_e)
        .unwrap()
        .active = None;
    let (src_diesel_e, dst_diesel_e) = {
        let mut commands = app.world_mut().commands();
        let src = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::StorageTank,
            Vec2::new(-4.0 * g, 6.0 * g),
        );
        let dst = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::StorageTank,
            Vec2::new(4.0 * g, 6.0 * g),
        );
        (src, dst)
    };
    app.world_mut().flush();
    app.world_mut()
        .get_mut::<FluidStorage>(src_diesel_e)
        .unwrap()
        .add(FluidKind::Diesel, 120.0);
    // Mark source as producer_fed (as if connected to an OilRefinery) and destination filtered for Diesel
    app.world_mut()
        .get_mut::<StorageTankState>(src_diesel_e)
        .unwrap()
        .producer_fed = true;
    app.world_mut()
        .get_mut::<FluidStorage>(dst_diesel_e)
        .unwrap()
        .filter = Some(FluidKind::Diesel);
    // Clear any leftover SulfuricAcid on the Tanker so it can switch fluids cleanly
    app.world_mut()
        .get_mut::<FluidStorage>(tanker_e)
        .unwrap()
        .flush();
    app.world_mut()
        .get_mut::<WorkerTask>(tanker_e)
        .unwrap()
        .state = WorkerBehavior::Idle;

    // Step in small increments while verifying producer_fed stays set (no pipe connected in this synthetic setup)
    for _ in 0..300 {
        app.world_mut()
            .get_mut::<StorageTankState>(src_diesel_e)
            .unwrap()
            .producer_fed = true;
        app.update();
    }

    let delivered_diesel = app
        .world()
        .entity(dst_diesel_e)
        .get::<FluidStorage>()
        .unwrap()
        .amount_of(FluidKind::Diesel);
    assert!(
        delivered_diesel > 10.0,
        "Tanker should transfer Diesel from source StorageTank to filtered destination StorageTank (got {delivered_diesel:.1})"
    );

    // 3) Tanker also delivers CrudeOil from a StorageTank to an OilRefinery
    app.world_mut()
        .get_mut::<FluidStorage>(src_diesel_e)
        .unwrap()
        .flush();
    let (crude_tank_e, refinery_e) = {
        let mut commands = app.world_mut().commands();
        let ct = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::StorageTank,
            Vec2::new(-4.0 * g, 2.0 * g),
        );
        let rf = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::OilRefinery,
            build_grid_to_world(4, 2, &cfg),
        );
        (ct, rf)
    };
    app.world_mut().flush();
    app.world_mut()
        .get_mut::<FluidStorage>(crude_tank_e)
        .unwrap()
        .add(FluidKind::CrudeOil, 120.0);
    app.world_mut()
        .get_mut::<FluidStorage>(tanker_e)
        .unwrap()
        .flush();
    app.world_mut()
        .get_mut::<WorkerTask>(tanker_e)
        .unwrap()
        .state = WorkerBehavior::Idle;

    step(&mut app, 340);
    let ref_crude = app
        .world()
        .entity(refinery_e)
        .get::<OilRefineryState>()
        .unwrap()
        .crude_in;
    assert!(
        ref_crude > 10.0,
        "Tanker should deliver CrudeOil from StorageTank to OilRefinery (got {ref_crude:.1})"
    );
}

#[test]
fn recycling_plant_recovers_lead_from_scrap_at_low_probability() {
    let mut app = common::build_sim_app();
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.update();
    let cfg = app.world().resource::<GameConfig>().clone();
    let origin = Vec2::new(0.0, -450.0);
    common::clear_procedural_terrain_near(&mut app, origin, 320.0);

    let (plant_e, worker_e) = {
        let mut commands = app.world_mut().commands();
        let plant = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::RecyclingPlant,
            origin,
        );
        let slot0 = BuildingKind::recycling_work_slots(origin, &cfg)[0];
        let worker = spawn_drone(&mut commands, &cfg, Faction::Blue, DroneKind::Worker, slot0);
        commands
            .entity(worker)
            .insert(RecyclingAssignment { plant });
        (plant, worker)
    };
    app.world_mut().flush();

    // Give large output capacity and plenty of Scrap so we can observe stochastic Lead recovery
    {
        let mut inv = app.world_mut().get_mut::<Inventory>(plant_e).unwrap();
        inv.input_cap = Some(5000.0);
        inv.output_cap = Some(5000.0);
        inv.capacity = 10000.0;
        inv.add_unfiltered(ResourceKind::Scrap, 2000.0);
    }
    app.world_mut()
        .get_mut::<WorkerTask>(worker_e)
        .unwrap()
        .state = WorkerBehavior::SortingScrap {
        plant: plant_e,
        slot: 0,
    };

    // Keep Worker powered while sorting many Scrap batches (~100 batches over 50s)
    for _ in 0..1000 {
        if let Some(mut p) = app.world_mut().get_mut::<Power>(worker_e) {
            p.current = p.max;
        }
        app.update();
    }

    let inv = app.world().entity(plant_e).get::<Inventory>().unwrap();
    let lead = inv.amount(ResourceKind::Lead);
    let metal = inv.amount(ResourceKind::Metal);
    assert!(
        lead > 0.0,
        "RecyclingPlant should recover Lead from Scrap over many batches (lead={lead:.1}, metal={metal:.1})"
    );
    assert!(
        lead < metal,
        "Lead recovery chance ({}) should yield significantly less Lead ({lead:.1}) than Metal ({metal:.1})",
        cfg.buildings.recycling_plant.lead_chance
    );
}

#[test]
fn hub_no_power_fueling_station_pipes_and_tanker_factory_diesel_chain() {
    let mut app = common::build_sim_app();
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.update();
    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;

    // 1. Hub does NOT provide power or recharge nearby drones
    let blue_hub_pos = app
        .world_mut()
        .query::<(&Faction, &Drone, &Transform)>()
        .iter(app.world())
        .find(|(f, d, _)| **f == Faction::Blue && d.kind == DroneKind::Hub)
        .map(|(_, _, tf)| tf.translation.truncate())
        .expect("Blue Hub must exist");
    let near_hub_drone = {
        let mut commands = app.world_mut().commands();
        spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Repair,
            blue_hub_pos + Vec2::new(60.0, 0.0),
        )
    };
    app.world_mut().flush();
    app.world_mut()
        .entity_mut(near_hub_drone)
        .get_mut::<Fuel>()
        .unwrap()
        .current = 12.0;
    step(&mut app, 20);
    let after_hub = app
        .world()
        .entity(near_hub_drone)
        .get::<Fuel>()
        .unwrap()
        .current;
    assert!(
        after_hub <= 12.01,
        "Hub must NOT recharge nearby drones (got {after_hub:.2})"
    );
    app.world_mut().entity_mut(near_hub_drone).despawn();

    // 2. StorageTank (Diesel) -> Pipes -> FuelingStation (4 traversable bays + solid left half)
    let origin = Vec2::new(-320.0, -360.0);
    common::clear_procedural_terrain_near(&mut app, origin, 520.0);
    // StorageTank 2x2 at (-12*g, -9*g) covers (-13..=-12, -10..=-9)
    // Pipes: (-11, -9) -> (-10, -9)
    // FuelingStation 4x2 at (-7*g, -9*g) covers x in [-9..=-6], y in [-10..=-9]
    let (diesel_tank_e, fueling_e, repair_e) = {
        let mut commands = app.world_mut().commands();
        let dt = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::StorageTank,
            Vec2::new(-12.0 * g, -9.0 * g),
        );
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (-11, -9));
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (-10, -9));
        let fs = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::FuelingStation,
            Vec2::new(-7.0 * g, -9.0 * g),
        );
        // Low-fuel Repair Drone nearby -> should automatically route into one of the 4 refueling bays!
        let rp = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Repair,
            Vec2::new(-4.0 * g, -9.0 * g),
        );
        (dt, fs, rp)
    };
    app.world_mut().flush();
    app.world_mut()
        .entity_mut(diesel_tank_e)
        .get_mut::<FluidStorage>()
        .unwrap()
        .add(FluidKind::Diesel, 300.0);
    app.world_mut()
        .entity_mut(repair_e)
        .get_mut::<Fuel>()
        .unwrap()
        .current = 6.0;

    step(&mut app, 160);

    // Verify NavGrid treats FuelingStation's left half as solid and right 4 bays as traversable
    let fs_center = Vec2::new(-7.0 * g, -9.0 * g);
    let (solid_c, _) = BuildingKind::fueling_solid_box(fs_center, &cfg);
    let bays = BuildingKind::fueling_bay_slots(fs_center, &cfg);
    let nav = app.world().resource::<sim::nav::NavGrid>();
    let (scx, scy) = nav.world_to_cell(solid_c);
    assert!(
        !nav.is_passable(scx, scy, cfg.drones.light_combat.body_radius),
        "FuelingStation solid manifold half must be impassable"
    );
    for (i, &bp) in bays.iter().enumerate() {
        let (bcx, bcy) = nav.world_to_cell(bp);
        assert!(
            nav.is_passable(bcx, bcy, cfg.drones.light_combat.body_radius),
            "FuelingStation bay {i} must be traversable"
        );
    }

    let fst = app
        .world()
        .entity(fueling_e)
        .get::<FuelingStationState>()
        .unwrap();
    assert!(
        fst.diesel_pipe_connected,
        "FuelingStation connected to Diesel StorageTank via Pipe must report diesel_pipe_connected"
    );
    let fs_diesel = app
        .world()
        .entity(fueling_e)
        .get::<FluidStorage>()
        .unwrap()
        .amount_of(FluidKind::Diesel);
    assert!(
        fs_diesel > 50.0,
        "Diesel should flow via pipes from StorageTank into FuelingStation (got {fs_diesel:.1})"
    );
    let repair_fuel = app.world().entity(repair_e).get::<Fuel>().unwrap().current;
    assert!(
        repair_fuel >= cfg.drones.repair.max_power * 0.90,
        "Low-fuel Repair Drone should autonomously drive into a FuelingStation bay and refuel (got {repair_fuel:.1}/{:.1})",
        cfg.drones.repair.max_power
    );

    // 3. Tanker delivers Diesel from StorageTank to Factory constructing a HeavyCombat drone;
    //    constructed drone carries `Fuel` (not `Power`) initialized to `diesel_cost`!
    common::spawn_supplied_power_grid(
        &mut app,
        Faction::Blue,
        build_grid_to_world(-10, -4, &cfg),
        &[build_grid_to_world(-8, -5, &cfg)],
    );
    let (fac_e, _tanker_e) = {
        let mut commands = app.world_mut().commands();
        let fac = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            build_grid_to_world(-6, -5, &cfg),
        );
        let tk = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Tanker,
            Vec2::new(-9.0 * g, -7.0 * g),
        );
        (fac, tk)
    };
    app.world_mut().flush();
    {
        let mut fe = app.world_mut().entity_mut(fac_e);
        {
            let mut inv = fe.get_mut::<Inventory>().unwrap();
            inv.add_unfiltered(ResourceKind::Metal, 100.0);
            inv.add_unfiltered(ResourceKind::ArmorPlate, 10.0);
        }
        let mut fs = fe.get_mut::<FactoryState>().unwrap();
        fs.selected = Some(FactoryRecipe::Drone(DroneKind::HeavyCombat));
        fs.active = Some(FactoryRecipe::Drone(DroneKind::HeavyCombat));
        fs.switch_timer = 0.0;
    }

    step(&mut app, 660);

    let built_heavies: Vec<(f32, bool)> = app
        .world_mut()
        .query::<(&Faction, &Drone, &Fuel, Option<&Power>)>()
        .iter(app.world())
        .filter(|(f, d, _, _)| **f == Faction::Blue && d.kind == DroneKind::HeavyCombat)
        .map(|(_, _, fl, p)| (fl.current, p.is_none()))
        .collect();
    assert!(
        !built_heavies.is_empty(),
        "Tanker should deliver Diesel to Factory so HeavyCombat constructs with Fuel component"
    );
    assert!(
        built_heavies.iter().all(|&(_, no_power)| no_power),
        "HeavyCombat must carry Fuel and NOT Power"
    );
    assert!(
        built_heavies
            .iter()
            .any(|&(f, _)| f <= cfg.drones.heavy_combat.diesel_cost + 0.1 && f > 1.0),
        "Constructed HeavyCombat must spawn with construction Diesel ({:.1}) as initial Fuel, got {built_heavies:?}",
        cfg.drones.heavy_combat.diesel_cost
    );
}

#[test]
fn power_plant_brine_and_full_chemical_gunpowder_to_light_ammo_chain() {
    let mut app = common::build_sim_app();
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.update();
    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;

    common::clear_procedural_terrain_near(&mut app, Vec2::new(12.0 * g, 12.0 * g), 1200.0);

    // 1. PowerPlant powered by Wood + WaterPump via north side, with SEPARATE Brine pipe on south side -> Brine StorageTank!
    // PowerPlant 2x2 centered at (6*g, 10*g) covers cells (5..=6, 9..=10)
    let pp_e = common::spawn_supplied_power_grid(
        &mut app,
        Faction::Blue,
        Vec2::new(6.0 * g, 10.0 * g),
        &[
            build_grid_to_world(10, 8, &cfg),
            build_grid_to_world(12, 6, &cfg),
            build_grid_to_world(14, 2, &cfg),
            build_grid_to_world(15, 7, &cfg),
            build_grid_to_world(18, 8, &cfg),
        ],
    );
    // Brine pipe south of PowerPlant: (5, 8) -> (5, 7) -> Brine StorageTank covering (5..=6, 5..=6) at (6*g, 6*g)
    // Pipe from Brine StorageTank east: (7, 5) -> (8, 5) -> ChemicalPlant #1 (SodiumHydroxide, 3x2) at build_grid_to_world(10, 5) covering (9..=11, 5..=6)
    let (brine_tank_e, chem_naoh_e) = {
        let mut commands = app.world_mut().commands();
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (5, 8));
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (5, 7));
        let bt = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::StorageTank,
            Vec2::new(6.0 * g, 6.0 * g),
        );
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (7, 5));
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (8, 5));
        let cp = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::ChemicalPlant,
            Vec2::new(10.5 * g, 6.0 * g),
        );
        (bt, cp)
    };
    app.world_mut().flush();
    {
        let mut em = app.world_mut().entity_mut(chem_naoh_e);
        let mut cs = em.get_mut::<ChemicalPlantState>().unwrap();
        cs.selected = Some(ChemicalRecipe::SodiumHydroxide);
        cs.active = Some(ChemicalRecipe::SodiumHydroxide);
        cs.switch_timer = 0.0;
    }

    // Step 20s (400 ticks): 13.3s to accumulate 10 Brine at 0.75/s + 2.5s batch time -> SodiumHydroxide produced!
    step(&mut app, 400);

    let pp_st = app.world().entity(pp_e).get::<PowerPlantState>().unwrap();
    assert!(
        pp_st.generating && pp_st.brine_pipe_connected,
        "PowerPlant must stay generating while pumping Brine out via separate pipe (gen={}, brine_pipe={})",
        pp_st.generating,
        pp_st.brine_pipe_connected
    );
    let brine_in_tank = app
        .world()
        .entity(brine_tank_e)
        .get::<FluidStorage>()
        .unwrap()
        .amount_of(FluidKind::Brine);
    let naoh_produced = app
        .world()
        .entity(chem_naoh_e)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::SodiumHydroxide);
    assert!(
        naoh_produced >= 4.0,
        "ChemicalPlant should produce SodiumHydroxide from PowerPlant Brine via pipes (naoh={naoh_produced:.1}, brine_tank={brine_in_tank:.1})"
    );

    // 2. ChemicalPlant #2 (WoodPulp): Wood + SodiumHydroxide -> WoodPulp
    // 3. ChemicalPlant #3 (Ammonia): Water (pipe) + SulfuricAcid (pipe) -> Ammonia (pipe -> StorageTank)
    // 4. ChemicalPlant #4 (NitricAcid): Ammonia (pipe) + Water (pipe) -> NitricAcid (pipe -> StorageTank)
    // 5. ChemicalPlant #5 (SingleBaseGunpowder): WoodPulp + NitricAcid (pipe) + SulfuricAcid (pipe) -> SingleBaseGunpowder
    // 6. Factory (LightAmmo): requires Metal + SingleBaseGunpowder!
    let mut wb = app.world().resource::<WaterBodies>().clone();
    let (
        chem_pulp_e,
        chem_amm_e,
        amm_tank_e,
        chem_nitric_e,
        nitric_tank_e,
        chem_gp_e,
        fac_ammo_e,
        acid_tank_e,
        water_tank_e,
    ) = {
        let mut commands = app.world_mut().commands();
        // WoodPulp plant (3x2) at (14.5*g, 10*g)
        let cp_pulp = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::ChemicalPlant,
            Vec2::new(14.5 * g, 10.0 * g),
        );
        // Dedicated Water lake + WaterPump feeding Water StorageTank at (14*g, 14*g)
        let body_id = spawn_water_body(&mut commands, &cfg, &mut wb, &[(13, 17)], 50_000.0);
        spawn_completed_water_pump(
            &mut commands,
            &cfg,
            Faction::Blue,
            WaterPumpState::new((13, 16), (13, 17), body_id),
        );
        let wt = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::StorageTank,
            Vec2::new(14.0 * g, 14.0 * g),
        );
        // SulfuricAcid StorageTank at (10*g, 14*g) (cells 9..=10, 13..=14)
        let at = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::StorageTank,
            Vec2::new(10.0 * g, 14.0 * g),
        );
        // Ammonia plant (3x2) at (12.5*g, 12*g)? Wait: let's space them cleanly on separate non-overlapping cells:
        // Ammonia plant at (12.5*g, 4*g) covers x in [11..=13], y in [3..=4]
        let cp_amm = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::ChemicalPlant,
            Vec2::new(12.5 * g, 4.0 * g),
        );
        // Ammonia output pipe east: (14, 4) -> Ammonia StorageTank at (16*g, 4*g) covering (15..=16, 3..=4)
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (14, 4));
        let ammt = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::StorageTank,
            Vec2::new(16.0 * g, 4.0 * g),
        );
        // NitricAcid plant (3x2) at (18.5*g, 6*g) covering (17..=19, 5..=6)
        let cp_nit = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::ChemicalPlant,
            Vec2::new(18.5 * g, 6.0 * g),
        );
        // Pipe from Ammonia StorageTank (16, 4) -> (16, 5) -> NitricAcid plant (17, 5)
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (16, 5));
        // NitricAcid output pipe east: (20, 6) -> NitricAcid StorageTank at (22*g, 6*g) covering (21..=22, 5..=6)
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (20, 6));
        let nitt = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::StorageTank,
            Vec2::new(22.0 * g, 6.0 * g),
        );
        // Gunpowder plant (3x2) at (16.5*g, 10*g) covering (15..=17, 9..=10) - wait pulp is at 14.5! Put GP at (18.5*g, 10*g) covering (17..=19, 9..=10)
        let cp_gp = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::ChemicalPlant,
            Vec2::new(18.5 * g, 10.0 * g),
        );
        // Factory (3x2) at (14.5*g, 1*g) covering (13..=15, 0..=1)
        let fac = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            Vec2::new(14.5 * g, 1.0 * g),
        );
        (cp_pulp, cp_amm, ammt, cp_nit, nitt, cp_gp, fac, at, wt)
    };
    *app.world_mut().resource_mut::<WaterBodies>() = wb;
    app.world_mut().flush();

    // Seed storage tanks & recipes directly to test every recipe cleanly without waiting on long cross-map walks
    app.world_mut()
        .entity_mut(acid_tank_e)
        .get_mut::<FluidStorage>()
        .unwrap()
        .add(FluidKind::SulfuricAcid, 200.0);
    app.world_mut()
        .entity_mut(water_tank_e)
        .get_mut::<FluidStorage>()
        .unwrap()
        .add(FluidKind::Water, 200.0);
    // Configure WoodPulp plant with Wood + SodiumHydroxide produced above
    {
        let mut em = app.world_mut().entity_mut(chem_pulp_e);
        let mut cs = em.get_mut::<ChemicalPlantState>().unwrap();
        cs.selected = Some(ChemicalRecipe::WoodPulp);
        cs.active = Some(ChemicalRecipe::WoodPulp);
        cs.switch_timer = 0.0;
        let mut inv = em.get_mut::<Inventory>().unwrap();
        inv.add_unfiltered(ResourceKind::Wood, 20.0);
        inv.add_unfiltered(ResourceKind::SodiumHydroxide, naoh_produced);
    }
    // Configure Ammonia plant with Water + SulfuricAcid inputs
    {
        let mut em = app.world_mut().entity_mut(chem_amm_e);
        let mut cs = em.get_mut::<ChemicalPlantState>().unwrap();
        cs.selected = Some(ChemicalRecipe::Ammonia);
        cs.active = Some(ChemicalRecipe::Ammonia);
        cs.switch_timer = 0.0;
        cs.add_fluid_in(FluidKind::Water, 40.0);
        cs.add_fluid_in(FluidKind::SulfuricAcid, 40.0);
    }
    // Configure NitricAcid plant (gets Ammonia via pipe from Ammonia StorageTank + Water)
    {
        let mut em = app.world_mut().entity_mut(chem_nitric_e);
        let mut cs = em.get_mut::<ChemicalPlantState>().unwrap();
        cs.selected = Some(ChemicalRecipe::NitricAcid);
        cs.active = Some(ChemicalRecipe::NitricAcid);
        cs.switch_timer = 0.0;
        cs.add_fluid_in(FluidKind::Water, 40.0);
    }
    // Configure LightAmmo Factory with ONLY Metal first -> must produce 0 LightAmmo without Single-Base Gunpowder!
    {
        let mut em = app.world_mut().entity_mut(fac_ammo_e);
        let mut fs = em.get_mut::<FactoryState>().unwrap();
        fs.selected = Some(FactoryRecipe::Ammo(ResourceKind::LightAmmo));
        fs.active = Some(FactoryRecipe::Ammo(ResourceKind::LightAmmo));
        fs.switch_timer = 0.0;
        em.get_mut::<Inventory>()
            .unwrap()
            .add_unfiltered(ResourceKind::Metal, 50.0);
    }

    step(&mut app, 220); // 11s

    let pulp_made = app
        .world()
        .entity(chem_pulp_e)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::WoodPulp);
    let amm_in_tank = app
        .world()
        .entity(amm_tank_e)
        .get::<FluidStorage>()
        .unwrap()
        .amount_of(FluidKind::Ammonia);
    let nitric_in_tank = app
        .world()
        .entity(nitric_tank_e)
        .get::<FluidStorage>()
        .unwrap()
        .amount_of(FluidKind::NitricAcid);
    let ammo_without_gp = app
        .world()
        .entity(fac_ammo_e)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::LightAmmo);

    assert!(
        pulp_made >= 4.0,
        "ChemicalPlant should produce WoodPulp from Wood + SodiumHydroxide (got {pulp_made:.1})"
    );
    assert!(
        amm_in_tank > 0.0 || nitric_in_tank > 0.0,
        "ChemicalPlant should produce Ammonia into StorageTank (amm={amm_in_tank:.1}, nitric={nitric_in_tank:.1})"
    );
    assert!(
        nitric_in_tank >= 8.0,
        "ChemicalPlant should produce NitricAcid from piped Ammonia + Water into StorageTank (got {nitric_in_tank:.1})"
    );
    assert!(
        ammo_without_gp < 0.01,
        "Factory must NOT produce LightAmmo with Metal alone (without Single-Base Gunpowder), got {ammo_without_gp:.1}"
    );

    // Feed WoodPulp + NitricAcid + SulfuricAcid into Gunpowder ChemicalPlant -> produces SingleBaseGunpowder
    {
        let mut em = app.world_mut().entity_mut(chem_gp_e);
        let mut cs = em.get_mut::<ChemicalPlantState>().unwrap();
        cs.selected = Some(ChemicalRecipe::SingleBaseGunpowder);
        cs.active = Some(ChemicalRecipe::SingleBaseGunpowder);
        cs.switch_timer = 0.0;
        cs.add_fluid_in(FluidKind::NitricAcid, nitric_in_tank.min(30.0));
        cs.add_fluid_in(FluidKind::SulfuricAcid, 30.0);
        em.get_mut::<Inventory>()
            .unwrap()
            .add_unfiltered(ResourceKind::WoodPulp, pulp_made);
    }
    step(&mut app, 100); // 5s

    let gp_made = app
        .world()
        .entity(chem_gp_e)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::SingleBaseGunpowder);
    assert!(
        gp_made >= 4.0,
        "ChemicalPlant should produce SingleBaseGunpowder from WoodPulp + NitricAcid + SulfuricAcid (got {gp_made:.1})"
    );

    // Supply SingleBaseGunpowder to Factory -> produces LightAmmo consuming both Metal and Gunpowder!
    app.world_mut()
        .entity_mut(fac_ammo_e)
        .get_mut::<Inventory>()
        .unwrap()
        .add_unfiltered(ResourceKind::SingleBaseGunpowder, gp_made);
    step(&mut app, 80); // 4s

    let ammo_with_gp = app
        .world()
        .entity(fac_ammo_e)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::LightAmmo);
    let metal_left = app
        .world()
        .entity(fac_ammo_e)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Metal);
    let gp_left = app
        .world()
        .entity(fac_ammo_e)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::SingleBaseGunpowder);
    assert!(
        ammo_with_gp >= cfg.buildings.factory.ammo_per_batch - 0.1,
        "Factory should produce LightAmmo once Metal + Single-Base Gunpowder are supplied (got {ammo_with_gp:.1})"
    );
    assert!(
        metal_left < 49.0 && gp_left < gp_made - 0.5,
        "Producing LightAmmo must consume both Metal ({metal_left:.1}) and Single-Base Gunpowder ({gp_left:.1}/{gp_made:.1})"
    );
}

#[test]
fn chemical_plant_recipe_switch_requires_long_retooling_period() {
    let mut app = common::build_sim_app();
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.update();
    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;

    common::clear_procedural_terrain_near(&mut app, Vec2::new(-8.0 * g, 8.0 * g), 500.0);
    common::spawn_supplied_power_grid(
        &mut app,
        Faction::Blue,
        Vec2::new(-10.0 * g, 8.0 * g),
        &[build_grid_to_world(-8, 8, &cfg)],
    );
    let chem_e = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::ChemicalPlant,
            Vec2::new(-6.5 * g, 8.0 * g),
        )
    };
    app.world_mut().flush();

    // Load Wood + SodiumHydroxide and switch recipe from default SulfuricAcid -> WoodPulp
    {
        let mut em = app.world_mut().entity_mut(chem_e);
        em.get_mut::<ChemicalPlantState>().unwrap().selected = Some(ChemicalRecipe::WoodPulp);
        let mut inv = em.get_mut::<Inventory>().unwrap();
        inv.add_unfiltered(ResourceKind::Wood, 20.0);
        inv.add_unfiltered(ResourceKind::SodiumHydroxide, 20.0);
    }

    // After 10s (200 ticks), must STILL be retooling (switch_downtime = 25s) and have 0 WoodPulp!
    step(&mut app, 200);
    {
        let st = app
            .world()
            .entity(chem_e)
            .get::<ChemicalPlantState>()
            .unwrap();
        let pulp = app
            .world()
            .entity(chem_e)
            .get::<Inventory>()
            .unwrap()
            .amount(ResourceKind::WoodPulp);
        assert!(
            st.switch_timer > 5.0 && st.active == Some(ChemicalRecipe::SulfuricAcid),
            "ChemicalPlant should still be in long retooling after 10s (timer={:.1}, active={:?})",
            st.switch_timer,
            st.active
        );
        assert!(
            pulp < 0.01,
            "ChemicalPlant must not produce WoodPulp while retooling (got {pulp:.1})"
        );
    }

    // Step another 22s (440 ticks -> total 32s > 25s retool + 2.5s batch) -> retooling completes & WoodPulp is produced!
    step(&mut app, 440);
    let st = app
        .world()
        .entity(chem_e)
        .get::<ChemicalPlantState>()
        .unwrap();
    let pulp = app
        .world()
        .entity(chem_e)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::WoodPulp);
    assert_eq!(st.active, Some(ChemicalRecipe::WoodPulp));
    assert!(st.switch_timer <= 0.001);
    assert!(
        pulp >= 4.0,
        "ChemicalPlant should produce WoodPulp once long retooling completes (got {pulp:.1})"
    );
}

#[test]
fn pipe_fluid_preview_blocks_connecting_different_fluid_networks() {
    use sim::fluids::{NetFluid, PipeFluidPreview};
    use std::collections::{HashMap, HashSet};

    // Water network: (0,0)-(1,0) + queued extension (2,0)
    // CrudeOil network: (4,0)-(5,0)
    let existing: HashSet<(i32, i32)> = [(0, 0), (1, 0), (2, 0), (4, 0), (5, 0)]
        .into_iter()
        .collect();
    let mut pipe_net = PipeNetworkState::default();
    pipe_net.cell_fluids.insert((0, 0), FluidKind::Water);
    pipe_net.cell_fluids.insert((1, 0), FluidKind::Water);
    pipe_net.cell_fluids.insert((4, 0), FluidKind::CrudeOil);
    pipe_net.cell_fluids.insert((5, 0), FluidKind::CrudeOil);

    let preview = PipeFluidPreview::build(&existing, &pipe_net, HashMap::new());

    // Queued extension (2,0) inherits Water from its connected component
    assert_eq!(
        preview.pipe_comp_fluid.get(&(2, 0)),
        Some(&NetFluid::Typed(FluidKind::Water))
    );
    // Single bridge cell (3,0) touches Water on the left and CrudeOil on the right -> Conflict!
    assert_eq!(preview.cell_fluid((3, 0)), NetFluid::Conflict);
    assert!(preview.cell_conflicts_with((3, 0), None));

    // Extending Water network north to (2,1) is valid
    assert_eq!(
        preview.cell_fluid((2, 1)),
        NetFluid::Typed(FluidKind::Water)
    );
    assert!(!preview.cell_conflicts_with((2, 1), Some(FluidKind::Water)));

    // Multi-cell path starting on Water (2,1) -> (3,1) -> (4,1) touches CrudeOil at (4,1) -> Conflict!
    assert_eq!(
        preview.path_fluid(&[(2, 1), (3, 1), (4, 1)]),
        NetFluid::Conflict
    );
    assert!(preview.cell_conflicts_with((4, 1), Some(FluidKind::Water)));

    // Same-fluid connection (extending Water to another Water pipe at (0,3)) is allowed
    assert!(!preview.cell_conflicts_with((0, 1), Some(FluidKind::Water)));

    // Fixed single-fluid building (FuelingStation = Diesel) adjacent to Water network -> blocked
    assert!(preview.building_conflicts_with_pipes(&[(1, 1), (2, 1)], FluidKind::Diesel));
    assert!(!preview.building_conflicts_with_pipes(&[(1, 1), (2, 1)], FluidKind::Water));

    // Empty StorageTank bridging Water (2,0) and CrudeOil (4,0) via cells (3,0)-(3,1) -> blocked
    assert!(preview.storage_tank_bridges_conflicting_pipes(&[(3, 0), (3, 1)]));
    assert!(!preview.storage_tank_bridges_conflicting_pipes(&[(1, 1), (2, 1)]));
}
