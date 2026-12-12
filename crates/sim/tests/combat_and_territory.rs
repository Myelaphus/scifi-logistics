mod common;

use bevy::prelude::*;
use sim::config::GameConfig;
use sim::types::{BuildingKind, DroneKind, Faction, HubMode, HubState};

#[test]
fn unarmed_waiting_drones_settle_into_spaced_ring_without_spinning() {
    let mut app = common::build_sim_app();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();

    // Deploy Blue Hub and empty its Light Ammo so waiting drones must stage calmly
    let hub_pos = {
        let world = app.world_mut();
        let mut hp = Vec2::ZERO;
        let mut q = world.query::<(
            &Faction,
            &Transform,
            &mut HubState,
            &mut sim::types::Inventory,
        )>();
        for (f, tf, mut hs, mut inv) in q.iter_mut(world) {
            if *f == Faction::Blue {
                hs.mode = HubMode::Building;
                inv.take(sim::types::ResourceKind::LightAmmo, 9999.0);
                hp = tf.translation.truncate();
            }
        }
        hp
    };

    // Spawn 6 un-armed Light Combat drones right next to each other near the Hub
    let mut drones = Vec::new();
    {
        let mut commands = app.world_mut().commands();
        for i in 0..6 {
            let d = sim::map::spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::LightCombat,
                hub_pos + Vec2::new(65.0 + i as f32 * 2.0, 0.0),
            );
            drones.push(d);
        }
    }
    app.world_mut().flush();

    // Let them spread out for 4 seconds (80 steps)
    for _ in 0..80 {
        app.update();
    }
    let pos_before: Vec<Vec2> = drones
        .iter()
        .map(|&d| {
            app.world()
                .get::<Transform>(d)
                .unwrap()
                .translation
                .truncate()
        })
        .collect();

    // Advance another 1.5 seconds (30 steps) -> settled drones should stay still (no spinning!)
    for _ in 0..30 {
        app.update();
    }
    let pos_after: Vec<Vec2> = drones
        .iter()
        .map(|&d| {
            app.world()
                .get::<Transform>(d)
                .unwrap()
                .translation
                .truncate()
        })
        .collect();

    for i in 0..drones.len() {
        assert!(
            pos_before[i].distance(pos_after[i]) < 5.0,
            "Waiting drone {} kept spinning/moving: before={:?}, after={:?}",
            i,
            pos_before[i],
            pos_after[i]
        );
        for j in (i + 1)..drones.len() {
            assert!(
                pos_after[i].distance(pos_after[j]) >= cfg.drones.light_combat.body_radius * 2.0,
                "Waiting drones {} and {} overlapped: dist={}",
                i,
                j,
                pos_after[i].distance(pos_after[j])
            );
        }
    }
}

#[test]
fn light_combat_uses_battery_packs_not_electric_recharging() {
    use sim::types::{Inventory, Power, ResourceKind};

    let mut app = common::build_sim_app();
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-1600.0, -900.0);

    let (_rc, light) = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::PowerPlant,
            base + Vec2::new(0.0, 120.0),
        );
        let rc = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::RechargeStation,
            base,
        );
        sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Recharge,
            base + Vec2::new(-60.0, 0.0),
        );
        let lc = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            base + Vec2::new(55.0, 0.0),
        );
        (rc, lc)
    };
    app.world_mut().flush();

    // Drain LightCombat to 25% power inside RechargeStation radius + next to a Recharge Drone
    let max_p = cfg.drones.light_combat.max_power;
    app.world_mut()
        .entity_mut(light)
        .get_mut::<Power>()
        .unwrap()
        .current = max_p * 0.25;

    for _ in 0..20 {
        app.update();
    }
    let p_after_electric = app.world().entity(light).get::<Power>().unwrap().current;
    assert!(
        p_after_electric <= max_p * 0.25 + 0.01,
        "LightCombat must NOT recharge from RechargeStation or RechargeDrone (got {p_after_electric:.1})"
    );

    // Now spawn an UNPOWERED SupplyCache holding 1 BatteryPack right next to the LightCombat drone
    let light_pos = app
        .world()
        .entity(light)
        .get::<Transform>()
        .unwrap()
        .translation
        .truncate();
    let cache = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::SupplyCache,
            light_pos + Vec2::new(45.0, 0.0),
        )
    };
    app.world_mut().flush();

    // Verify SupplyCache filter accepts Ammo & BatteryPack, rejects Ore/Metal/Scrap
    {
        let mut inv_e = app.world_mut().entity_mut(cache);
        let mut inv = inv_e.get_mut::<Inventory>().unwrap();
        assert!(!inv.accepts(ResourceKind::Metal));
        assert!(!inv.accepts(ResourceKind::Ore));
        assert!(!inv.accepts(ResourceKind::Scrap));
        assert!(inv.accepts(ResourceKind::BatteryPack));
        assert!(inv.accepts(ResourceKind::LightAmmo));
        assert_eq!(inv.add(ResourceKind::Metal, 10.0), 0.0);
        assert_eq!(inv.add(ResourceKind::BatteryPack, 1.0), 1.0);
    }

    app.update();

    let p_after_battery = app.world().entity(light).get::<Power>().unwrap().current;
    let packs_left = app
        .world()
        .entity(cache)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::BatteryPack);
    assert!(
        p_after_battery >= max_p - 1.0,
        "1 BatteryPack should restore LightCombat to full power ({max_p:.0}), got {p_after_battery:.1}"
    );
    assert!(
        packs_left < 0.01,
        "SupplyCache should consume 1 BatteryPack (remaining={packs_left:.2})"
    );
}
