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
    for _ in 0..60 {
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

#[test]
fn combat_units_must_stop_to_replenish_from_depots_caches_and_supply_drones() {
    use sim::types::{
        CombatUnit, Inventory, MovementFlag, Power, ResourceKind, WorkerBehavior, WorkerTask,
    };

    let mut app = common::build_sim_app();
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    // Put Blue Hub into Vehicle mode so assign_combat_positions does not overwrite move_target
    {
        let world = app.world_mut();
        let mut hq = world.query::<(&Faction, &mut sim::types::HubState)>();
        for (f, mut hs) in hq.iter_mut(world) {
            if *f == Faction::Blue {
                hs.mode = sim::types::HubMode::Vehicle;
            }
        }
    }

    let base = Vec2::new(-500.0, 260.0);
    let (depot, cache, supply_drone, u_passing, u_low_depot, u_drone_target) = {
        let mut commands = app.world_mut().commands();
        let dp = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::AmmoDepot,
            base,
        );
        let sc = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::SupplyCache,
            base + Vec2::new(260.0, 0.0),
        );
        let sd = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Supply,
            base + Vec2::new(520.0, 20.0),
        );
        // 1. Moving combat unit with 70% ammo passing by AmmoDepot (does not stop -> must NOT gain ammo while moving)
        let up = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            base + Vec2::new(40.0, 0.0),
        );
        // 2. Low-ammo + low-battery moving combat unit entering SupplyCache -> stops, replenishes, resumes
        let ul = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            base + Vec2::new(295.0, 0.0),
        );
        // 3. Moving combat unit serviced by a Supply Drone -> waits while moving, then stops & replenishes
        let ud = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            base + Vec2::new(520.0, 0.0),
        );
        (dp, sc, sd, up, ul, ud)
    };
    app.world_mut().flush();

    // Load Depot, Supply Cache, and Supply Drone with ammo + battery packs
    app.world_mut()
        .get_mut::<Inventory>(depot)
        .unwrap()
        .add_unfiltered(ResourceKind::LightAmmo, 100.0);
    {
        let mut sc_inv = app.world_mut().get_mut::<Inventory>(cache).unwrap();
        sc_inv.add_unfiltered(ResourceKind::LightAmmo, 100.0);
        sc_inv.add_unfiltered(ResourceKind::BatteryPack, 5.0);
    }
    {
        let mut sd_inv = app.world_mut().get_mut::<Inventory>(supply_drone).unwrap();
        sd_inv.add_unfiltered(ResourceKind::LightAmmo, 80.0);
        sd_inv.add_unfiltered(ResourceKind::BatteryPack, 4.0);
    }

    let max_ammo = app
        .world()
        .entity(u_passing)
        .get::<CombatUnit>()
        .unwrap()
        .max_ammo;
    let max_power = cfg.drones.light_combat.max_power;

    // Configure all 3 combat drones as actively moving (`last_moved = true`, far move_target)
    {
        let mut c = app.world_mut().get_mut::<CombatUnit>(u_passing).unwrap();
        c.ready_to_deploy = true;
        c.ammo = max_ammo * 0.70;
        c.move_target = Some(base + Vec2::new(40.0, 400.0));
        app.world_mut()
            .get_mut::<MovementFlag>(u_passing)
            .unwrap()
            .last_moved = true;
    }
    {
        let mut c = app.world_mut().get_mut::<CombatUnit>(u_low_depot).unwrap();
        c.ready_to_deploy = true;
        c.ammo = max_ammo * 0.20;
        c.move_target = Some(base + Vec2::new(295.0, 400.0));
        app.world_mut()
            .get_mut::<Power>(u_low_depot)
            .unwrap()
            .current = max_power * 0.30;
        app.world_mut()
            .get_mut::<MovementFlag>(u_low_depot)
            .unwrap()
            .last_moved = true;
    }
    {
        let mut c = app
            .world_mut()
            .get_mut::<CombatUnit>(u_drone_target)
            .unwrap();
        c.ready_to_deploy = true;
        c.ammo = max_ammo * 0.40;
        c.move_target = Some(base + Vec2::new(520.0, 400.0));
        app.world_mut()
            .get_mut::<Power>(u_drone_target)
            .unwrap()
            .current = max_power * 0.30;
        app.world_mut()
            .get_mut::<MovementFlag>(u_drone_target)
            .unwrap()
            .last_moved = true;
        app.world_mut()
            .get_mut::<WorkerTask>(supply_drone)
            .unwrap()
            .state = WorkerBehavior::ResupplyingUnit(u_drone_target);
    }

    // Tick 1: ALL 3 units had `last_moved = true`, so NONE may receive ammo or battery packs while moving!
    app.update();
    assert!(
        (app.world()
            .entity(u_passing)
            .get::<CombatUnit>()
            .unwrap()
            .ammo
            - max_ammo * 0.70)
            .abs()
            < 0.01,
        "Moving unit passing AmmoDepot must NOT replenish ammo while moving"
    );
    assert!(
        (app.world()
            .entity(u_low_depot)
            .get::<CombatUnit>()
            .unwrap()
            .ammo
            - max_ammo * 0.20)
            .abs()
            < 0.01
            && app
                .world()
                .entity(u_low_depot)
                .get::<Power>()
                .unwrap()
                .current
                < max_power * 0.50,
        "Moving unit at SupplyCache must NOT replenish on the tick it was still moving"
    );
    assert!(
        (app.world()
            .entity(u_drone_target)
            .get::<CombatUnit>()
            .unwrap()
            .ammo
            - max_ammo * 0.40)
            .abs()
            < 0.01
            && app
                .world()
                .entity(u_drone_target)
                .get::<Power>()
                .unwrap()
                .current
                < max_power * 0.50,
        "Moving unit beside SupplyDrone must NOT replenish on the tick it was still moving"
    );
    // And during Tick 1's Combat phase, both u_low_depot and u_drone_target should have halted (`resupplying == true`)
    assert!(
        app.world()
            .entity(u_low_depot)
            .get::<CombatUnit>()
            .unwrap()
            .resupplying
    );
    assert!(
        app.world()
            .entity(u_drone_target)
            .get::<CombatUnit>()
            .unwrap()
            .resupplying
    );
    assert!(
        !app.world()
            .entity(u_passing)
            .get::<CombatUnit>()
            .unwrap()
            .resupplying
    );

    // Tick 2..30:
    // - u_passing keeps moving away and NEVER loads ammo while moving
    // - u_low_depot stays stopped at SupplyCache, loads Battery Pack + full ammo, then resumes moving!
    // - u_drone_target stays stopped for SupplyDrone, loads Battery Pack + full ammo, then resumes moving!
    for _ in 0..60 {
        app.update();
    }

    assert!(
        (app.world()
            .entity(u_passing)
            .get::<CombatUnit>()
            .unwrap()
            .ammo
            - max_ammo * 0.70)
            .abs()
            < 0.01,
        "Unit that kept moving through AmmoDepot must never replenish on the fly"
    );
    let ul_c = app.world().entity(u_low_depot).get::<CombatUnit>().unwrap();
    let ul_p = app.world().entity(u_low_depot).get::<Power>().unwrap();
    let ul_y = app
        .world()
        .entity(u_low_depot)
        .get::<Transform>()
        .unwrap()
        .translation
        .y;
    assert!(
        ul_c.ammo >= max_ammo * 0.95 && ul_p.current >= max_power * 0.85,
        "Unit that stopped at SupplyCache should replenish both ammo ({:.1}) and battery ({:.1})",
        ul_c.ammo,
        ul_p.current
    );
    assert!(
        ul_y > base.y + 15.0,
        "Unit should resume moving after finishing resupply at SupplyCache (y={ul_y:.1})"
    );

    let ud_c = app
        .world()
        .entity(u_drone_target)
        .get::<CombatUnit>()
        .unwrap();
    let ud_p = app.world().entity(u_drone_target).get::<Power>().unwrap();
    let ud_y = app
        .world()
        .entity(u_drone_target)
        .get::<Transform>()
        .unwrap()
        .translation
        .y;
    assert!(
        ud_c.ammo >= max_ammo * 0.95 && ud_p.current >= max_power * 0.85,
        "Unit that stopped for SupplyDrone should replenish both ammo ({:.1}) and battery ({:.1})",
        ud_c.ammo,
        ud_p.current
    );
    assert!(
        ud_y > base.y + 15.0,
        "Unit should resume moving after SupplyDrone finishes resupplying (y={ud_y:.1})"
    );
}
