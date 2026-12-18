mod common;

use bevy::prelude::*;
use sim::config::GameConfig;
use sim::types::{BuildQueueCounter, BuildingKind, Drone, DroneKind, Faction, HubMode, HubState};

#[test]
fn streamed_loading_and_unloading_transfers_gradually_over_time() {
    let mut app = common::build_sim_app();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(200),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let expected_step = cfg.logistics.transfer_rate * 0.2;

    // Spawn Warehouse (with 100 Metal), DroneFactory (0 Metal), and Worker next to Warehouse
    let (wh, df, tr) = {
        let mut commands = app.world_mut().commands();
        let wh = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            Vec2::new(-400.0, 400.0),
        );
        let df = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            Vec2::new(-200.0, 400.0),
        );
        let tr = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            Vec2::new(-360.0, 400.0),
        );
        (wh, df, tr)
    };
    app.world_mut().flush();

    app.world_mut()
        .get_mut::<sim::types::Inventory>(wh)
        .unwrap()
        .add_unfiltered(sim::types::ResourceKind::Metal, 100.0);
    let worker_cap = cfg.drones.worker.storage_capacity;
    app.world_mut()
        .get_mut::<sim::types::WorkerTask>(tr)
        .unwrap()
        .state = sim::types::WorkerBehavior::TransportPickup {
        source: wh,
        dest: df,
        resource: sim::types::ResourceKind::Metal,
        amount: worker_cap,
    };

    // Tick 1 (0.2s): Worker should stream ONLY ~expected_step (5.0), NOT all 20 at once!
    app.update();
    let loaded_after_1 = app
        .world()
        .get::<sim::types::Inventory>(tr)
        .unwrap()
        .amount(sim::types::ResourceKind::Metal);
    assert!(
        (loaded_after_1 - expected_step).abs() < 0.5,
        "Expected streamed pickup of ~{:.1} after 0.2s, got {:.1}",
        expected_step,
        loaded_after_1
    );
    assert!(
        matches!(
            app.world().get::<sim::types::WorkerTask>(tr).unwrap().state,
            sim::types::WorkerBehavior::TransportPickup { .. }
        ),
        "Worker should remain in TransportPickup while loading gradually"
    );

    // Finish loading over the remaining ticks (20.0 / 5.0 = 4 ticks total: 1 already ran + 3 more)
    for _ in 0..3 {
        app.update();
    }
    let loaded_full = app
        .world()
        .get::<sim::types::Inventory>(tr)
        .unwrap()
        .amount(sim::types::ResourceKind::Metal);
    assert!(
        (loaded_full - worker_cap).abs() < 0.5,
        "Worker should finish streaming full {worker_cap:.1} Metal, got {:.1}",
        loaded_full
    );
    assert!(
        matches!(
            app.world().get::<sim::types::WorkerTask>(tr).unwrap().state,
            sim::types::WorkerBehavior::TransportDeliver { .. }
        ),
        "Worker should switch to TransportDeliver once fully loaded"
    );

    // Place Worker beside DroneFactory and verify unloading ALSO streams gradually
    app.world_mut()
        .get_mut::<Transform>(tr)
        .unwrap()
        .translation = Vec3::new(-240.0, 400.0, 3.0);
    app.update();
    let df_after_1 = app
        .world()
        .get::<sim::types::Inventory>(df)
        .unwrap()
        .amount(sim::types::ResourceKind::Metal);
    assert!(
        (df_after_1 - expected_step).abs() < 0.5,
        "Expected streamed unload of ~{:.1} after 0.2s, got {:.1}",
        expected_step,
        df_after_1
    );
    assert!(
        matches!(
            app.world().get::<sim::types::WorkerTask>(tr).unwrap().state,
            sim::types::WorkerBehavior::TransportDeliver { .. }
        ),
        "Worker should stay in TransportDeliver while streaming unload"
    );

    for _ in 0..10 {
        app.update();
    }
    let df_final = app
        .world()
        .get::<sim::types::Inventory>(df)
        .unwrap()
        .amount(sim::types::ResourceKind::Metal);
    assert!(
        (df_final - worker_cap).abs() < 0.5,
        "DroneFactory should receive all {worker_cap:.1} streamed Metal, got {:.1}",
        df_final
    );
}

#[test]
fn fueling_station_refuels_up_to_four_bays_and_tanker_refuels_in_field() {
    use sim::types::{FluidKind, FluidStorage, Fuel, Power, WorkerBehavior, WorkerTask};

    let mut app = common::build_sim_app();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    assert_eq!(cfg.buildings.fueling_station.max_simultaneous_drones, 4);

    // 1. Tanker Drone with low-fuel support/heavy combat drones in service_radius -> refuels from its cargo tank
    //    without spending its own separate Fuel tank on the transfer.
    let (tanker, u1, u2) = {
        let mut commands = app.world_mut().commands();
        let base = Vec2::new(-1800.0, 1200.0);
        let tk = sim::map::spawn_drone(&mut commands, &cfg, Faction::Blue, DroneKind::Tanker, base);
        let d1 = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Repair,
            base + Vec2::new(25.0, 0.0),
        );
        let d2 = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::HeavyCombat,
            base + Vec2::new(-25.0, 0.0),
        );
        (tk, d1, d2)
    };
    app.world_mut().flush();

    // Diesel-powered drones carry `Fuel` and NOT `Power`
    for e in [tanker, u1, u2] {
        assert!(app.world().entity(e).get::<Fuel>().is_some());
        assert!(app.world().entity(e).get::<Power>().is_none());
    }

    // Load Diesel into Tanker's cargo tank (separate from its own Fuel tank)
    app.world_mut()
        .entity_mut(tanker)
        .get_mut::<FluidStorage>()
        .unwrap()
        .add(FluidKind::Diesel, 120.0);
    app.world_mut()
        .entity_mut(u1)
        .get_mut::<Fuel>()
        .unwrap()
        .current = 10.0;
    app.world_mut()
        .entity_mut(u2)
        .get_mut::<Fuel>()
        .unwrap()
        .current = 12.0;
    app.world_mut()
        .entity_mut(tanker)
        .get_mut::<WorkerTask>()
        .unwrap()
        .state = WorkerBehavior::RefuelingUnit(u1);

    let own_fuel_before = app.world().entity(tanker).get::<Fuel>().unwrap().current;
    app.update();

    let p1 = app.world().entity(u1).get::<Fuel>().unwrap().current;
    let cargo_after = app
        .world()
        .entity(tanker)
        .get::<FluidStorage>()
        .unwrap()
        .amount;
    let own_fuel_after = app.world().entity(tanker).get::<Fuel>().unwrap().current;
    assert!(
        p1 > 11.0,
        "Primary target u1 should refuel from Tanker (got {p1:.2})"
    );
    assert!(
        cargo_after < 119.5,
        "Tanker should transfer Diesel from its cargo tank (cargo={cargo_after:.2})"
    );
    assert!(
        own_fuel_before - own_fuel_after < 1.0,
        "Tanker should not drain its own separate fuel tank for transfers (before={own_fuel_before:.2}, after={own_fuel_after:.2})"
    );

    // 2. Fueling Station with 4 traversable bays -> refuels all 4 parked Diesel drones simultaneously
    let base = Vec2::new(-1800.0, -1200.0);
    common::clear_procedural_terrain_near(&mut app, base, 500.0);
    let bays = BuildingKind::fueling_bay_slots(base, &cfg);
    let (station, s1, s2, s3, s4) = {
        let mut commands = app.world_mut().commands();
        let st = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::FuelingStation,
            base,
        );
        let a = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Repair,
            bays[0],
        );
        let b = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Supply,
            bays[1],
        );
        let c = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Artillery,
            bays[2],
        );
        let d = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::HeavyCombat,
            bays[3],
        );
        (st, a, b, c, d)
    };
    app.world_mut().flush();

    app.world_mut()
        .entity_mut(station)
        .get_mut::<FluidStorage>()
        .unwrap()
        .add(FluidKind::Diesel, 150.0);
    for (ent, lvl) in [(s1, 10.0), (s2, 12.0), (s3, 8.0), (s4, 15.0)] {
        app.world_mut()
            .entity_mut(ent)
            .get_mut::<Fuel>()
            .unwrap()
            .current = lvl;
    }

    app.update();

    let sp1 = app.world().entity(s1).get::<Fuel>().unwrap().current;
    let sp2 = app.world().entity(s2).get::<Fuel>().unwrap().current;
    let sp3 = app.world().entity(s3).get::<Fuel>().unwrap().current;
    let sp4 = app.world().entity(s4).get::<Fuel>().unwrap().current;
    assert!(
        sp1 > 11.0,
        "FuelingStation bay 0 should refuel s1 (got {sp1:.2})"
    );
    assert!(
        sp2 > 13.0,
        "FuelingStation bay 1 should refuel s2 (got {sp2:.2})"
    );
    assert!(
        sp3 > 9.0,
        "FuelingStation bay 2 should refuel s3 (got {sp3:.2})"
    );
    assert!(
        sp4 > 16.0,
        "FuelingStation bay 3 should refuel s4 (got {sp4:.2})"
    );
}

#[test]
fn hauler_aborts_cleanly_when_carried_unit_dies_in_transit() {
    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-500.0, 200.0);
    let (station, hauler, carried) = {
        let mut commands = app.world_mut().commands();
        let st = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::RepairStation,
            base,
        );
        let h = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Hauler,
            base + Vec2::new(35.0, 0.0),
        );
        let u = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            base + Vec2::new(35.0, 0.0),
        );
        (st, h, u)
    };
    app.world_mut().flush();

    // Put hauler right at the drop-off radius carrying the unit
    {
        let mut w = app.world_mut().entity_mut(hauler);
        let mut task = w.get_mut::<sim::types::WorkerTask>().unwrap();
        task.carrying_unit = Some(carried);
        task.state = sim::types::WorkerBehavior::DeliveringDisabledUnit {
            unit: carried,
            station,
        };
    }
    app.world_mut()
        .entity_mut(carried)
        .insert(sim::types::CarriedBy(hauler));

    // Kill the carried unit before the hauler drops it off
    app.world_mut().entity_mut(carried).despawn();

    // Tick several frames; panic error handler will fail if any command targets despawned `carried`
    for _ in 0..3 {
        app.update();
    }

    let task = app
        .world()
        .entity(hauler)
        .get::<sim::types::WorkerTask>()
        .unwrap();
    assert_eq!(
        task.carrying_unit, None,
        "Hauler should clear stale carrying_unit when cargo is destroyed"
    );
    assert!(
        !matches!(
            task.state,
            sim::types::WorkerBehavior::DeliveringDisabledUnit { .. }
        ),
        "Hauler should abort DeliveringDisabledUnit when cargo is destroyed"
    );
}

#[test]
fn two_constructors_finishing_demolition_despawn_and_refund_once() {
    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(200),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-500.0, -250.0);

    // Drain any existing Blue warehouses/hubs or place a fresh Warehouse to measure exact refund
    let (warehouse, smelter, c1, c2) = {
        let mut commands = app.world_mut().commands();
        let wh = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            base + Vec2::new(-120.0, 0.0),
        );
        let sm = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Smelter,
            base,
        );
        let con1 = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Constructor,
            base + Vec2::new(35.0, 0.0),
        );
        let con2 = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Constructor,
            base + Vec2::new(-35.0, 0.0),
        );
        (wh, sm, con1, con2)
    };
    app.world_mut().flush();

    // Mark smelter almost done demolishing (with prior salvage already extracted)
    // and assign both constructors directly to it.
    let demo_dur = cfg.health.demolition_time;
    let total_refund =
        BuildingKind::Smelter.stats(&cfg).metal_cost * cfg.health.demolition_refund_fraction;
    let prior_progress = demo_dur - 0.05;
    let prior_extracted = total_refund * (prior_progress / demo_dur);
    let expected_remaining = total_refund - prior_extracted;
    app.world_mut()
        .entity_mut(smelter)
        .insert(sim::types::DemolitionOrder {
            progress: prior_progress,
            duration: demo_dur,
            refund_extracted: prior_extracted,
            copper_wire_refund_extracted: 0.0,
        });
    for con in [c1, c2] {
        app.world_mut()
            .entity_mut(con)
            .get_mut::<sim::types::WorkerTask>()
            .unwrap()
            .state = sim::types::WorkerBehavior::Demolishing(smelter);
    }

    // Measure total Blue warehouse metal before demolition
    let wh_metal_before = app
        .world()
        .entity(warehouse)
        .get::<sim::types::Inventory>()
        .unwrap()
        .amount(sim::types::ResourceKind::Metal);

    // Single tick where both constructors are demolishing `smelter` simultaneously
    app.update();

    assert!(
        app.world().get_entity(smelter).is_err(),
        "Demolished smelter should be despawned"
    );
    // No magic teleport: Warehouse metal must NOT jump immediately; remaining salvage goes
    // into Constructor inventories exactly once (not duplicated by the second constructor).
    let wh_metal_immediately = app
        .world()
        .entity(warehouse)
        .get::<sim::types::Inventory>()
        .unwrap()
        .amount(sim::types::ResourceKind::Metal);
    assert!(
        (wh_metal_immediately - wh_metal_before).abs() < 0.01,
        "Demolition must not magically teleport metal to Warehouse (before={wh_metal_before:.2}, immediate={wh_metal_immediately:.2})"
    );
    let ctor_metal: f32 = [c1, c2]
        .iter()
        .map(|&e| {
            app.world()
                .entity(e)
                .get::<sim::types::Inventory>()
                .unwrap()
                .amount(sim::types::ResourceKind::Metal)
        })
        .sum();
    assert!(
        (ctor_metal - expected_remaining).abs() < 0.05,
        "Remaining salvage should enter Constructor inventories exactly once ({expected_remaining:.2}), got {ctor_metal:.2}"
    );

    // Let Constructors physically haul the salvaged Metal to the Warehouse
    for _ in 0..30 {
        app.update();
    }
    let wh_metal_after = app
        .world()
        .entity(warehouse)
        .get::<sim::types::Inventory>()
        .unwrap()
        .amount(sim::types::ResourceKind::Metal);
    let gained = wh_metal_after - wh_metal_before;
    assert!(
        (gained - expected_remaining).abs() < 0.05,
        "Constructors should physically deposit exact salvaged metal ({expected_remaining:.2}), got {gained:.2} (warehouse={warehouse:?})"
    );
}

#[test]
fn fractional_hub_metal_deficit_does_not_freeze_transports_at_warehouse() {
    use sim::types::{FactoryRecipe, FactoryState, Inventory, ResourceKind};

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    // Use 60fps-like frame time (16ms -> xfer_budget = 0.4) to exercise streamed transfer edges
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(16),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();

    // Find Blue Hub, deploy it, set Metal to 21.95 (0.05 short of Transport's 22m cost), and queue 1 Transport
    let (blue_hub, hub_pos) = {
        let mut q = app
            .world_mut()
            .query::<(Entity, &Faction, &Drone, &Transform)>();
        q.iter(app.world())
            .find(|(_, f, d, _)| **f == Faction::Blue && d.kind == DroneKind::Hub)
            .map(|(e, _, _, tf)| (e, tf.translation.truncate()))
            .expect("Blue Hub should exist")
    };
    {
        let mut e = app.world_mut().entity_mut(blue_hub);
        let mut hs = e.get_mut::<HubState>().unwrap();
        hs.mode = HubMode::Building;
        hs.build_queue.push_back(DroneKind::Worker);
        let mut inv = e.get_mut::<Inventory>().unwrap();
        inv.take(ResourceKind::Metal, 9999.0);
        inv.add_unfiltered(ResourceKind::Metal, cfg.drones.worker.metal_cost - 0.05);
    }

    // Spawn Warehouse stocked with Metal & Battery Packs, two powered Factories, and 2 Workers at Warehouse
    // (spaced cleanly for the 2x2 Warehouse/PowerPlant and 3x2 Factory grid footprints)
    let wh_pos = hub_pos + Vec2::new(-200.0, 40.0);
    let (wh, ammo_fac, drone_fac) = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::PowerPlant,
            hub_pos + Vec2::new(-80.0, -120.0),
        );
        let wh = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            wh_pos,
        );
        let af = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            hub_pos + Vec2::new(-220.0, -160.0),
        );
        let df = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            hub_pos + Vec2::new(60.0, -240.0),
        );
        let w1 = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            wh_pos + Vec2::new(56.0, 0.0),
        );
        let w2 = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            wh_pos + Vec2::new(56.0, -24.0),
        );
        commands.entity(w1).insert(sim::types::WorkerFocus {
            transport: true,
            ..Default::default()
        });
        commands.entity(w2).insert(sim::types::WorkerFocus {
            transport: true,
            ..Default::default()
        });
        (wh, af, df)
    };
    app.world_mut().flush();

    {
        let mut inv = app.world_mut().entity_mut(wh);
        let mut inv = inv.get_mut::<Inventory>().unwrap();
        inv.add_unfiltered(ResourceKind::Metal, 120.0);
        inv.add_unfiltered(ResourceKind::BatteryPack, 10.0);
    }
    {
        let mut fe = app.world_mut().entity_mut(ammo_fac);
        let mut fs = fe.get_mut::<FactoryState>().unwrap();
        fs.selected = Some(FactoryRecipe::Ammo(ResourceKind::LightAmmo));
        fs.active = Some(FactoryRecipe::Ammo(ResourceKind::LightAmmo));
    }
    {
        let mut fe = app.world_mut().entity_mut(drone_fac);
        let mut fs = fe.get_mut::<FactoryState>().unwrap();
        fs.selected = Some(FactoryRecipe::Drone(DroneKind::Transport));
        fs.active = Some(FactoryRecipe::Drone(DroneKind::Transport));
    }

    // Run ~28 seconds of 60fps ticks (generalist Workers move at 75% open-terrain speed and carry 20 per trip)
    for _ in 0..1700 {
        app.update();
    }

    // Hub should have received the remaining metal and started/completed the queued Worker
    let hub_started_or_done = {
        let e = app.world().entity(blue_hub);
        let hs = e.get::<HubState>().unwrap();
        let met = e.get::<Inventory>().unwrap().amount(ResourceKind::Metal);
        hs.build_queue.is_empty()
            || hs.production_progress > 0.0
            || met >= cfg.drones.worker.metal_cost
    };
    assert!(
        hub_started_or_done,
        "Hub should have received the fractional metal deficit and begun building its queued Transport"
    );

    // Both Factories should have been supplied from the Warehouse (not starved by an infinite Hub abort loop)
    let ammo_fac_inv = app.world().entity(ammo_fac).get::<Inventory>().unwrap();
    let ammo_supplied = ammo_fac_inv.amount(ResourceKind::Metal) > 0.0
        || ammo_fac_inv.amount(ResourceKind::LightAmmo) > 0.0;
    assert!(
        ammo_supplied,
        "Ammo Factory should receive Metal from Warehouse"
    );

    let (drone_fac_metal, drone_fac_bat) = {
        let inv = app.world().entity(drone_fac).get::<Inventory>().unwrap();
        (
            inv.amount(ResourceKind::Metal),
            inv.amount(ResourceKind::BatteryPack),
        )
    };
    let transports_built = app
        .world_mut()
        .query::<(&Faction, &Drone)>()
        .iter(app.world())
        .filter(|(f, d)| **f == Faction::Blue && d.kind == DroneKind::Transport)
        .count();
    let drone_supplied = transports_built > 0 || (drone_fac_metal > 0.0 && drone_fac_bat >= 1.0);
    assert!(
        drone_supplied,
        "Drone Factory should receive Metal and Battery Packs from Warehouse (metal={drone_fac_metal:.1}, bat={drone_fac_bat:.1}, transports={transports_built})",
    );
}

#[test]
fn supply_drone_delivers_battery_packs_to_light_and_tanker_refuels_heavy() {
    use sim::types::{CombatUnit, FluidKind, FluidStorage, Fuel, Inventory, Power, ResourceKind};

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-1800.0, 1400.0);
    common::clear_procedural_terrain_near(&mut app, base, 500.0);

    let (cache, tank, supply, tanker, light, heavy) = {
        let mut commands = app.world_mut().commands();
        let sc = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::SupplyCache,
            base,
        );
        let tk_bldg = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::StorageTank,
            base + Vec2::new(0.0, 140.0),
        );
        let sd = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Supply,
            base + Vec2::new(40.0, 0.0),
        );
        let tk = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Tanker,
            base + Vec2::new(40.0, 140.0),
        );
        let lc = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            base + Vec2::new(260.0, 0.0),
        );
        let hc = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::HeavyCombat,
            base + Vec2::new(260.0, 140.0),
        );
        (sc, tk_bldg, sd, tk, lc, hc)
    };
    app.world_mut().flush();

    // Stock SupplyCache with BatteryPacks + LightAmmo, and StorageTank with Diesel
    {
        let mut sc_e = app.world_mut().entity_mut(cache);
        let mut inv = sc_e.get_mut::<Inventory>().unwrap();
        inv.add(ResourceKind::BatteryPack, 5.0);
        inv.add(ResourceKind::LightAmmo, 80.0);
    }
    app.world_mut()
        .entity_mut(tank)
        .get_mut::<FluidStorage>()
        .unwrap()
        .add(FluidKind::Diesel, 200.0);

    // Offline LightCombat (Power=0) + low LightAmmo; stranded HeavyCombat (Fuel=0)
    let max_light_p = cfg.drones.light_combat.max_power;
    let max_heavy_f = cfg.drones.heavy_combat.max_power;
    {
        let mut e = app.world_mut().entity_mut(light);
        e.get_mut::<Power>().unwrap().current = 0.0;
        let mut c = e.get_mut::<CombatUnit>().unwrap();
        c.ready_to_deploy = true;
        c.ammo = 4.0;
    }
    {
        let mut e = app.world_mut().entity_mut(heavy);
        e.get_mut::<Fuel>().unwrap().current = 0.0;
        let mut c = e.get_mut::<CombatUnit>().unwrap();
        c.ready_to_deploy = true;
        c.ammo = c.max_ammo;
    }

    for _ in 0..160 {
        app.update();
    }

    let light_power = app.world().entity(light).get::<Power>().unwrap().current;
    let light_ammo = app.world().entity(light).get::<CombatUnit>().unwrap().ammo;
    let heavy_fuel = app.world().entity(heavy).get::<Fuel>().unwrap().current;
    let _ = (supply, tanker);
    assert!(
        light_power >= max_light_p * 0.75,
        "Supply Drone should deliver Battery Pack to offline LightCombat (got {light_power:.1}/{max_light_p:.1})"
    );
    assert!(
        light_ammo > 15.0,
        "Supply Drone should also resupply LightAmmo (got {light_ammo:.1})"
    );
    assert!(
        heavy_fuel >= max_heavy_f * 0.75,
        "Tanker Drone should load Diesel and refuel stranded HeavyCombat's Fuel (got {heavy_fuel:.1}/{max_heavy_f:.1})"
    );
}

#[test]
fn transport_delivers_metal_to_queued_construction_site_and_constructor_builds_it() {
    use sim::types::{Building, ConstructionSite, Inventory, ResourceKind};

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let mut queue_counter = BuildQueueCounter::default();

    // Despawn Blue's starting non-hub drones so only our Transport and later Constructor act
    let old_blue_workers: Vec<Entity> = app
        .world_mut()
        .query_filtered::<(Entity, &Faction), (With<Drone>, Without<HubState>)>()
        .iter(app.world())
        .filter(|(_, f)| **f == Faction::Blue)
        .map(|(e, _)| e)
        .collect();
    for e in old_blue_workers {
        app.world_mut().despawn(e);
    }

    let base = Vec2::new(-1600.0, -900.0);
    let wh_pos = base + Vec2::new(-120.0, 0.0);
    let site_pos = base + Vec2::new(120.0, 0.0);
    let (wh, site, _transport) = {
        let mut commands = app.world_mut().commands();
        let wh = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            wh_pos,
        );
        let site = sim::map::spawn_construction_site(
            &mut commands,
            &cfg,
            &mut queue_counter,
            Faction::Blue,
            BuildingKind::SupplyCache,
            site_pos,
        );
        let transport = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            wh_pos + Vec2::new(60.0, 0.0),
        );
        commands.entity(transport).insert(sim::types::WorkerFocus {
            transport: true,
            ..Default::default()
        });
        (wh, site, transport)
    };
    app.world_mut().flush();
    app.insert_resource(queue_counter);

    app.world_mut()
        .entity_mut(wh)
        .get_mut::<Inventory>()
        .unwrap()
        .add_unfiltered(ResourceKind::Metal, 100.0);

    let site_cost = cfg.buildings.supply_cache.metal_cost;

    // Tick without any Constructor: Worker (transport focus, cap 20) fetches Metal in 2 trips and delivers all 25 to the site
    for _ in 0..340 {
        app.update();
    }

    let delivered = app
        .world()
        .entity(site)
        .get::<ConstructionSite>()
        .expect("Site should remain a ConstructionSite until a Constructor builds it")
        .metal_delivered;
    assert!(
        delivered >= site_cost - 0.01,
        "Transport should deliver all {site_cost:.0} Metal to queued site (got {delivered:.1})"
    );

    // Now spawn a Constructor with 0 Metal right near the site (and empty the Warehouse so it cannot fetch!)
    app.world_mut()
        .entity_mut(wh)
        .get_mut::<Inventory>()
        .unwrap()
        .take(ResourceKind::Metal, 1000.0);
    {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Constructor,
            site_pos + Vec2::new(50.0, 0.0),
        );
    }
    app.world_mut().flush();

    for _ in 0..160 {
        app.update();
    }

    let completed_sc = app
        .world_mut()
        .query::<(&Faction, &Building)>()
        .iter(app.world())
        .any(|(f, b)| *f == Faction::Blue && b.kind == BuildingKind::SupplyCache);
    assert!(
        completed_sc,
        "Constructor should complete the pre-supplied SupplyCache site without fetching any Metal"
    );
}

#[test]
fn supply_drone_has_dedicated_battery_pack_storage_isolated_from_ammo() {
    use sim::types::{Inventory, ResourceKind};

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-1800.0, -1400.0);

    let (depot, wh, supply) = {
        let mut commands = app.world_mut().commands();
        let ad = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::AmmoDepot,
            base,
        );
        let wh = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            base + Vec2::new(140.0, 0.0),
        );
        let sd = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Supply,
            base + Vec2::new(50.0, 0.0),
        );
        (ad, wh, sd)
    };
    app.world_mut().flush();

    // Verify Supply Drone spawns with dedicated BatteryPack storage separate from ammo cargo
    {
        let inv = app.world().entity(supply).get::<Inventory>().unwrap();
        assert_eq!(inv.general_capacity(), cfg.drones.supply.storage_capacity);
        assert_eq!(
            inv.dedicated_capacity(ResourceKind::BatteryPack),
            cfg.drones.supply.battery_pack_capacity
        );
    }

    // Stock AmmoDepot with only LightAmmo and Warehouse with only BatteryPacks
    {
        let mut e = app.world_mut().entity_mut(depot);
        e.get_mut::<Inventory>()
            .unwrap()
            .add(ResourceKind::LightAmmo, 250.0);
    }
    {
        let mut e = app.world_mut().entity_mut(wh);
        e.get_mut::<Inventory>()
            .unwrap()
            .add(ResourceKind::BatteryPack, 25.0);
    }

    // Run ~16 seconds so Supply Drone fills its full ammo bay at AmmoDepot AND then fills
    // its dedicated BatteryPack bay at Warehouse without ammo blocking battery packs.
    for _ in 0..160 {
        app.update();
    }

    let inv = app.world().entity(supply).get::<Inventory>().unwrap();
    let ammo = inv.amount(ResourceKind::LightAmmo);
    let packs = inv.amount(ResourceKind::BatteryPack);
    assert!(
        ammo >= cfg.drones.supply.storage_capacity - 0.5,
        "Supply Drone should fill its full ammo cargo ({:.0}), got {ammo:.1}",
        cfg.drones.supply.storage_capacity
    );
    assert!(
        packs >= cfg.drones.supply.battery_pack_capacity - 0.05,
        "Supply Drone should fill its dedicated BatteryPack bay ({:.0}) even with full ammo, got {packs:.1}",
        cfg.drones.supply.battery_pack_capacity
    );
}

#[test]
fn factory_evacuates_unused_resources_and_only_requests_current_recipe_inputs() {
    use sim::types::{
        FactoryRecipe, FactoryState, Inventory, ResourceKind, WorkerBehavior, WorkerTask,
    };

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-1400.0, 1400.0);
    common::clear_procedural_terrain_near(&mut app, base, 500.0);
    app.update();

    // Despawn starting Blue Worker so only the local test Worker services this isolated setup
    let starting_workers: Vec<Entity> = app
        .world_mut()
        .query::<(Entity, &Faction, &Drone)>()
        .iter(app.world())
        .filter(|(_, f, d)| **f == Faction::Blue && d.kind != DroneKind::Hub)
        .map(|(e, _, _)| e)
        .collect();
    for e in starting_workers {
        app.world_mut().entity_mut(e).despawn();
    }

    // 1. LightAmmo Factory with leftover BatteryPacks -> Worker moves BatteryPacks to Warehouse
    let (ammo_fac, idle_fac, wh, transport) = {
        let mut commands = app.world_mut().commands();
        let af = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            base,
        );
        let idf = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            base + Vec2::new(240.0, 0.0),
        );
        let wh = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            base + Vec2::new(120.0, 120.0),
        );
        let tr = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            base + Vec2::new(60.0, 60.0),
        );
        commands.entity(tr).insert(sim::types::WorkerFocus {
            transport: true,
            ..Default::default()
        });
        (af, idf, wh, tr)
    };
    app.world_mut().flush();

    {
        let mut fe = app.world_mut().entity_mut(ammo_fac);
        let mut fs = fe.get_mut::<FactoryState>().unwrap();
        fs.selected = Some(FactoryRecipe::Ammo(ResourceKind::LightAmmo));
        fs.active = Some(FactoryRecipe::Ammo(ResourceKind::LightAmmo));
        let mut inv = fe.get_mut::<Inventory>().unwrap();
        inv.add_unfiltered(ResourceKind::Metal, 60.0);
        inv.add_unfiltered(ResourceKind::BatteryPack, 6.0);
    }
    {
        let mut fe = app.world_mut().entity_mut(idle_fac);
        let mut fs = fe.get_mut::<FactoryState>().unwrap();
        fs.selected = None;
        fs.active = None;
    }
    {
        let mut we = app.world_mut().entity_mut(wh);
        let mut inv = we.get_mut::<Inventory>().unwrap();
        inv.add_unfiltered(ResourceKind::Metal, 100.0);
        inv.add_unfiltered(ResourceKind::ArmorPlate, 10.0);
    }

    // Tick ~12 seconds: leftover BatteryPacks leave ammo_fac for wh, and idle_fac receives nothing
    for _ in 0..120 {
        app.update();
    }

    let ammo_fac_packs = app
        .world()
        .entity(ammo_fac)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::BatteryPack);
    let wh_packs = app
        .world()
        .entity(wh)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::BatteryPack);
    assert!(
        ammo_fac_packs < 0.1,
        "LightAmmo Factory should have its unused BatteryPacks picked up (remaining={ammo_fac_packs:.1})"
    );
    assert!(
        wh_packs >= 5.9,
        "Unused BatteryPacks from LightAmmo Factory should be moved to Warehouse (wh_packs={wh_packs:.1})"
    );

    let idle_total = app
        .world()
        .entity(idle_fac)
        .get::<Inventory>()
        .unwrap()
        .total();
    assert!(
        idle_total < 0.1,
        "Idle Factory must not receive Metal, ArmorPlates, or BatteryPacks (got total={idle_total:.1})"
    );

    // 2. Leftover Metal inside an Idle Factory is also picked up and moved to Warehouse
    {
        let mut fe = app.world_mut().entity_mut(idle_fac);
        fe.get_mut::<Inventory>()
            .unwrap()
            .add_unfiltered(ResourceKind::Metal, 30.0);
    }
    for _ in 0..120 {
        app.update();
    }
    let idle_metal_after = app
        .world()
        .entity(idle_fac)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Metal);
    assert!(
        idle_metal_after < 0.1,
        "Idle Factory should evacuate leftover Metal (remaining={idle_metal_after:.1})"
    );

    // 3. In-flight delivery of BatteryPacks to a Factory switched to LightAmmo must abort and reroute to Warehouse
    {
        let mut te = app.world_mut().entity_mut(transport);
        let mut tinv = te.get_mut::<Inventory>().unwrap();
        for &rk in &ResourceKind::ALL {
            tinv.take(rk, 999.0);
        }
        tinv.add_unfiltered(ResourceKind::BatteryPack, 3.0);
        te.get_mut::<WorkerTask>().unwrap().state = WorkerBehavior::TransportDeliver {
            dest: ammo_fac,
            resource: ResourceKind::BatteryPack,
        };
    }
    for _ in 0..120 {
        app.update();
    }
    let ammo_fac_packs_after = app
        .world()
        .entity(ammo_fac)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::BatteryPack);
    let wh_packs_after = app
        .world()
        .entity(wh)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::BatteryPack);
    assert!(
        ammo_fac_packs_after < 0.1,
        "In-flight BatteryPack delivery to LightAmmo Factory must abort (got {ammo_fac_packs_after:.1})"
    );
    assert!(
        wh_packs_after >= 8.9,
        "Aborted BatteryPacks should reroute to Warehouse (got {wh_packs_after:.1})"
    );
}

#[test]
fn assigned_miner_advances_to_next_tile_in_same_patch_when_first_tile_depletes() {
    use sim::types::{MinerAssignment, OreDeposit};

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-1400.0, -1400.0);
    let patch_id = 999u32;

    let (tile1, tile2, miner) = {
        let mut commands = app.world_mut().commands();
        let t1 = sim::map::spawn_ore_deposit_in_patch(&mut commands, &cfg, base, 10.0, patch_id);
        let t2 = sim::map::spawn_ore_deposit_in_patch(
            &mut commands,
            &cfg,
            base + Vec2::new(cfg.map.build_grid_size, 0.0),
            500.0,
            patch_id,
        );
        let _smelter = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Smelter,
            base + Vec2::new(0.0, 120.0),
        );
        let m = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Miner,
            base + Vec2::new(-20.0, 0.0),
        );
        commands
            .entity(m)
            .insert(MinerAssignment { ore_deposit: t1 });
        (t1, t2, m)
    };
    app.world_mut().flush();

    // Run ~6 seconds: tile1 (10 ore) depletes and Miner automatically advances to tile2 in same patch
    for _ in 0..60 {
        app.update();
    }

    let rem1 = app
        .world()
        .entity(tile1)
        .get::<OreDeposit>()
        .unwrap()
        .remaining;
    let rem2 = app
        .world()
        .entity(tile2)
        .get::<OreDeposit>()
        .unwrap()
        .remaining;
    let assigned_now = app
        .world()
        .entity(miner)
        .get::<MinerAssignment>()
        .map(|a| a.ore_deposit);

    assert!(rem1 <= 0.05, "Tile 1 should be depleted (got {rem1:.1})");
    assert!(
        rem2 < 495.0,
        "Tile 2 in the same patch should now be mined independently (got {rem2:.1})"
    );
    assert_eq!(
        assigned_now,
        Some(tile2),
        "MinerAssignment should auto-advance to tile 2 in the same patch"
    );
}

#[test]
fn transport_line_snaps_charges_blocks_pushing_and_delivers_directed_warehouse_to_warehouse() {
    use sim::logistics::lines::project_onto_line;
    use sim::map::{
        build_grid_to_world, build_transport_line_cells, spawn_completed_building,
        spawn_completed_transport_line_tile, spawn_drone,
    };
    use sim::types::{Inventory, Power, PowerStatus, ResourceKind, TransportAssignment};

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    app.update();

    // Enable the preserved electrified-rail power settings for this test so we continue
    // verifying power conduction + rail recharging alongside default unpowered lines.
    {
        let mut cfg_res = app.world_mut().resource_mut::<GameConfig>();
        cfg_res.buildings.transport_line.power_draw = 1.5;
        cfg_res.buildings.transport_line.recharge_rate = 25.0;
    }
    let cfg = app.world().resource::<GameConfig>().clone();
    let grid = cfg.map.build_grid_size;

    // Build a directed L-shaped 1x1 Transport Line (line_id = 7) far from starting entities:
    // Start (-10, 12) -> (-5, 12) -> End (-5, 15) (9 tiles total)
    let waypoints = [(-10, 12), (-5, 12), (-5, 15)];
    let cells = build_transport_line_cells(&waypoints, None);
    assert_eq!(cells.len(), 9);
    let tile_world_pts: Vec<Vec2> = cells
        .iter()
        .map(|&(gx, gy)| build_grid_to_world(gx, gy, &cfg))
        .collect();

    // Source Warehouse (2x2) flush west of start tile (-10, 12)
    let wh_src_pos = Vec2::new(-11.0 * grid, 13.0 * grid);
    // Destination Warehouse (2x2) flush north of end tile (-5, 15)
    let wh_dst_pos = Vec2::new(-5.0 * grid, 17.0 * grid);
    // PowerPlant + PowerPole near ONLY the start end of the line (electrifies whole line via conduction)
    let plant_pos = Vec2::new(-11.0 * grid, 7.0 * grid);
    common::clear_procedural_terrain_near(&mut app, wh_src_pos, 600.0);
    common::spawn_supplied_power_grid(
        &mut app,
        Faction::Blue,
        plant_pos,
        &[Vec2::new(-10.5 * grid, 10.5 * grid)],
    );

    let (wh_src, wh_dst, line_tiles, t1, t2, heavy) = {
        let mut commands = app.world_mut().commands();
        let wh_src = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            wh_src_pos,
        );
        let wh_dst = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            wh_dst_pos,
        );
        let mut tiles = Vec::new();
        for (order, &cell) in cells.iter().enumerate() {
            tiles.push(spawn_completed_transport_line_tile(
                &mut commands,
                &cfg,
                Faction::Blue,
                7,
                order,
                cell,
            ));
        }
        // Assigned transporter starts on tile 2 with low power (20%)
        let t1 = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Transport,
            tile_world_pts[2],
        );
        commands
            .entity(t1)
            .insert(TransportAssignment { line_id: 7 });

        // Second transporter also attempts to claim the same line_id = 7 -> must be stripped (max 1/line)
        let t2 = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Transport,
            tile_world_pts[4] + Vec2::new(0.0, 50.0),
        );
        commands
            .entity(t2)
            .insert(TransportAssignment { line_id: 7 });

        // Heavy Combat drone colliding right into t1 -> must NOT push t1 off the rail!
        let heavy = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::HeavyCombat,
            tile_world_pts[2] + Vec2::new(0.0, 5.0),
        );
        (wh_src, wh_dst, tiles, t1, t2, heavy)
    };
    app.world_mut().flush();

    // Seed Source Warehouse with Metal + Ore; filter Dest Warehouse to ONLY accept Metal,
    // and place BatteryPacks in Dest Warehouse (must NEVER move backward to Source!)
    {
        let mut src_inv = app.world_mut().get_mut::<Inventory>(wh_src).unwrap();
        src_inv.add_unfiltered(ResourceKind::Metal, 40.0);
        src_inv.add_unfiltered(ResourceKind::Ore, 40.0);
    }
    {
        let mut dst_inv = app.world_mut().get_mut::<Inventory>(wh_dst).unwrap();
        // Accept Metal & BatteryPack (reject Ore), and seed BatteryPacks in Dest Warehouse:
        // BatteryPacks must NEVER flow backward End -> Start along the directed line!
        dst_inv.set_allowed_slice(&[ResourceKind::Metal, ResourceKind::BatteryPack]);
        dst_inv.add_unfiltered(ResourceKind::BatteryPack, 10.0);
    }
    // Drain t1's power down to 20% so we can verify the electrified rail charges it without leaving
    let initial_power = {
        let mut p = app.world_mut().get_mut::<Power>(t1).unwrap();
        p.current = p.max * 0.20;
        p.current
    };

    // Run 12 seconds of sim (240 ticks @ 50ms) and verify rail locking on EVERY tick
    for tick in 0..240 {
        app.update();
        let pos1 = app
            .world()
            .entity(t1)
            .get::<Transform>()
            .unwrap()
            .translation
            .truncate();
        let (_, _, dist_from_rail) = project_onto_line(&tile_world_pts, pos1, grid);
        assert!(
            dist_from_rail <= 1.0,
            "Tick {tick}: rail-bound Transport Drone drifted off the line (dist={dist_from_rail:.2}, pos={pos1:?})"
        );
        if tick == 0 {
            let hpos = app
                .world()
                .entity(heavy)
                .get::<Transform>()
                .unwrap()
                .translation
                .truncate();
            assert!(
                hpos.distance(pos1) > 10.0,
                "Heavy drone should be pushed aside by rail-locked Transport Drone"
            );
        }
    }

    // 1. Every tile of the line conducted power cleanly
    for &te in &line_tiles {
        let eff = app
            .world()
            .entity(te)
            .get::<PowerStatus>()
            .unwrap()
            .efficiency;
        assert!(
            eff >= 0.99,
            "Electrified Transport Line tile should conduct 100% power across the whole line (got {eff:.2})"
        );
    }

    // 2. Strict 1-transporter-per-line exclusivity: only one of (t1, t2) kept line_id = 7
    let assigned_count = [t1, t2]
        .iter()
        .filter(|&&e| {
            app.world()
                .entity(e)
                .get::<TransportAssignment>()
                .is_some_and(|a| a.line_id == 7)
        })
        .count();
    assert_eq!(
        assigned_count, 1,
        "Only one Transport Drone may remain assigned to a Transport Line at a time"
    );

    // 3. Electrified rail charged t1 well above initial 20% while it worked on the line
    let final_power = app.world().entity(t1).get::<Power>().unwrap().current;
    assert!(
        final_power > initial_power + 40.0,
        "Powered Transport Line should recharge its snapped Transport Drone ({initial_power:.1} -> {final_power:.1})"
    );

    // 4. Directed Warehouse -> Warehouse flow:
    //    - Metal moved Source -> Dest (requested/accepted by Dest)
    //    - Ore stayed in Source (rejected by Dest filter)
    //    - BatteryPack stayed in Dest (never flows backward End -> Start!)
    let (src_metal, src_ore, src_bat) = {
        let inv = app.world().entity(wh_src).get::<Inventory>().unwrap();
        (
            inv.amount(ResourceKind::Metal),
            inv.amount(ResourceKind::Ore),
            inv.amount(ResourceKind::BatteryPack),
        )
    };
    let (dst_metal, dst_ore, dst_bat) = {
        let inv = app.world().entity(wh_dst).get::<Inventory>().unwrap();
        (
            inv.amount(ResourceKind::Metal),
            inv.amount(ResourceKind::Ore),
            inv.amount(ResourceKind::BatteryPack),
        )
    };
    assert!(
        dst_metal >= 35.0 && src_metal <= 5.0,
        "Metal should transfer strictly from Start Warehouse to End Warehouse (src={src_metal:.1}, dst={dst_metal:.1})"
    );
    assert!(
        (src_ore - 40.0).abs() < 0.1 && dst_ore < 0.1,
        "Filtered-out Ore should NOT transfer into Dest Warehouse (src_ore={src_ore:.1}, dst_ore={dst_ore:.1})"
    );
    assert!(
        src_bat < 0.1 && (dst_bat - 10.0).abs() < 0.1,
        "BatteryPacks in End Warehouse must NOT flow backward to Start Warehouse (src_bat={src_bat:.1}, dst_bat={dst_bat:.1})"
    );
}

#[test]
fn deployed_hub_works_as_both_startpoint_and_endpoint_for_transport_lines() {
    use sim::map::{
        build_grid_to_world, build_transport_line_cells, snap_hub_to_grid,
        spawn_completed_building, spawn_completed_transport_line_tile, spawn_drone,
    };
    use sim::types::{
        BodyHalfExtents, HubMode, HubState, Inventory, ResourceKind, TransportAssignment,
        hub_half_extents,
    };

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    app.update();

    // Enable the preserved electrified-rail power settings for this test so we continue
    // verifying power conduction + rail recharging alongside default unpowered lines.
    {
        let mut cfg_res = app.world_mut().resource_mut::<GameConfig>();
        cfg_res.buildings.transport_line.power_draw = 1.5;
        cfg_res.buildings.transport_line.recharge_rate = 25.0;
    }
    let cfg = app.world().resource::<GameConfig>().clone();
    let grid = cfg.map.build_grid_size;

    // Verify Blue Hub starts already deployed in Building mode, grid-snapped with a 2x2 tile footprint
    let (blue_hub, initial_hub_pos, initial_mode, initial_half) = {
        let mut q = app.world_mut().query::<(
            Entity,
            &Faction,
            &Drone,
            &Transform,
            &HubState,
            &BodyHalfExtents,
        )>();
        q.iter(app.world())
            .find(|(_, f, d, ..)| **f == Faction::Blue && d.kind == DroneKind::Hub)
            .map(|(e, _, _, tf, hs, half)| (e, tf.translation.truncate(), hs.mode, half.0))
            .expect("Blue Hub should exist")
    };
    assert_eq!(initial_mode, HubMode::Building);
    assert_eq!(initial_hub_pos, snap_hub_to_grid(initial_hub_pos, &cfg));
    assert_eq!(initial_half, hub_half_extents(&cfg));

    // Place Blue Hub at a clean grid-aligned 2x2 position: (-10*g, 0) -> x in [-11*g, -9*g], y in [-g, +g]
    let hub_pos = Vec2::new(-10.0 * grid, 0.0);
    {
        let mut ent = app.world_mut().entity_mut(blue_hub);
        ent.get_mut::<Transform>().unwrap().translation = hub_pos.extend(2.0);
        let mut hs = ent.get_mut::<HubState>().unwrap();
        // Queue 1 Constructor (25m) so Hub reserves 25m and exposes surplus above 25m
        hs.build_queue.push_back(DroneKind::Constructor);
        let mut inv = ent.get_mut::<Inventory>().unwrap();
        inv.take(ResourceKind::Metal, 9999.0);
        inv.take(ResourceKind::LightAmmo, 9999.0);
        inv.add_unfiltered(ResourceKind::Metal, 80.0);
    }

    // Line #1 (Hub -> East Warehouse): Flush east of Hub's east face (-9*g): cells (-9, 0) -> (-7, 0)
    let east_cells = build_transport_line_cells(&[(-9, 0), (-7, 0)], None);
    let east_wh_pos = Vec2::new(-5.0 * grid, 0.0); // flush east of (-7, 0)

    // Line #2 (West Warehouse -> Hub): Flush west of Hub's west face (-11*g): cells (-14, 0) -> (-12, 0)
    let west_cells = build_transport_line_cells(&[(-14, 0), (-12, 0)], None);
    let west_wh_pos = Vec2::new(-15.0 * grid, 0.0); // flush west of (-14, 0)

    let (east_wh, west_wh) = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::PowerPlant,
            Vec2::new(-10.0 * grid, 4.0 * grid),
        );
        let ewh = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            east_wh_pos,
        );
        let wwh = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            west_wh_pos,
        );
        for (ord, &c) in east_cells.iter().enumerate() {
            spawn_completed_transport_line_tile(&mut commands, &cfg, Faction::Blue, 1, ord, c);
        }
        for (ord, &c) in west_cells.iter().enumerate() {
            spawn_completed_transport_line_tile(&mut commands, &cfg, Faction::Blue, 2, ord, c);
        }
        let t_east = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Transport,
            build_grid_to_world(east_cells[0].0, east_cells[0].1, &cfg),
        );
        commands
            .entity(t_east)
            .insert(TransportAssignment { line_id: 1 });
        let t_west = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Transport,
            build_grid_to_world(west_cells[0].0, west_cells[0].1, &cfg),
        );
        commands
            .entity(t_west)
            .insert(TransportAssignment { line_id: 2 });
        (ewh, wwh)
    };
    app.world_mut().flush();

    // Seed West Warehouse with Metal to feed INTO the Hub (and pause Hub queue after first check)
    app.world_mut()
        .get_mut::<Inventory>(west_wh)
        .unwrap()
        .add_unfiltered(ResourceKind::Metal, 60.0);

    // Step 10 seconds (200 ticks):
    // - Line #1 (Hub -> East Warehouse) hauls surplus Metal OUT of the Hub into East Warehouse
    // - Line #2 (West Warehouse -> Hub) hauls Metal INTO the Hub from West Warehouse
    for _ in 0..200 {
        app.update();
    }

    let east_metal = app
        .world()
        .entity(east_wh)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Metal);
    let west_metal = app
        .world()
        .entity(west_wh)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Metal);
    assert!(
        east_metal > 10.0,
        "Hub as Transport Line startpoint should export surplus Metal to East Warehouse (east_metal={east_metal:.1})"
    );
    assert!(
        west_metal < 50.0,
        "Hub as Transport Line endpoint should receive Metal from West Warehouse (west_metal={west_metal:.1})"
    );
}

#[test]
fn demolition_evacuates_stored_resources_before_salvaging_and_depositing_to_warehouse() {
    use sim::types::{DemolitionOrder, Inventory, ResourceKind};

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-520.0, 240.0);
    common::clear_procedural_terrain_near(&mut app, base, 420.0);

    // Remove starting Blue drones so a single Constructor handles evacuation + demolition cleanly
    let existing_blue_workers: Vec<Entity> = {
        let mut q = app
            .world_mut()
            .query::<(Entity, &Faction, &sim::types::Drone)>();
        q.iter(app.world())
            .filter(|(_, f, d)| **f == Faction::Blue && d.kind != DroneKind::Hub)
            .map(|(e, _, _)| e)
            .collect()
    };
    for e in existing_blue_workers {
        app.world_mut().entity_mut(e).despawn();
    }

    let (warehouse, smelter, ctor) = {
        let mut commands = app.world_mut().commands();
        let wh = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            base + Vec2::new(-120.0, 0.0),
        );
        let sm = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Smelter,
            base,
        );
        let con = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Constructor,
            base + Vec2::new(40.0, 0.0),
        );
        (wh, sm, con)
    };
    app.world_mut().flush();

    // Load Smelter with both Ore and Metal before queueing demolition
    {
        let mut sm_inv = app.world_mut().get_mut::<Inventory>(smelter).unwrap();
        sm_inv.add_unfiltered(ResourceKind::Ore, 20.0);
        sm_inv.add_unfiltered(ResourceKind::Metal, 15.0);
    }
    app.world_mut()
        .entity_mut(smelter)
        .insert(DemolitionOrder::new(cfg.health.demolition_time));

    let expected_refund =
        BuildingKind::Smelter.stats(&cfg).metal_cost * cfg.health.demolition_refund_fraction;

    // Step tick by tick and verify demolition NEVER advances while Smelter still holds resources,
    // and that refunded Metal physically passes through the Constructor's inventory.
    let mut saw_ctor_carrying_salvage = false;
    for _ in 0..240 {
        app.update();
        if let Ok(sm_ref) = app.world().get_entity(smelter) {
            let sm_inv = sm_ref.get::<Inventory>().unwrap();
            let demo = sm_ref.get::<DemolitionOrder>().unwrap();
            if sm_inv.total() > 0.05 {
                assert!(
                    demo.progress <= 0.001,
                    "Demolition must not start while resources remain stored (stored={:.1}, progress={:.2})",
                    sm_inv.total(),
                    demo.progress
                );
            } else if demo.refund_extracted > 1.0 {
                let c_metal = app
                    .world()
                    .entity(ctor)
                    .get::<Inventory>()
                    .unwrap()
                    .amount(ResourceKind::Metal);
                if c_metal > 1.0 {
                    saw_ctor_carrying_salvage = true;
                }
            }
        }
    }

    assert!(
        saw_ctor_carrying_salvage,
        "Salvaged Metal should enter the Constructor's inventory during demolition"
    );
    assert!(
        app.world().get_entity(smelter).is_err(),
        "Smelter should be fully demolished after evacuation and salvage"
    );
    let wh_inv = app.world().entity(warehouse).get::<Inventory>().unwrap();
    assert!(
        (wh_inv.amount(ResourceKind::Ore) - 20.0).abs() < 0.2,
        "All 20 stored Ore should have been evacuated to Warehouse (got {:.2})",
        wh_inv.amount(ResourceKind::Ore)
    );
    assert!(
        (wh_inv.amount(ResourceKind::Metal) - (15.0 + expected_refund)).abs() < 0.2,
        "Warehouse should hold evacuated 15 Metal + {:.1} salvaged Metal (got {:.2})",
        expected_refund,
        wh_inv.amount(ResourceKind::Metal)
    );
}

#[test]
fn demolition_pauses_to_deposit_when_constructor_inventory_fills_up() {
    use sim::types::{DemolitionOrder, Inventory, ResourceKind};

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-520.0, -320.0);

    let existing_blue_workers: Vec<Entity> = {
        let mut q = app
            .world_mut()
            .query::<(Entity, &Faction, &sim::types::Drone)>();
        q.iter(app.world())
            .filter(|(_, f, d)| **f == Faction::Blue && d.kind != DroneKind::Hub)
            .map(|(e, _, _)| e)
            .collect()
    };
    for e in existing_blue_workers {
        app.world_mut().entity_mut(e).despawn();
    }

    // Two Smelters -> 22.5 + 22.5 = 45.0 Metal total refund > Constructor capacity (35.0)
    let (warehouse, sm1, sm2, ctor) = {
        let mut commands = app.world_mut().commands();
        let wh = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            base + Vec2::new(-160.0, 0.0),
        );
        let s1 = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Smelter,
            base,
        );
        let s2 = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Smelter,
            base + Vec2::new(120.0, 0.0),
        );
        let con = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Constructor,
            base + Vec2::new(40.0, 60.0),
        );
        (wh, s1, s2, con)
    };
    app.world_mut().flush();

    for sm in [sm1, sm2] {
        app.world_mut()
            .entity_mut(sm)
            .insert(DemolitionOrder::new(cfg.health.demolition_time));
    }

    let expected_total =
        2.0 * BuildingKind::Smelter.stats(&cfg).metal_cost * cfg.health.demolition_refund_fraction;
    assert!(
        expected_total > cfg.drones.constructor.storage_capacity,
        "Test requires total salvage ({expected_total}) to exceed constructor capacity ({})",
        cfg.drones.constructor.storage_capacity
    );

    let mut saw_mid_demo_deposit = false;
    for _ in 0..300 {
        app.update();
        let sm2_alive = app.world().get_entity(sm2).is_ok();
        let wh_metal = app
            .world()
            .entity(warehouse)
            .get::<Inventory>()
            .unwrap()
            .amount(ResourceKind::Metal);
        if sm2_alive && wh_metal >= 20.0 {
            saw_mid_demo_deposit = true;
        }
    }

    assert!(
        saw_mid_demo_deposit,
        "Constructor should pause mid-demolition to deposit at Warehouse when inventory fills up"
    );
    assert!(app.world().get_entity(sm1).is_err());
    assert!(app.world().get_entity(sm2).is_err());
    let wh_metal = app
        .world()
        .entity(warehouse)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Metal);
    let ctor_metal = app
        .world()
        .entity(ctor)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Metal);
    assert!(
        (wh_metal - expected_total).abs() < 0.2 && ctor_metal < 0.1,
        "All {expected_total:.1} salvaged Metal should be physically deposited in Warehouse (wh={wh_metal:.2}, ctor={ctor_metal:.2})"
    );
}

#[test]
fn cancelled_partial_construction_evacuates_delivered_metal_before_despawning() {
    use sim::types::{ConstructionSite, Inventory, ResourceKind};

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-520.0, 360.0);
    common::clear_procedural_terrain_near(&mut app, base, 420.0);

    let existing_blue_workers: Vec<Entity> = {
        let mut q = app
            .world_mut()
            .query::<(Entity, &Faction, &sim::types::Drone)>();
        q.iter(app.world())
            .filter(|(_, f, d)| **f == Faction::Blue && d.kind != DroneKind::Hub)
            .map(|(e, _, _)| e)
            .collect()
    };
    for e in existing_blue_workers {
        app.world_mut().entity_mut(e).despawn();
    }

    let mut q_counter = sim::types::BuildQueueCounter::default();
    let (warehouse, site, _ctor) = {
        let mut commands = app.world_mut().commands();
        let wh = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            base + Vec2::new(-120.0, 0.0),
        );
        let st = sim::map::spawn_construction_site(
            &mut commands,
            &cfg,
            &mut q_counter,
            Faction::Blue,
            BuildingKind::Factory,
            base,
        );
        let con = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Constructor,
            base + Vec2::new(40.0, 0.0),
        );
        (wh, st, con)
    };
    app.world_mut().flush();

    // Simulate partial construction with 25 Metal already delivered, then cancel it
    {
        let mut cs = app.world_mut().get_mut::<ConstructionSite>(site).unwrap();
        cs.metal_delivered = 25.0;
        cs.work_done = 1.0;
        cs.cancelled = true;
    }

    // After 1 tick, site must still exist (not magically despawned while holding 25 Metal)
    app.update();
    assert!(
        app.world().get_entity(site).is_ok(),
        "Cancelled partial construction site must remain until its delivered Metal is evacuated"
    );

    // Step until Constructor evacuates all 25 Metal to Warehouse and site despawns
    for _ in 0..120 {
        app.update();
    }

    assert!(
        app.world().get_entity(site).is_err(),
        "Cancelled site should despawn once all delivered Metal is evacuated"
    );
    let wh_metal = app
        .world()
        .entity(warehouse)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Metal);
    assert!(
        (wh_metal - 25.0).abs() < 0.2,
        "Constructor should have evacuated all 25 Metal from cancelled site to Warehouse (got {wh_metal:.2})"
    );
}

#[test]
fn offline_transport_toggle_disables_unassigned_hauling_while_keeping_lines_active() {
    use sim::types::{Inventory, ResourceKind, TransportAssignment};

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;

    // Remove starting Blue workers so our test Transport Drone is isolated
    let existing_blue_workers: Vec<Entity> = {
        let mut q = app
            .world_mut()
            .query::<(Entity, &Faction, &sim::types::Drone)>();
        q.iter(app.world())
            .filter(|(_, f, d)| **f == Faction::Blue && d.kind != DroneKind::Hub)
            .map(|(e, _, _)| e)
            .collect()
    };
    for e in existing_blue_workers {
        app.world_mut().entity_mut(e).despawn();
    }

    // Two Warehouses connected by a 2-tile Transport Line (src_wh -> dst_wh)
    let src_pos = Vec2::new(-16.0 * g, 8.0 * g);
    let dst_pos = Vec2::new(-12.0 * g, 8.0 * g);
    common::clear_procedural_terrain_near(&mut app, (src_pos + dst_pos) * 0.5, 420.0);
    let (src_wh, dst_wh, tr) = {
        let mut commands = app.world_mut().commands();
        let sw = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            src_pos,
        );
        let dw = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            dst_pos,
        );
        sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::PowerPlant,
            Vec2::new(-14.0 * g, 11.0 * g),
        );
        sim::map::spawn_completed_transport_line_tile(
            &mut commands,
            &cfg,
            Faction::Blue,
            1,
            0,
            (-15, 8),
        );
        sim::map::spawn_completed_transport_line_tile(
            &mut commands,
            &cfg,
            Faction::Blue,
            1,
            1,
            (-14, 8),
        );
        let td = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Transport,
            Vec2::new(-14.0 * g, 6.0 * g),
        );
        (sw, dw, td)
    };
    app.world_mut().flush();

    // Put Smelter-style demand: src_wh has Metal, and dst_wh is a Smelter needing ScrapMetal
    // (or simpler: put ScrapMetal in src_wh & Ore/ScrapMetal consumer, or a Factory needing Metal!)
    let fac_pos = Vec2::new(-12.0 * g, 12.0 * g);
    let fac = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Smelter,
            fac_pos,
        )
    };
    app.world_mut().flush();

    app.world_mut()
        .get_mut::<Inventory>(src_wh)
        .unwrap()
        .add_unfiltered(ResourceKind::Ore, 40.0);
    app.world_mut()
        .get_mut::<Inventory>(src_wh)
        .unwrap()
        .add_unfiltered(ResourceKind::Metal, 40.0);

    // 1. Unassigned Transport Drone with allow_offline_transport = false must NOT haul Ore to Smelter off-line
    for _ in 0..80 {
        app.update();
    }
    let smelter_ore = app
        .world()
        .entity(fac)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Ore);
    let dst_metal_before = app
        .world()
        .entity(dst_wh)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Metal);
    assert!(
        smelter_ore < 0.01 && dst_metal_before < 0.01,
        "Unassigned transporter must stay off-line idle when allow_offline_transport=false (smelter_ore={smelter_ore:.1}, dst_metal={dst_metal_before:.1})"
    );

    // 2. Assign the transporter to Transport Line #1 -> it snaps and hauls Metal from src_wh -> dst_wh!
    app.world_mut()
        .entity_mut(tr)
        .insert(TransportAssignment { line_id: 1 });
    for _ in 0..100 {
        app.update();
    }
    let dst_metal_after = app
        .world()
        .entity(dst_wh)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Metal);
    assert!(
        dst_metal_after > 10.0,
        "Line-assigned transporter must still haul Metal on Transport Line #1 (dst_metal={dst_metal_after:.1})"
    );
}

#[test]
fn unpowered_line_transport_stops_for_worker_battery_pack_resupply_without_leaving_line() {
    use sim::logistics::lines::project_onto_line;
    use sim::map::{
        build_grid_to_world, spawn_completed_building, spawn_completed_transport_line_tile,
        spawn_drone,
    };
    use sim::types::{
        Inventory, Power, PowerStatus, ResourceKind, TransportAssignment, WorkerBehavior,
        WorkerFocus, WorkerTask,
    };

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    app.update();

    // Remove starting Blue Worker so we isolate our test Worker + Transport Drone
    let starting: Vec<Entity> = app
        .world_mut()
        .query::<(Entity, &Faction, &Drone)>()
        .iter(app.world())
        .filter(|(_, f, d)| **f == Faction::Blue && d.kind != DroneKind::Hub)
        .map(|(e, _, _)| e)
        .collect();
    for e in starting {
        app.world_mut().entity_mut(e).despawn();
    }

    let cfg = app.world().resource::<GameConfig>().clone();
    let grid = cfg.map.build_grid_size;
    assert_eq!(cfg.buildings.transport_line.power_draw, 0.0);
    assert_eq!(cfg.buildings.transport_line.recharge_rate, 0.0);

    // Source Warehouse -> 5-tile UNPOWERED Transport Line (no PowerPlant!) -> Dest Warehouse
    let wh_src_pos = Vec2::new(-12.0 * grid, 12.0 * grid);
    let wh_dst_pos = Vec2::new(-5.0 * grid, 12.0 * grid);
    let cells = [(-11, 12), (-10, 12), (-9, 12), (-8, 12), (-7, 12)];
    let tile_pts: Vec<Vec2> = cells
        .iter()
        .map(|&(gx, gy)| build_grid_to_world(gx, gy, &cfg))
        .collect();

    let (wh_src, wh_dst, bat_cache, line_tiles, tr, worker) = {
        let mut commands = app.world_mut().commands();
        let wh_src = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            wh_src_pos,
        );
        let wh_dst = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            wh_dst_pos,
        );
        let bat_cache = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::SupplyCache,
            Vec2::new(-9.0 * grid, 15.0 * grid),
        );
        let mut tiles = Vec::new();
        for (order, &cell) in cells.iter().enumerate() {
            tiles.push(spawn_completed_transport_line_tile(
                &mut commands,
                &cfg,
                Faction::Blue,
                42,
                order,
                cell,
            ));
        }
        let tr = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Transport,
            tile_pts[2],
        );
        commands
            .entity(tr)
            .insert(TransportAssignment { line_id: 42 });
        let worker = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            Vec2::new(-9.0 * grid, 13.5 * grid),
        );
        commands.entity(worker).insert(WorkerFocus {
            transport: true,
            ..Default::default()
        });
        (wh_src, wh_dst, bat_cache, tiles, tr, worker)
    };
    app.world_mut().flush();

    app.world_mut()
        .get_mut::<Inventory>(wh_src)
        .unwrap()
        .add_unfiltered(ResourceKind::Metal, 60.0);
    app.world_mut()
        .get_mut::<Inventory>(wh_dst)
        .unwrap()
        .set_allowed_slice(&[ResourceKind::Metal]);
    app.world_mut()
        .get_mut::<Inventory>(bat_cache)
        .unwrap()
        .add_unfiltered(ResourceKind::BatteryPack, 5.0);
    let initial_power = {
        let mut p = app.world_mut().get_mut::<Power>(tr).unwrap();
        p.current = p.max * 0.25;
        p.current
    };

    let mut observed_transport_halted_during_delivery = false;
    let mut prev_tr_pos = tile_pts[2];
    for tick in 0..240 {
        app.update();
        let tr_pos = app
            .world()
            .entity(tr)
            .get::<Transform>()
            .unwrap()
            .translation
            .truncate();
        let (_, _, dist_from_rail) = project_onto_line(&tile_pts, tr_pos, grid);
        assert!(
            dist_from_rail <= 1.0,
            "Tick {tick}: low-power Transport Drone must NEVER leave its unpowered line (dist={dist_from_rail:.2})"
        );
        let w_state = app
            .world()
            .entity(worker)
            .get::<WorkerTask>()
            .unwrap()
            .state
            .clone();
        if matches!(w_state, WorkerBehavior::DeliveringBatteryToWorker(t) if t == tr)
            && tr_pos.distance(prev_tr_pos) < 0.05
        {
            observed_transport_halted_during_delivery = true;
        }
        prev_tr_pos = tr_pos;
    }

    // 1. Default unpowered line has 100% efficiency even with zero PowerPlants
    for &te in &line_tiles {
        let eff = app
            .world()
            .entity(te)
            .get::<PowerStatus>()
            .unwrap()
            .efficiency;
        assert!(
            eff >= 0.99,
            "Default unpowered Transport Line should operate at 100% efficiency without PowerPlants (got {eff:.2})"
        );
    }

    // 2. Worker fetched a Battery Pack, Transport halted to receive it, and Transport recharged to high power
    assert!(
        observed_transport_halted_during_delivery,
        "Transport Drone should stop on its line while Worker delivers a Battery Pack"
    );
    let final_power = app.world().entity(tr).get::<Power>().unwrap().current;
    assert!(
        final_power > initial_power + 50.0,
        "Worker should resupply low-power Transport Drone with a Battery Pack ({initial_power:.1} -> {final_power:.1})"
    );
    let dst_metal = app
        .world()
        .entity(wh_dst)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Metal);
    assert!(
        dst_metal > 20.0,
        "Resupplied Transport Drone should haul Metal along its unpowered line (dst_metal={dst_metal:.1})"
    );
}

#[test]
fn manual_mark_for_removal_self_drop_worker_pull_and_transporter_serviced_exclusion() {
    use sim::map::{
        build_grid_to_world, spawn_completed_building, spawn_completed_transport_line_tile,
        spawn_drone,
    };
    use sim::types::{
        Inventory, ResourceKind, TransportAssignment, WorkerBehavior, WorkerFocus, WorkerTask,
    };

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    app.update();

    let starting: Vec<Entity> = app
        .world_mut()
        .query::<(Entity, &Faction, &Drone)>()
        .iter(app.world())
        .filter(|(_, f, d)| **f == Faction::Blue && d.kind != DroneKind::Hub)
        .map(|(e, _, _)| e)
        .collect();
    for e in starting {
        app.world_mut().entity_mut(e).despawn();
    }

    let cfg = app.world().resource::<GameConfig>().clone();
    let grid = cfg.map.build_grid_size;

    // 1. Free-roaming drone (Constructor) with manually marked Ore drops it off itself at a Warehouse
    let wh_dump_pos = Vec2::new(-16.0 * grid, -10.0 * grid);
    let (wh_dump, constructor) = {
        let mut commands = app.world_mut().commands();
        let wh = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            wh_dump_pos,
        );
        let c = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Constructor,
            wh_dump_pos + Vec2::new(100.0, 0.0),
        );
        (wh, c)
    };
    app.world_mut().flush();
    {
        let mut inv = app.world_mut().get_mut::<Inventory>(constructor).unwrap();
        inv.add_unfiltered(ResourceKind::Ore, 10.0);
        inv.toggle_removal_mark(ResourceKind::Ore);
    }
    for _ in 0..80 {
        app.update();
    }
    let c_ore = app
        .world()
        .entity(constructor)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Ore);
    let dump_ore = app
        .world()
        .entity(wh_dump)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Ore);
    assert!(
        c_ore < 0.05 && dump_ore >= 9.9,
        "Free-roaming drone should drop off its own marked cargo (c_ore={c_ore:.1}, dump_ore={dump_ore:.1})"
    );
    assert!(
        !app.world()
            .entity(constructor)
            .get::<Inventory>()
            .unwrap()
            .is_marked_for_removal(ResourceKind::Ore),
        "Removal mark should auto-clear once cargo reaches 0"
    );

    // 2. Line-bound Transport Drone carrying Ore (rejected by line endpoints) + marked for removal:
    //    Transport Drone stays on its line, HALTS while Worker pulls the marked Ore off and dumps it.
    // 3. Also verify Worker does NOT haul routine Metal out of transporter-serviced src_wh,
    //    but DOES remove manually marked Scrap from that same transporter-serviced src_wh!
    let src_wh_pos = Vec2::new(-12.0 * grid, -10.0 * grid);
    let dst_wh_pos = Vec2::new(-7.0 * grid, -10.0 * grid);
    let cells = [(-11, -10), (-10, -10), (-9, -10)];
    let tile_pts: Vec<Vec2> = cells
        .iter()
        .map(|&(gx, gy)| build_grid_to_world(gx, gy, &cfg))
        .collect();

    let (src_wh, dst_wh, tr, worker) = {
        let mut commands = app.world_mut().commands();
        let src_wh = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            src_wh_pos,
        );
        let dst_wh = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            dst_wh_pos,
        );
        for (order, &cell) in cells.iter().enumerate() {
            spawn_completed_transport_line_tile(
                &mut commands,
                &cfg,
                Faction::Blue,
                77,
                order,
                cell,
            );
        }
        let tr = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Transport,
            tile_pts[1],
        );
        commands
            .entity(tr)
            .insert(TransportAssignment { line_id: 77 });
        let worker = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            tile_pts[1] + Vec2::new(0.0, 50.0),
        );
        commands.entity(worker).insert(WorkerFocus {
            transport: true,
            ..Default::default()
        });
        (src_wh, dst_wh, tr, worker)
    };
    app.world_mut().flush();

    // Line endpoints only accept Metal; Transport carries marked Ore (can't self-drop on line!)
    // src_wh has routine Metal + manually marked Scrap.
    app.world_mut()
        .get_mut::<Inventory>(src_wh)
        .unwrap()
        .set_allowed_slice(&[ResourceKind::Metal, ResourceKind::Scrap]);
    app.world_mut()
        .get_mut::<Inventory>(src_wh)
        .unwrap()
        .add_unfiltered(ResourceKind::Scrap, 8.0);
    app.world_mut()
        .get_mut::<Inventory>(src_wh)
        .unwrap()
        .toggle_removal_mark(ResourceKind::Scrap);
    app.world_mut()
        .get_mut::<Inventory>(dst_wh)
        .unwrap()
        .set_allowed_slice(&[ResourceKind::Metal]);
    {
        let mut tr_inv = app.world_mut().get_mut::<Inventory>(tr).unwrap();
        tr_inv.add_unfiltered(ResourceKind::Ore, 12.0);
        tr_inv.toggle_removal_mark(ResourceKind::Ore);
    }

    let mut observed_halted = false;
    let mut prev_tr_pos = tile_pts[1];
    for _ in 0..440 {
        app.update();
        let tr_pos = app
            .world()
            .entity(tr)
            .get::<Transform>()
            .unwrap()
            .translation
            .truncate();
        let w_state = app
            .world()
            .entity(worker)
            .get::<WorkerTask>()
            .unwrap()
            .state
            .clone();
        if matches!(
            w_state,
            WorkerBehavior::PickupFromDrone { source_drone, .. } if source_drone == tr
        ) && tr_pos.distance(prev_tr_pos) < 0.05
        {
            observed_halted = true;
        }
        prev_tr_pos = tr_pos;
    }

    assert!(
        observed_halted,
        "Transport Drone should halt on its line while Worker removes manually marked cargo"
    );
    let tr_ore = app
        .world()
        .entity(tr)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Ore);
    assert!(
        tr_ore < 0.05,
        "Worker should remove marked Ore from line-bound Transport Drone (remaining={tr_ore:.1})"
    );
    let src_scrap = app
        .world()
        .entity(src_wh)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Scrap);
    assert!(
        src_scrap < 0.05,
        "Worker should still remove manually marked Scrap from a transporter-serviced building (remaining={src_scrap:.1})"
    );
    let dump_scrap = app
        .world()
        .entity(wh_dump)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Scrap);
    assert!(
        dump_scrap >= 7.9,
        "Evacuated marked Scrap should be delivered to accepting Warehouse (got {dump_scrap:.1})"
    );

    // 4. Routine work check: add routine Metal to transporter-serviced src_wh and an unserviced Factory needing Metal.
    //    Remove Metal from wh_dump and freeze Transport (disable line whitelist) so ONLY src_wh has Metal:
    //    Worker must NOT pull routine Metal from transporter-serviced src_wh!
    let fac = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            src_wh_pos + Vec2::new(0.0, 140.0),
        )
    };
    app.world_mut().flush();
    {
        let mut fe = app.world_mut().entity_mut(fac);
        let mut fs = fe.get_mut::<sim::types::FactoryState>().unwrap();
        fs.selected = Some(sim::types::FactoryRecipe::Ammo(ResourceKind::LightAmmo));
        fs.active = Some(sim::types::FactoryRecipe::Ammo(ResourceKind::LightAmmo));
    }
    // Empty Blue Hub & wh_dump Metal so src_wh is the ONLY Metal source
    let blue_hubs: Vec<Entity> = app
        .world_mut()
        .query::<(Entity, &Faction, &Drone)>()
        .iter(app.world())
        .filter(|(_, f, d)| **f == Faction::Blue && d.kind == DroneKind::Hub)
        .map(|(e, _, _)| e)
        .collect();
    for h in blue_hubs {
        app.world_mut()
            .get_mut::<Inventory>(h)
            .unwrap()
            .take(ResourceKind::Metal, 9999.0);
    }
    app.world_mut()
        .get_mut::<Inventory>(wh_dump)
        .unwrap()
        .take(ResourceKind::Metal, 9999.0);
    // Drain Transport's power so it stays assigned & configured for Metal without emptying src_wh
    // into dst_wh (keeping src_wh as the sole Metal source on the map).
    app.world_mut()
        .get_mut::<sim::types::Power>(tr)
        .unwrap()
        .current = 0.0;
    app.world_mut()
        .get_mut::<Inventory>(tr)
        .unwrap()
        .set_allowed_slice(&[ResourceKind::Metal]);
    app.world_mut()
        .get_mut::<Inventory>(src_wh)
        .unwrap()
        .add_unfiltered(ResourceKind::Metal, 40.0);

    for _ in 0..80 {
        app.update();
    }
    let fac_metal = app
        .world()
        .entity(fac)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Metal);
    assert!(
        fac_metal < 0.05,
        "Worker must NOT pull line-serviced Metal from upstream src_wh (fac_metal={fac_metal:.1})"
    );
}

#[test]
fn worker_focus_toggles_filter_harvest_transport_and_construction() {
    use sim::map::{
        spawn_completed_building, spawn_construction_site, spawn_drone, spawn_scrap_heap,
    };
    use sim::types::{ConstructionSite, Inventory, ResourceKind, WorkerFocus};

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let starting: Vec<Entity> = app
        .world_mut()
        .query::<(Entity, &Faction, &Drone)>()
        .iter(app.world())
        .filter(|(_, f, d)| **f == Faction::Blue && d.kind != DroneKind::Hub)
        .map(|(e, _, _)| e)
        .collect();
    for e in starting {
        app.world_mut().entity_mut(e).despawn();
    }

    app.world_mut()
        .resource_mut::<sim::fog::FogOfWar>()
        .debug_reveal_all = true;

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-1400.0, -1400.0);
    let mut qc = app
        .world_mut()
        .remove_resource::<BuildQueueCounter>()
        .unwrap();

    let (scrap, wh, fac, site, worker) = {
        let mut commands = app.world_mut().commands();
        let scrap = spawn_scrap_heap(&mut commands, &cfg, base + Vec2::new(-100.0, 0.0), 500.0);
        let wh = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            base + Vec2::new(100.0, 0.0),
        );
        let fac = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            base + Vec2::new(220.0, 0.0),
        );
        let site = spawn_construction_site(
            &mut commands,
            &cfg,
            &mut qc,
            Faction::Blue,
            BuildingKind::Trench,
            base + Vec2::new(0.0, 120.0),
        );
        let worker = spawn_drone(&mut commands, &cfg, Faction::Blue, DroneKind::Worker, base);
        (scrap, wh, fac, site, worker)
    };
    app.world_mut().flush();
    app.insert_resource(qc);

    app.world_mut()
        .get_mut::<Inventory>(wh)
        .unwrap()
        .add_unfiltered(ResourceKind::Metal, 100.0);
    {
        let mut fe = app.world_mut().entity_mut(fac);
        let mut fs = fe.get_mut::<sim::types::FactoryState>().unwrap();
        fs.selected = Some(sim::types::FactoryRecipe::Ammo(ResourceKind::LightAmmo));
        fs.active = Some(sim::types::FactoryRecipe::Ammo(ResourceKind::LightAmmo));
    }

    // 1. Harvest-only focus: harvests Scrap, does NOT deliver Metal to Factory or build Trench site
    *app.world_mut().get_mut::<WorkerFocus>(worker).unwrap() = WorkerFocus {
        harvest: true,
        transport: false,
        construction: false,
    };
    for _ in 0..70 {
        app.update();
    }
    let scrap_rem = app
        .world()
        .entity(scrap)
        .get::<sim::types::ScrapHeap>()
        .unwrap()
        .remaining;
    let site_work = app
        .world()
        .entity(site)
        .get::<ConstructionSite>()
        .unwrap()
        .work_done;
    let fac_metal = app
        .world()
        .entity(fac)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Metal);
    assert!(
        scrap_rem < 495.0,
        "Harvest-focused Worker should harvest Scrap (remaining={scrap_rem:.1})"
    );
    assert!(
        site_work < 0.01 && fac_metal < 0.01,
        "Harvest-focused Worker must ignore Construction and Transport (site_work={site_work:.2}, fac_metal={fac_metal:.1})"
    );

    // 2. Construction-only focus: builds the Trench site!
    app.world_mut()
        .get_mut::<Inventory>(worker)
        .unwrap()
        .take(ResourceKind::Scrap, 999.0);
    app.world_mut()
        .get_mut::<sim::types::WorkerTask>(worker)
        .unwrap()
        .state = sim::types::WorkerBehavior::Idle;
    *app.world_mut().get_mut::<WorkerFocus>(worker).unwrap() = WorkerFocus {
        harvest: false,
        transport: false,
        construction: true,
    };
    for _ in 0..200 {
        app.update();
    }
    assert!(
        app.world().get_entity(site).is_err(),
        "Construction-focused Worker should complete the queued Trench ConstructionSite"
    );
}

#[test]
fn worker_full_of_scrap_does_not_loop_fetching_metal_and_jettisons_marked_cargo_into_pickupable_pile()
 {
    use sim::map::{
        build_grid_to_world, overlaps_box_footprint, spawn_completed_building,
        spawn_construction_site, spawn_drone,
    };
    use sim::types::{Inventory, ResourceKind, ResourcePile, WorkerBehavior, WorkerTask};

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    // Remove starting Blue Worker so we isolate our test Worker
    let starting: Vec<Entity> = app
        .world_mut()
        .query::<(Entity, &Faction, &Drone)>()
        .iter(app.world())
        .filter(|(_, f, d)| **f == Faction::Blue && d.kind != DroneKind::Hub)
        .map(|(e, _, _)| e)
        .collect();
    for e in starting {
        app.world_mut().entity_mut(e).despawn();
    }

    let cfg = app.world().resource::<GameConfig>().clone();
    let grid = cfg.map.build_grid_size;
    let blue_hub_pos = app
        .world_mut()
        .query::<(&Faction, &Drone, &Transform)>()
        .iter(app.world())
        .find(|(f, d, _)| **f == Faction::Blue && d.kind == DroneKind::Hub)
        .map(|(_, _, tf)| tf.translation.truncate())
        .expect("Blue Hub should exist");

    // Full RecyclingPlant (60/60 Scrap, no power so it stays full), queued Warehouse site needing Metal,
    // and a Worker holding 20/20 Scrap right between the Hub and the Warehouse site.
    let mut qc = app
        .world_mut()
        .remove_resource::<BuildQueueCounter>()
        .unwrap();
    let rp_pos = blue_hub_pos + Vec2::new(4.0 * grid, 0.0);
    let site_pos = blue_hub_pos + Vec2::new(-3.0 * grid, 3.0 * grid);
    let (rp, site, worker) = {
        let mut commands = app.world_mut().commands();
        let rp = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::RecyclingPlant,
            rp_pos,
        );
        let site = spawn_construction_site(
            &mut commands,
            &cfg,
            &mut qc,
            Faction::Blue,
            BuildingKind::Warehouse,
            site_pos,
        );
        let worker = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            blue_hub_pos + Vec2::new(-1.5 * grid, 2.0 * grid),
        );
        (rp, site, worker)
    };
    app.world_mut().flush();
    app.insert_resource(qc);

    // Fill RecyclingPlant input to 60/60 Scrap and pause it so no building can accept Scrap yet
    app.world_mut()
        .get_mut::<Inventory>(rp)
        .unwrap()
        .add_unfiltered(ResourceKind::Scrap, 60.0);
    app.world_mut()
        .get_mut::<sim::types::ProductionPaused>(rp)
        .unwrap()
        .0 = true;
    // Fill Worker cargo to 20/20 Scrap
    app.world_mut()
        .get_mut::<Inventory>(worker)
        .unwrap()
        .add_unfiltered(ResourceKind::Scrap, 20.0);

    // 1. Before marking for removal: full-of-Scrap Worker MUST NOT enter FetchingMetalForBuild!
    for tick in 0..20 {
        app.update();
        let st = app
            .world()
            .entity(worker)
            .get::<WorkerTask>()
            .unwrap()
            .state
            .clone();
        assert!(
            !matches!(st, WorkerBehavior::FetchingMetalForBuild { .. }),
            "Tick {tick}: full-cargo Worker must NOT oscillate in FetchingMetalForBuild (state={st:?})"
        );
    }

    // 2. Mark Scrap for removal: with no accepting building available, Worker jettisons Scrap onto
    //    an unoccupied adjacent tile as a ResourcePile, then builds the Warehouse!
    app.world_mut()
        .get_mut::<Inventory>(worker)
        .unwrap()
        .toggle_removal_mark(ResourceKind::Scrap);

    for _ in 0..40 {
        app.update();
    }

    let piles: Vec<(Vec2, ResourcePile)> = app
        .world_mut()
        .query::<(&Transform, &ResourcePile)>()
        .iter(app.world())
        .map(|(tf, p)| (tf.translation.truncate(), *p))
        .collect();
    assert_eq!(
        piles.len(),
        1,
        "Worker should jettison marked Scrap into 1 ResourcePile on the map"
    );
    let (pile_pos, pile) = piles[0];
    assert_eq!(pile.kind, ResourceKind::Scrap);
    assert!(
        (pile.amount - 20.0).abs() < 0.1,
        "Jettisoned Scrap pile should hold all 20 Scrap (got {:.1})",
        pile.amount
    );
    assert_eq!(
        pile_pos,
        build_grid_to_world(pile.cell.0, pile.cell.1, &cfg)
    );
    // Verify pile tile does not overlap Hub, RecyclingPlant, or Warehouse site
    let boxes = [
        (blue_hub_pos, sim::types::hub_half_extents(&cfg)),
        (rp_pos, BuildingKind::RecyclingPlant.half_extents(&cfg)),
        (site_pos, BuildingKind::Warehouse.half_extents(&cfg)),
    ];
    assert!(
        !overlaps_box_footprint(
            pile_pos,
            Vec2::splat(grid * 0.45),
            std::iter::empty(),
            boxes.into_iter(),
        ),
        "Jettisoned ResourcePile must sit on an unoccupied tile"
    );
    assert!(
        app.world()
            .entity(worker)
            .get::<Inventory>()
            .unwrap()
            .amount(ResourceKind::Scrap)
            < 0.05,
        "Worker inventory should be cleared of jettisoned Scrap"
    );

    // 3. Now that the Worker is free, it fetches Metal from the Hub, completes the Warehouse,
    //    and then picks up the jettisoned Scrap pile and delivers it into the new Warehouse!
    for _ in 0..420 {
        app.update();
    }
    assert!(
        app.world().get_entity(site).is_err(),
        "Worker should have finished building the Warehouse after jettisoning Scrap"
    );
    let remaining_piles = app
        .world_mut()
        .query::<&ResourcePile>()
        .iter(app.world())
        .count();
    assert_eq!(
        remaining_piles, 0,
        "Jettisoned Scrap ResourcePile should be picked up and despawned once Warehouse is built"
    );
    let wh_scrap: f32 = app
        .world_mut()
        .query::<(&Faction, &sim::types::Building, &Inventory)>()
        .iter(app.world())
        .filter(|(f, b, _)| **f == Faction::Blue && b.kind == BuildingKind::Warehouse)
        .map(|(_, _, inv)| inv.amount(ResourceKind::Scrap))
        .sum();
    assert!(
        wh_scrap >= 19.9,
        "Picked-up ResourcePile Scrap should arrive inside the completed Warehouse (got {wh_scrap:.1})"
    );
}

#[test]
fn harvester_stops_depositing_wood_when_running_power_plant_is_full() {
    use sim::config::EnemyAiMode;
    use sim::map::{spawn_completed_building, spawn_drone};
    use sim::types::{Inventory, PowerPlantState, ResourceKind, WorkerBehavior, WorkerTask};

    let mut app = common::build_sim_app();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
    }
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-cfg.map.start_x_offset + 420.0, 260.0);
    common::clear_procedural_terrain_near(&mut app, base, 1100.0);

    // Build an active Power Plant (nearly full of Wood: 59.5/60) and a nearby Warehouse
    let pp = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::PowerPlant,
            base,
        )
    };
    let wh = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            base + Vec2::new(160.0, 0.0),
        )
    };
    let harv = {
        let mut commands = app.world_mut().commands();
        spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Harvester,
            base + Vec2::new(0.0, 56.0),
        )
    };
    app.update();

    // Fill Power Plant to 59.8/60 and mark it actively burning Wood (0.4/s -> ~0.02/tick),
    // and place Harvester in `DepositingWood(pp)` carrying 10 Wood.
    {
        let mut pp_inv = app.world_mut().get_mut::<Inventory>(pp).unwrap();
        let cap = pp_inv.capacity;
        pp_inv.add_unfiltered(ResourceKind::Wood, cap - 0.2);
        let mut pp_state = app.world_mut().get_mut::<PowerPlantState>(pp).unwrap();
        pp_state.water_connected = true;
        pp_state.generating = true;
        let mut h_inv = app.world_mut().get_mut::<Inventory>(harv).unwrap();
        h_inv.add_unfiltered(ResourceKind::Wood, 10.0);
        app.world_mut().get_mut::<WorkerTask>(harv).unwrap().state =
            WorkerBehavior::DepositingWood(pp);
    }

    // Within a few ticks, the Power Plant hits 60/60 and the Harvester MUST stop trying to
    // deposit into the full Power Plant (switching away from `DepositingWood(pp)` to the Warehouse).
    for _ in 0..8 {
        // Keep Power Plant simulating active wood burn every tick
        if let Some(mut inv) = app.world_mut().get_mut::<Inventory>(pp) {
            inv.take(ResourceKind::Wood, 0.02);
        }
        app.update();
    }

    let state = app
        .world()
        .entity(harv)
        .get::<WorkerTask>()
        .unwrap()
        .state
        .clone();
    assert!(
        !matches!(state, WorkerBehavior::DepositingWood(e) if e == pp),
        "Harvester must NOT stay stuck in DepositingWood(full_power_plant), got {:?}",
        state
    );

    // Let it finish rerouting the leftover Wood into the Warehouse
    for _ in 0..100 {
        app.update();
    }
    let wh_wood = app
        .world()
        .entity(wh)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Wood);
    assert!(
        wh_wood >= 8.0,
        "Leftover Wood should be rerouted into the Warehouse instead of spoon-feeding a full Power Plant (wh_wood={:.1})",
        wh_wood
    );
}

#[test]
fn transporter_serviced_exclusion_is_per_resource_and_directional() {
    use sim::map::{
        build_grid_to_world, spawn_completed_building, spawn_completed_transport_line_tile,
        spawn_construction_site, spawn_drone,
    };
    use sim::types::{Inventory, Power, ResourceKind, TransportAssignment, WorkerFocus};

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    app.update();

    // Remove starting Blue drones (except Hub) and empty Hub Metal so only our test sources exist
    let starting: Vec<(Entity, DroneKind)> = app
        .world_mut()
        .query::<(Entity, &Faction, &Drone)>()
        .iter(app.world())
        .filter(|(_, f, _)| **f == Faction::Blue)
        .map(|(e, _, d)| (e, d.kind))
        .collect();
    for (e, kind) in starting {
        if kind == DroneKind::Hub {
            let mut hinv = app.world_mut().get_mut::<Inventory>(e).unwrap();
            hinv.take(ResourceKind::Metal, 9999.0);
            hinv.take(ResourceKind::BatteryPack, 9999.0);
        } else {
            app.world_mut().entity_mut(e).despawn();
        }
    }

    let cfg = app.world().resource::<GameConfig>().clone();
    let grid = cfg.map.build_grid_size;

    // Scenario A (exact stall regression):
    // RecyclingPlant -> TransportLine -> Warehouse (whitelisted for Metal/CopperWire/Lead/BatteryPack,
    // EXCLUDING LightAmmo), plus an unlinked AmmoDepot and an off-line Worker.
    let rp_pos = Vec2::new(-18.0 * grid, -10.0 * grid);
    let wh_pos = Vec2::new(-10.5 * grid, -10.0 * grid);
    let depot_pos = Vec2::new(-18.0 * grid, -6.0 * grid);
    common::clear_procedural_terrain_near(&mut app, Vec2::new(-14.0 * grid, -8.0 * grid), 600.0);
    let line_cells = [(-15, -10), (-14, -10), (-13, -10)];
    let tile_pts: Vec<Vec2> = line_cells
        .iter()
        .map(|&(gx, gy)| build_grid_to_world(gx, gy, &cfg))
        .collect();

    let (rp, wh, depot, tr, worker) = {
        let mut commands = app.world_mut().commands();
        let rp = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::RecyclingPlant,
            rp_pos,
        );
        let wh = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            wh_pos,
        );
        let depot = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::AmmoDepot,
            depot_pos,
        );
        for (order, &cell) in line_cells.iter().enumerate() {
            spawn_completed_transport_line_tile(
                &mut commands,
                &cfg,
                Faction::Blue,
                91,
                order,
                cell,
            );
        }
        let tr = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Transport,
            tile_pts[1],
        );
        commands
            .entity(tr)
            .insert(TransportAssignment { line_id: 91 });
        let worker = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            rp_pos + Vec2::new(0.0, 70.0),
        );
        commands.entity(worker).insert(WorkerFocus {
            transport: true,
            ..Default::default()
        });
        (rp, wh, depot, tr, worker)
    };
    app.world_mut().flush();

    // Whitelist Warehouse to exclude LightAmmo
    app.world_mut()
        .get_mut::<Inventory>(wh)
        .unwrap()
        .set_allowed_slice(&[
            ResourceKind::Metal,
            ResourceKind::CopperWire,
            ResourceKind::Lead,
            ResourceKind::BatteryPack,
        ]);
    // Put LightAmmo (NOT serviced by line) AND CopperWire (serviced by line) in RecyclingPlant.
    // Drain tr's power so CopperWire remains in RecyclingPlant if Worker leaves it alone.
    app.world_mut().get_mut::<Power>(tr).unwrap().current = 0.0;
    {
        let mut rp_inv = app.world_mut().get_mut::<Inventory>(rp).unwrap();
        rp_inv.add_unfiltered(ResourceKind::LightAmmo, 20.0);
        rp_inv.add_unfiltered(ResourceKind::CopperWire, 25.0);
    }

    for _ in 0..200 {
        app.update();
    }

    let depot_ammo = app
        .world()
        .entity(depot)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::LightAmmo);
    let rp_copper_wire = app
        .world()
        .entity(rp)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::CopperWire);
    assert!(
        depot_ammo >= 19.0,
        "Worker should haul unserviced LightAmmo from RecyclingPlant to AmmoDepot (depot_ammo={depot_ammo:.1})"
    );
    assert!(
        rp_copper_wire >= 24.9,
        "Worker must NOT pull line-serviced CopperWire from RecyclingPlant (rp_copper_wire={rp_copper_wire:.1})"
    );

    // Scenario B: Downstream Warehouse (end of line) is NOT outbound-serviced for Metal,
    // so Worker CAN pull Metal out of it for a queued Construction Site.
    // Meanwhile, add a second line wh -> wh_end for Metal (tr2 out of fuel): Worker must NOT
    // pull Metal from wh once wh becomes upstream-serviced for Metal (option #1 without #2)!
    let site_pos = Vec2::new(-11.0 * grid, -6.0 * grid);
    let mut qc = sim::types::BuildQueueCounter::default();
    let site = {
        let mut commands = app.world_mut().commands();
        spawn_construction_site(
            &mut commands,
            &cfg,
            &mut qc,
            Faction::Blue,
            BuildingKind::Warehouse,
            site_pos,
        )
    };
    app.world_mut().flush();
    app.world_mut()
        .get_mut::<Inventory>(wh)
        .unwrap()
        .add_unfiltered(ResourceKind::Metal, 20.0);

    for _ in 0..200 {
        app.update();
    }
    let site_metal = app
        .world()
        .entity(site)
        .get::<sim::types::ConstructionSite>()
        .map(|s| s.metal_delivered)
        .unwrap_or(0.0);
    assert!(
        site_metal >= 19.0,
        "Worker should be able to pull Metal from downstream endpoint Warehouse (site_metal={site_metal:.1})"
    );

    // Now connect wh -> wh_end with an assigned Transport Drone for Metal, and queue another site:
    // wh is now upstream-serviced for Metal, so Worker must NOT pull Metal from wh even for a site.
    let wh_end_pos = Vec2::new(-6.0 * grid, -10.0 * grid);
    let line2_cells = [(-10, -10), (-9, -10), (-8, -10)];
    let tile2_pts: Vec<Vec2> = line2_cells
        .iter()
        .map(|&(gx, gy)| build_grid_to_world(gx, gy, &cfg))
        .collect();
    let (wh_end, tr2, site2) = {
        let mut commands = app.world_mut().commands();
        let wh_end = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            wh_end_pos,
        );
        for (order, &cell) in line2_cells.iter().enumerate() {
            spawn_completed_transport_line_tile(
                &mut commands,
                &cfg,
                Faction::Blue,
                92,
                order,
                cell,
            );
        }
        let tr2 = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Transport,
            tile2_pts[1],
        );
        commands
            .entity(tr2)
            .insert(TransportAssignment { line_id: 92 });
        let site2 = spawn_construction_site(
            &mut commands,
            &cfg,
            &mut qc,
            Faction::Blue,
            BuildingKind::Warehouse,
            Vec2::new(-6.0 * grid, -6.0 * grid),
        );
        (wh_end, tr2, site2)
    };
    app.world_mut().flush();
    let _ = wh_end;
    let _ = worker;
    app.world_mut().get_mut::<Power>(tr2).unwrap().current = 0.0;
    app.world_mut()
        .get_mut::<Inventory>(wh)
        .unwrap()
        .add_unfiltered(ResourceKind::Metal, 40.0);

    for _ in 0..80 {
        app.update();
    }
    let site2_metal = app
        .world()
        .entity(site2)
        .get::<sim::types::ConstructionSite>()
        .map(|s| s.metal_delivered)
        .unwrap_or(0.0);
    assert!(
        site2_metal < 0.05,
        "Worker must NOT pull line-serviced Metal from upstream wh even for a Construction Site (site2_metal={site2_metal:.1})"
    );
}

#[test]
fn apc_ferries_distant_multi_squad_lcds_for_one_bg_per_trip_with_batch_wait_and_fires_light_cannon()
{
    use sim::battle_groups::{
        BattleGroupMember, BattleGroupsState, sector_cell_center, sector_cell_for_pos,
    };
    use sim::config::EnemyAiMode;
    use sim::types::*;

    let mut app = common::build_sim_app_with_step(100);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
        cfg.map.cliffs_enabled = false;
        cfg.map.rivers_enabled = false;
        // Shorter batch wait so test finishes briskly while still proving APC waits before departing
        cfg.drones.apc.apc_batch_wait_secs = 2.5;
        cfg.drones.apc.apc_max_wait_secs = 8.0;
    }
    app.update();
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let blue_hub = app
        .world()
        .resource::<sim::territory::TerritoryState>()
        .blue_front
        .hub_pos
        .expect("Blue Hub deployed");
    let (hub_col, hub_row) = sector_cell_for_pos(blue_hub, &cfg);
    let near_cell = (hub_col + 2, hub_row); // <= bg_column_min_sectors (3) -> walks on foot!
    let far_bg1_cell = (hub_col + 5, hub_row); // > bg_column_min_sectors (3) -> requests APC!
    let far_bg2_cell = (hub_col + 5, (hub_row + 2).min(12));
    let far_bg1_pos = sector_cell_center(far_bg1_cell, &cfg);
    let far_bg2_pos = sector_cell_center(far_bg2_cell, &cfg);
    let near_pos = sector_cell_center(near_cell, &cfg);
    common::clear_procedural_terrain_near(&mut app, (blue_hub + far_bg1_pos) * 0.5, 5000.0);
    app.world_mut()
        .resource_mut::<sim::fog::FogOfWar>()
        .debug_reveal_all = true;

    let spawn_ready_combat = |app: &mut App,
                              kind: DroneKind,
                              pos: Vec2,
                              joined: bool,
                              bg_id: Option<u32>,
                              squad_id: Option<u8>|
     -> Entity {
        let mut commands = app.world_mut().commands();
        let e = sim::map::spawn_drone(&mut commands, &cfg, Faction::Blue, kind, pos);
        let mut cu = CombatUnit::new(kind, kind.stats(&cfg).storage_capacity);
        cu.ammo = cu.max_ammo;
        cu.ready_to_deploy = true;
        cu.joined_bg_formation = joined;
        cu.squad_id = squad_id;
        commands.entity(e).try_insert((cu, UnlimitedSupplies));
        if let Some(gid) = bg_id {
            commands
                .entity(e)
                .try_insert(BattleGroupMember { group_id: gid });
        }
        e
    };

    // Create 3 BGs: cmdr1 (far), cmdr2 (far), cmdr3 (near) and read their assigned BG IDs
    let cmdr1 = spawn_ready_combat(
        &mut app,
        DroneKind::Commander,
        far_bg1_pos,
        true,
        None,
        None,
    );
    app.update();
    let cmdr2 = spawn_ready_combat(
        &mut app,
        DroneKind::Commander,
        far_bg2_pos,
        true,
        None,
        None,
    );
    app.update();
    let cmdr3 = spawn_ready_combat(&mut app, DroneKind::Commander, near_pos, true, None, None);
    app.update();
    let bg1_id = app
        .world()
        .get::<BattleGroupMember>(cmdr1)
        .unwrap()
        .group_id;
    let bg2_id = app
        .world()
        .get::<BattleGroupMember>(cmdr2)
        .unwrap()
        .group_id;
    let bg3_id = app
        .world()
        .get::<BattleGroupMember>(cmdr3)
        .unwrap()
        .group_id;
    {
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        assert!(bgs.set_group_hold_line(
            Faction::Blue,
            bg1_id,
            vec![far_bg1_cell],
            Some(blue_hub),
            &cfg
        ));
        assert!(bgs.set_group_hold_line(
            Faction::Blue,
            bg2_id,
            vec![far_bg2_cell],
            Some(blue_hub),
            &cfg
        ));
        assert!(bgs.set_group_hold_line(
            Faction::Blue,
            bg3_id,
            vec![near_cell],
            Some(blue_hub),
            &cfg
        ));
    }
    // Pin commanders right at their assigned sector centers before spawning reinforcements
    app.world_mut()
        .get_mut::<Transform>(cmdr1)
        .unwrap()
        .translation = far_bg1_pos.extend(2.0);
    app.world_mut()
        .get_mut::<Transform>(cmdr2)
        .unwrap()
        .translation = far_bg2_pos.extend(2.0);
    app.world_mut()
        .get_mut::<Transform>(cmdr3)
        .unwrap()
        .translation = near_pos.extend(2.0);
    app.update();

    // Newly spawned LCD for nearby BG (2 sectors <= bg_column_min_sectors) must walk on foot!
    let near_lcd = spawn_ready_combat(
        &mut app,
        DroneKind::LightCombat,
        blue_hub + Vec2::new(90.0, 0.0),
        false,
        Some(bg3_id),
        Some(0),
    );
    // 5 newly spawned LCDs for distant BG 1 spanning TWO DIFFERENT SQUADS (Squad 0 & Squad 1)
    let bg1_lcds: Vec<Entity> = (0..5)
        .map(|i| {
            let sq = if i < 3 { 0 } else { 1 };
            spawn_ready_combat(
                &mut app,
                DroneKind::LightCombat,
                blue_hub + Vec2::new(110.0 + (i as f32) * 10.0, (i as f32 - 2.0) * 14.0),
                false,
                Some(bg1_id),
                Some(sq),
            )
        })
        .collect();
    // 2 newly spawned LCDs for distant BG 2 (must NOT be mixed into BG 1's APC trip!)
    let bg2_lcds: Vec<Entity> = (0..2)
        .map(|i| {
            spawn_ready_combat(
                &mut app,
                DroneKind::LightCombat,
                blue_hub + Vec2::new(115.0, 70.0 + i as f32 * 18.0),
                false,
                Some(bg2_id),
                Some(0),
            )
        })
        .collect();

    // Spawn 1 Blue APC near Hub with UnlimitedPower and full LightShell ammo
    let apc = {
        let mut commands = app.world_mut().commands();
        let e = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Apc,
            blue_hub + Vec2::new(80.0, -30.0),
        );
        let mut mw = MountedWeapon::new(ResourceKind::LightShell, cfg.drones.apc.storage_capacity);
        mw.ammo = mw.max_ammo;
        commands.entity(e).try_insert((mw, UnlimitedPower));
        e
    };
    app.update();
    app.update();

    // 1. Nearby BG 3 LCD walks on foot (awaiting_apc_pickup == false); distant BG 1 & BG 2 LCDs request APC!
    assert!(
        !app.world()
            .get::<CombatUnit>(near_lcd)
            .unwrap()
            .awaiting_apc_pickup,
        "LCD for nearby BG (<= bg_column_min_sectors) must walk on foot instead of waiting for APC"
    );
    for &e in bg1_lcds.iter().chain(bg2_lcds.iter()) {
        assert!(
            app.world()
                .get::<CombatUnit>(e)
                .unwrap()
                .awaiting_apc_pickup,
            "LCD for distant BG (> bg_column_min_sectors) must request APC pickup"
        );
    }

    // 2. Step until APC boards all 5 BG 1 LCDs (from both Squad 0 & Squad 1) while waiting to batch!
    let mut saw_loading_wait = false;
    let mut saw_delivering = false;
    for _ in 0..80 {
        app.update();
        let state = app.world().get::<WorkerTask>(apc).unwrap().state.clone();
        let embarked: Vec<Entity> = app
            .world()
            .get::<EmbarkedTroops>(apc)
            .map(|et| et.iter().collect())
            .unwrap_or_default();
        // Never mix BG 2 LCDs onto a BG 1 trip!
        for &pe in &embarked {
            let gid = app.world().get::<BattleGroupMember>(pe).unwrap().group_id;
            assert_eq!(
                gid, bg1_id,
                "APC must service strictly ONE BG per trip (found BG {gid})"
            );
        }
        if matches!(state, WorkerBehavior::ApcLoading { bg_id, .. } if bg_id == bg1_id)
            && embarked.len() == 5
        {
            saw_loading_wait = true;
        }
        if matches!(state, WorkerBehavior::ApcDelivering { bg_id } if bg_id == bg1_id) {
            assert_eq!(
                embarked.len(),
                5,
                "APC should carry all 5 multi-squad LCDs of BG 1 when departing"
            );
            saw_delivering = true;
            break;
        }
    }
    assert!(
        saw_loading_wait,
        "APC with < 8 passengers should hold briefly during batch-wait before departing"
    );
    assert!(
        saw_delivering,
        "APC must depart after batch-wait timeout without waiting indefinitely"
    );

    // 3. Advance until APC delivers all 5 BG 1 LCDs to BG 1's distant sector and dismounts them!
    let mut delivered = false;
    for _ in 0..900 {
        app.update();
        let all_dismounted_at_bg1 = bg1_lcds.iter().all(|&e| {
            let embarked = app.world().get::<EmbarkedIn>(e).is_some();
            let cu = app.world().get::<CombatUnit>(e).unwrap();
            let pos = app
                .world()
                .get::<Transform>(e)
                .unwrap()
                .translation
                .truncate();
            !embarked
                && !cu.awaiting_apc_pickup
                && cu.joined_bg_formation
                && pos.distance(far_bg1_pos) < 500.0
        });
        if all_dismounted_at_bg1 {
            delivered = true;
            break;
        }
    }
    assert!(
        delivered,
        "APC must deliver and dismount all 5 BG 1 LCDs into BG 1's distant sector"
    );

    // 4. Verify APC fires its defensive light_cannon (LightShell) at a nearby enemy drone!
    let apc_pos = app
        .world()
        .get::<Transform>(apc)
        .unwrap()
        .translation
        .truncate();
    let ammo_before = app.world().get::<MountedWeapon>(apc).unwrap().ammo;
    let _enemy = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Red,
            DroneKind::Worker,
            apc_pos + Vec2::new(120.0, 0.0),
        )
    };
    for _ in 0..15 {
        app.update();
    }
    let ammo_after = app.world().get::<MountedWeapon>(apc).unwrap().ammo;
    assert!(
        ammo_after < ammo_before - 0.5,
        "APC must fire its defensive Light Cannon using LightShell (before={ammo_before}, after={ammo_after})"
    );
}

#[test]
fn apc_returns_to_hub_general_area_after_dropping_off_units() {
    use sim::battle_groups::{BattleGroupMember, BattleGroupsState, sector_cell_center};
    use sim::fog::FogOfWar;
    use sim::map::spawn_drone;
    use sim::nav::NavGrid;
    use sim::types::*;

    let mut app = common::build_sim_app();
    for _ in 0..2 {
        app.update();
    }
    let cfg = app.world().resource::<GameConfig>().clone();
    app.world_mut().resource_mut::<FogOfWar>().debug_reveal_all = true;

    let blue_hub = app
        .world_mut()
        .query::<(&Faction, &Drone, &Transform)>()
        .iter(app.world())
        .find(|(f, d, _)| **f == Faction::Blue && d.kind == DroneKind::Hub)
        .map(|(_, _, tf)| tf.translation.truncate())
        .expect("Blue Hub must exist");

    let hub_cell = sim::battle_groups::sector_cell_for_pos(blue_hub, &cfg);
    let col_min = cfg.territory.bg_column_min_sectors;
    let far_cell = (hub_cell.0 + col_min + 1, hub_cell.1);
    let far_pos = sector_cell_center(far_cell, &cfg);

    let clear_r = sim::battle_groups::sector_cell_size(&cfg).x * 0.72;
    for c in hub_cell.0..=far_cell.0 {
        common::clear_procedural_terrain_near(
            &mut app,
            sector_cell_center((c, hub_cell.1), &cfg),
            clear_r,
        );
    }
    app.world_mut().resource_mut::<NavGrid>().refresh_timer = 999.0;
    for _ in 0..3 {
        app.update();
    }

    // Create a distant BG with 1 Commander holding `far_cell`
    let bg_id = {
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        let id = bgs
            .assign_unit_to_group(Faction::Blue, DroneKind::Commander, &cfg)
            .expect("Commander should create BG 1");
        assert!(bgs.set_group_hold_line(Faction::Blue, id, vec![far_cell], Some(blue_hub), &cfg));
        id
    };

    let (apc, lcds) = {
        let mut commands = app.world_mut().commands();
        let cmdr = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Commander,
            far_pos,
        );
        commands.entity(cmdr).insert((
            UnlimitedSupplies,
            UnlimitedPower,
            BattleGroupMember { group_id: bg_id },
        ));

        let apc = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Apc,
            blue_hub + Vec2::new(140.0, 0.0),
        );
        let mut mw = MountedWeapon::new(ResourceKind::LightShell, cfg.drones.apc.storage_capacity);
        mw.ammo = mw.max_ammo;
        commands
            .entity(apc)
            .insert((mw, UnlimitedSupplies, UnlimitedPower));

        let mut lcds = Vec::new();
        for i in 0..3 {
            let e = spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::LightCombat,
                blue_hub + Vec2::new(160.0 + i as f32 * 14.0, 10.0),
            );
            commands.entity(e).insert((
                UnlimitedSupplies,
                UnlimitedPower,
                BattleGroupMember { group_id: bg_id },
            ));
            lcds.push(e);
        }
        (apc, lcds)
    };
    app.world_mut().flush();

    for &e in &lcds {
        let mut cu = app.world_mut().get_mut::<CombatUnit>(e).unwrap();
        cu.ready_to_deploy = true;
        cu.squad_id = Some(0);
        cu.awaiting_apc_pickup = true;
    }

    // Wait for APC to pick up and deliver all 3 LCDs to the distant sector
    let mut delivered = false;
    let mut saw_returning = false;
    for _ in 0..1400 {
        app.update();
        let all_dismounted = lcds.iter().all(|&e| {
            app.world().get::<EmbarkedIn>(e).is_none()
                && !app
                    .world()
                    .get::<CombatUnit>(e)
                    .unwrap()
                    .awaiting_apc_pickup
                && app
                    .world()
                    .get::<Transform>(e)
                    .unwrap()
                    .translation
                    .truncate()
                    .distance(far_pos)
                    < 500.0
        });
        if all_dismounted {
            delivered = true;
            if matches!(
                app.world().get::<WorkerTask>(apc).unwrap().state,
                WorkerBehavior::ApcReturningToHub
            ) {
                saw_returning = true;
                break;
            }
        }
    }
    assert!(
        delivered,
        "APC must deliver all 3 LCDs to distant BG sector"
    );
    assert!(
        saw_returning,
        "APC must enter ApcReturningToHub after dropping off its passengers (got {:?})",
        app.world().get::<WorkerTask>(apc).unwrap().state
    );

    // Step until APC returns to the Hub's general area and settles back to Idle
    let mut returned_to_hub = false;
    for _ in 0..1400 {
        app.update();
        let apc_pos = app
            .world()
            .get::<Transform>(apc)
            .unwrap()
            .translation
            .truncate();
        let state = app.world().get::<WorkerTask>(apc).unwrap().state.clone();
        if apc_pos.distance(blue_hub) <= 260.0 && matches!(state, WorkerBehavior::Idle) {
            returned_to_hub = true;
            break;
        }
    }
    let final_pos = app
        .world()
        .get::<Transform>(apc)
        .unwrap()
        .translation
        .truncate();
    assert!(
        returned_to_hub,
        "APC must drive back to Hub's general area and settle to Idle (dist={:.1}, state={:?})",
        final_pos.distance(blue_hub),
        app.world().get::<WorkerTask>(apc).unwrap().state
    );
}

#[test]
fn supply_drone_resupplies_battery_packs_to_worker_type_drones() {
    use sim::map::spawn_drone;
    use sim::types::*;

    let mut app = common::build_sim_app();
    for _ in 0..2 {
        app.update();
    }
    let cfg = app.world().resource::<GameConfig>().clone();
    let origin = Vec2::new(-500.0, 600.0);
    common::clear_procedural_terrain_near(&mut app, origin, 420.0);

    // Drain Blue Hub's BatteryPacks so neither worker can self-recharge at the Hub —
    // ONLY the Supply Drone carrying BatteryPacks can resupply them!
    let blue_hub = app
        .world_mut()
        .query::<(Entity, &Faction, &Drone)>()
        .iter(app.world())
        .find(|(_, f, d)| **f == Faction::Blue && d.kind == DroneKind::Hub)
        .map(|(e, _, _)| e)
        .expect("Blue Hub must exist");
    app.world_mut()
        .get_mut::<Inventory>(blue_hub)
        .unwrap()
        .take(ResourceKind::BatteryPack, 1000.0);

    let (supply, miner, offline_worker) = {
        let mut commands = app.world_mut().commands();
        let s = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Supply,
            origin,
        );
        commands.entity(s).insert(UnlimitedPower);

        let m = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Miner,
            origin + Vec2::new(140.0, 0.0),
        );
        let w = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            origin + Vec2::new(-140.0, 40.0),
        );
        (s, m, w)
    };
    app.world_mut().flush();

    // Load Supply Drone with 4 Battery Packs
    app.world_mut()
        .get_mut::<Inventory>(supply)
        .unwrap()
        .add_unfiltered(ResourceKind::BatteryPack, 4.0);
    // Miner is low on battery (20%), Worker is completely offline (0%)
    {
        let mut mp = app.world_mut().get_mut::<Power>(miner).unwrap();
        mp.current = mp.max * 0.20;
    }
    {
        let mut wp = app.world_mut().get_mut::<Power>(offline_worker).unwrap();
        wp.current = 0.0;
    }

    for _ in 0..320 {
        app.update();
    }

    let miner_frac = app.world().get::<Power>(miner).unwrap().fraction();
    let worker_frac = app.world().get::<Power>(offline_worker).unwrap().fraction();
    let packs_left = app
        .world()
        .get::<Inventory>(supply)
        .unwrap()
        .amount(ResourceKind::BatteryPack);

    assert!(
        miner_frac >= 0.90,
        "Supply Drone must resupply low-battery Miner with a BatteryPack (frac={miner_frac:.2})"
    );
    assert!(
        worker_frac >= 0.90,
        "Supply Drone must resupply offline Worker with a BatteryPack (frac={worker_frac:.2})"
    );
    assert!(
        packs_left <= 2.05,
        "Supply Drone should have consumed 2 BatteryPacks (left={packs_left:.1})"
    );
}
