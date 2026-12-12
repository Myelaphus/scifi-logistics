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

    // Spawn Warehouse (with 100 Metal), DroneFactory (0 Metal), and Transport next to Warehouse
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
            DroneKind::Transport,
            Vec2::new(-360.0, 400.0),
        );
        (wh, df, tr)
    };
    app.world_mut().flush();

    app.world_mut()
        .get_mut::<sim::types::Inventory>(wh)
        .unwrap()
        .add_unfiltered(sim::types::ResourceKind::Metal, 100.0);
    app.world_mut()
        .get_mut::<sim::types::WorkerTask>(tr)
        .unwrap()
        .state = sim::types::WorkerBehavior::TransportPickup {
        source: wh,
        dest: df,
        resource: sim::types::ResourceKind::Metal,
        amount: 45.0,
    };

    // Tick 1 (0.2s): Transport should stream ONLY ~expected_step (5.0), NOT all 45 at once!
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
        "Transport should remain in TransportPickup while loading gradually"
    );

    // Finish loading over the remaining ~1.8s
    for _ in 0..10 {
        app.update();
    }
    let loaded_full = app
        .world()
        .get::<sim::types::Inventory>(tr)
        .unwrap()
        .amount(sim::types::ResourceKind::Metal);
    assert!(
        (loaded_full - 45.0).abs() < 0.5,
        "Transport should finish streaming full 45 Metal, got {:.1}",
        loaded_full
    );
    assert!(
        matches!(
            app.world().get::<sim::types::WorkerTask>(tr).unwrap().state,
            sim::types::WorkerBehavior::TransportDeliver { .. }
        ),
        "Transport should switch to TransportDeliver once fully loaded"
    );

    // Place Transport beside DroneFactory and verify unloading ALSO streams gradually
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
        "Transport should stay in TransportDeliver while streaming unload"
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
        (df_final - 45.0).abs() < 0.5,
        "DroneFactory should receive all 45 streamed Metal, got {:.1}",
        df_final
    );
}

#[test]
fn recharge_drone_and_station_simultaneous_charging_limits() {
    use sim::types::{Power, WorkerBehavior, WorkerTask};

    let mut app = common::build_sim_app();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    assert_eq!(cfg.drones.recharge.max_simultaneous_targets, 2);
    assert_eq!(cfg.buildings.recharge_station.max_simultaneous_drones, 3);

    // 1. Recharge Drone with 3 low-power friendly drones in service_radius -> charges 2 at once
    let (rc_drone, u1, u2, u3) = {
        let mut commands = app.world_mut().commands();
        let base = Vec2::new(-1800.0, 1200.0);
        let rc = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Recharge,
            base,
        );
        let d1 = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Transport,
            base + Vec2::new(25.0, 0.0),
        );
        let d2 = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Transport,
            base + Vec2::new(-25.0, 0.0),
        );
        let d3 = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Transport,
            base + Vec2::new(0.0, 25.0),
        );
        (rc, d1, d2, d3)
    };
    app.world_mut().flush();

    // Set staggered low power levels: u1 (20%) < u2 (35%) < u3 (60%)
    app.world_mut()
        .entity_mut(u1)
        .get_mut::<Power>()
        .unwrap()
        .current = 26.0;
    app.world_mut()
        .entity_mut(u2)
        .get_mut::<Power>()
        .unwrap()
        .current = 45.0;
    app.world_mut()
        .entity_mut(u3)
        .get_mut::<Power>()
        .unwrap()
        .current = 78.0;
    app.world_mut()
        .entity_mut(rc_drone)
        .get_mut::<WorkerTask>()
        .unwrap()
        .state = WorkerBehavior::RechargingUnit(u1);

    app.update();

    let p1 = app.world().entity(u1).get::<Power>().unwrap().current;
    let p2 = app.world().entity(u2).get::<Power>().unwrap().current;
    let p3 = app.world().entity(u3).get::<Power>().unwrap().current;
    assert!(p1 > 27.0, "Primary target u1 should recharge (got {p1:.2})");
    assert!(
        p2 > 46.0,
        "Second-lowest target u2 should also recharge simultaneously (got {p2:.2})"
    );
    assert!(
        p3 <= 78.0,
        "Third target u3 should NOT be charged when max_simultaneous_targets=2 (got {p3:.2})"
    );

    // 2. Recharge Station with 4 low-power drones in service_radius -> charges 3 at once
    let (s1, s2, s3, s4) = {
        let mut commands = app.world_mut().commands();
        let base = Vec2::new(-1800.0, -1200.0);
        sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::PowerPlant,
            base + Vec2::new(100.0, 0.0),
        );
        sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::RechargeStation,
            base,
        );
        let a = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Miner,
            base + Vec2::new(45.0, 0.0),
        );
        let b = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Miner,
            base + Vec2::new(-45.0, 0.0),
        );
        let c = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Miner,
            base + Vec2::new(0.0, 45.0),
        );
        let d = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Miner,
            base + Vec2::new(0.0, -45.0),
        );
        (a, b, c, d)
    };
    app.world_mut().flush();

    app.world_mut()
        .entity_mut(s1)
        .get_mut::<Power>()
        .unwrap()
        .current = 20.0;
    app.world_mut()
        .entity_mut(s2)
        .get_mut::<Power>()
        .unwrap()
        .current = 35.0;
    app.world_mut()
        .entity_mut(s3)
        .get_mut::<Power>()
        .unwrap()
        .current = 50.0;
    app.world_mut()
        .entity_mut(s4)
        .get_mut::<Power>()
        .unwrap()
        .current = 80.0;

    app.update();

    let sp1 = app.world().entity(s1).get::<Power>().unwrap().current;
    let sp2 = app.world().entity(s2).get::<Power>().unwrap().current;
    let sp3 = app.world().entity(s3).get::<Power>().unwrap().current;
    let sp4 = app.world().entity(s4).get::<Power>().unwrap().current;
    assert!(sp1 > 22.0, "Station should recharge s1 (got {sp1:.2})");
    assert!(sp2 > 37.0, "Station should recharge s2 (got {sp2:.2})");
    assert!(sp3 > 52.0, "Station should recharge s3 (got {sp3:.2})");
    assert!(
        sp4 <= 80.0,
        "Station should NOT recharge 4th drone s4 when max_simultaneous_drones=3 (got {sp4:.2})"
    );
}

#[test]
fn hauler_aborts_cleanly_when_carried_unit_dies_in_transit() {
    let mut app = common::build_sim_app();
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
        hs.build_queue.push_back(DroneKind::Transport);
        let mut inv = e.get_mut::<Inventory>().unwrap();
        inv.take(ResourceKind::Metal, 9999.0);
        inv.add_unfiltered(ResourceKind::Metal, 21.95);
    }

    // Spawn Warehouse stocked with Metal & Battery Packs, two powered Factories, and 2 empty Transports at Warehouse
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
        sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Transport,
            wh_pos + Vec2::new(56.0, 0.0),
        );
        sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Transport,
            wh_pos + Vec2::new(56.0, -24.0),
        );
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
        fs.selected = Some(FactoryRecipe::Drone(DroneKind::LightCombat));
        fs.active = Some(FactoryRecipe::Drone(DroneKind::LightCombat));
    }

    // Run ~12 seconds of 60fps ticks
    for _ in 0..750 {
        app.update();
    }

    // Hub should have received the remaining metal and started/completed the queued Transport
    let hub_started_or_done = {
        let e = app.world().entity(blue_hub);
        let hs = e.get::<HubState>().unwrap();
        let met = e.get::<Inventory>().unwrap().amount(ResourceKind::Metal);
        hs.build_queue.is_empty() || hs.production_progress > 0.0 || met >= 22.0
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
    let lights_built = app
        .world_mut()
        .query::<(&Faction, &Drone)>()
        .iter(app.world())
        .filter(|(f, d)| **f == Faction::Blue && d.kind == DroneKind::LightCombat)
        .count();
    let drone_supplied = lights_built > 0 || (drone_fac_metal > 0.0 && drone_fac_bat >= 1.0);
    assert!(
        drone_supplied,
        "Drone Factory should receive Metal and Battery Packs from Warehouse (metal={drone_fac_metal:.1}, bat={drone_fac_bat:.1}, lights={lights_built})",
    );
}

#[test]
fn supply_drone_carries_and_delivers_battery_packs_from_supply_cache() {
    use sim::types::{CombatUnit, Inventory, Power, ResourceKind};

    let mut app = common::build_sim_app();
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-1800.0, 1400.0);

    let (cache, supply, light) = {
        let mut commands = app.world_mut().commands();
        let sc = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::SupplyCache,
            base,
        );
        let sd = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Supply,
            base + Vec2::new(40.0, 0.0),
        );
        let lc = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            base + Vec2::new(260.0, 0.0),
        );
        (sc, sd, lc)
    };
    app.world_mut().flush();

    // Stock SupplyCache with BatteryPacks & LightAmmo
    {
        let mut e = app.world_mut().entity_mut(cache);
        let mut inv = e.get_mut::<Inventory>().unwrap();
        inv.add(ResourceKind::BatteryPack, 5.0);
        inv.add(ResourceKind::LightAmmo, 80.0);
    }
    // Set LightCombat to low power (offline!) and low ammo, far outside SupplyCache's service_radius
    let max_p = cfg.drones.light_combat.max_power;
    {
        let mut e = app.world_mut().entity_mut(light);
        e.get_mut::<Power>().unwrap().current = 0.0;
        let mut c = e.get_mut::<CombatUnit>().unwrap();
        c.ready_to_deploy = true;
        c.ammo = 4.0;
    }

    // Run up to 12 seconds so Supply Drone refills at SupplyCache and delivers to LightCombat
    for _ in 0..120 {
        app.update();
    }

    let light_power = app.world().entity(light).get::<Power>().unwrap().current;
    let light_ammo = app.world().entity(light).get::<CombatUnit>().unwrap().ammo;
    let supply_has_packs_or_delivered = app
        .world()
        .entity(supply)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::BatteryPack)
        > 0.0
        || light_power > max_p * 0.7;
    assert!(
        supply_has_packs_or_delivered,
        "Supply Drone should pick up Battery Packs from SupplyCache"
    );
    assert!(
        light_power >= max_p * 0.75,
        "Supply Drone should deliver 1 Battery Pack restoring offline LightCombat to full power (got {light_power:.1}/{max_p:.1})"
    );
    assert!(
        light_ammo > 15.0,
        "Supply Drone should also resupply LightAmmo (got {light_ammo:.1})"
    );
}

#[test]
fn transport_delivers_metal_to_queued_construction_site_and_constructor_builds_it() {
    use sim::types::{Building, ConstructionSite, Inventory, ResourceKind};

    let mut app = common::build_sim_app();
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
            DroneKind::Transport,
            wh_pos + Vec2::new(60.0, 0.0),
        );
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

    // Tick without any Constructor: Transport must fetch Metal from Warehouse and deliver it all to the site
    for _ in 0..160 {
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
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-1400.0, 1400.0);

    // 1. LightAmmo Factory with leftover BatteryPacks -> Transport moves BatteryPacks to Warehouse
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
            DroneKind::Transport,
            base + Vec2::new(60.0, 60.0),
        );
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
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    app.update();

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
    // PowerPlant (2x2) near ONLY the start end of the line (electrifies whole line via conduction)
    let plant_pos = Vec2::new(-11.0 * grid, 9.0 * grid);

    let (wh_src, wh_dst, line_tiles, t1, t2, heavy) = {
        let mut commands = app.world_mut().commands();
        spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::PowerPlant,
            plant_pos,
        );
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
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    app.update();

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
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-520.0, 240.0);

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
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-520.0, 360.0);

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
