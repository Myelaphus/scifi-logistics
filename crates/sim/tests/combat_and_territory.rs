mod common;

use bevy::prelude::*;
use sim::config::GameConfig;
use sim::types::{BuildingKind, DroneKind, Faction, HubMode, HubState};

#[test]
fn unarmed_waiting_drones_settle_into_spaced_ring_without_spinning() {
    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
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

    // Let them spread out for 7 seconds (140 steps)
    for _ in 0..140 {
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
fn light_combat_uses_battery_packs_while_heavy_and_support_use_diesel_fuel() {
    use sim::types::{FluidKind, FluidStorage, Fuel, Inventory, Power, ResourceKind};

    let mut app = common::build_sim_app();
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-1600.0, -900.0);
    common::clear_procedural_terrain_near(&mut app, base, 500.0);

    let (light, heavy, cache) = {
        let mut commands = app.world_mut().commands();
        let sc = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::SupplyCache,
            base + Vec2::new(120.0, 0.0),
        );
        let lc = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            base + Vec2::new(100.0, 0.0),
        );
        let hc = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::HeavyCombat,
            base + Vec2::new(140.0, 0.0),
        );
        (lc, hc, sc)
    };
    app.world_mut().flush();

    // LightCombat has Power (not Fuel); HeavyCombat has Fuel (not Power)
    assert!(app.world().entity(light).get::<Power>().is_some());
    assert!(app.world().entity(light).get::<Fuel>().is_none());
    assert!(app.world().entity(heavy).get::<Fuel>().is_some());
    assert!(app.world().entity(heavy).get::<Power>().is_none());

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
        assert_eq!(inv.add(ResourceKind::BatteryPack, 2.0), 2.0);
    }

    // Drain both LightCombat (Power) and HeavyCombat (Fuel) to 25% inside SupplyCache radius:
    // LightCombat consumes 1 BatteryPack and restores full Power; HeavyCombat ignores BatteryPacks!
    let max_lp = cfg.drones.light_combat.max_power;
    let max_hf = cfg.drones.heavy_combat.max_power;
    app.world_mut()
        .entity_mut(light)
        .get_mut::<Power>()
        .unwrap()
        .current = max_lp * 0.25;
    app.world_mut()
        .entity_mut(heavy)
        .get_mut::<Fuel>()
        .unwrap()
        .current = max_hf * 0.25;

    for _ in 0..20 {
        app.update();
    }
    let lp_after = app.world().entity(light).get::<Power>().unwrap().current;
    let hf_after_cache = app.world().entity(heavy).get::<Fuel>().unwrap().current;
    assert!(
        lp_after >= max_lp * 0.90,
        "LightCombat should replenish Power via BatteryPack at SupplyCache (got {lp_after:.1}/{max_lp:.1})"
    );
    assert!(
        hf_after_cache <= max_hf * 0.25 + 0.01,
        "HeavyCombat must NOT use BatteryPacks at SupplyCache (got {hf_after_cache:.1})"
    );

    // Place a Diesel-stocked FuelingStation with HeavyCombat inside bay 0 -> refuels Fuel to full!
    let fs_pos = base + Vec2::new(0.0, -240.0);
    let fs = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::FuelingStation,
            fs_pos,
        )
    };
    app.world_mut().flush();
    app.world_mut()
        .entity_mut(fs)
        .get_mut::<FluidStorage>()
        .unwrap()
        .add(FluidKind::Diesel, 120.0);
    let bay0 = BuildingKind::fueling_bay_slots(fs_pos, &cfg)[0];
    {
        let mut tf = app.world_mut().entity_mut(heavy);
        let mut t = tf.get_mut::<Transform>().unwrap();
        t.translation.x = bay0.x;
        t.translation.y = bay0.y;
    }

    for _ in 0..30 {
        app.update();
    }
    let hf_after_diesel = app.world().entity(heavy).get::<Fuel>().unwrap().current;
    assert!(
        hf_after_diesel >= max_hf * 0.90,
        "FuelingStation bay should refuel HeavyCombat's Fuel with Diesel (got {hf_after_diesel:.1}/{max_hf:.1})"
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
    // - u_low_depot stays stopped at SupplyCache, loads full ammo (without taking Battery Packs), then resumes moving!
    // - u_drone_target stays stopped for SupplyDrone, loads full ammo (without taking Battery Packs), then resumes moving!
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

#[test]
fn hold_sector_advance_crosses_large_lake_without_stalling() {
    use sim::battle_groups::{BattleGroupsState, sector_cell_for_pos};
    use sim::config::EnemyAiMode;
    use sim::nav::NavGrid;
    use sim::types::{CombatUnit, MovementStance, UnlimitedSupplies, WaterTile};

    let mut app = common::build_sim_app();
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(50),
    ));
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
    }
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let grid = cfg.map.build_grid_size;

    // Locate Red's deployed Hub
    let red_hub = {
        let world = app.world_mut();
        let mut hp = Vec2::new(cfg.map.start_x_offset, 0.0);
        let mut q = world.query::<(&Faction, &Transform, &HubState)>();
        for (f, tf, hs) in q.iter(world) {
            if *f == Faction::Red && hs.mode == HubMode::Building {
                hp = tf.translation.truncate();
            }
        }
        hp
    };

    // Place a massive 18x18-tile (720x720 world unit) lake directly between Red's drones
    // and their newly assigned Hold sector on the far (west) shore.
    let lake_center_x = red_hub.x - 1600.0;
    let center_gx = (lake_center_x / grid).floor() as i32;
    {
        let mut commands = app.world_mut().commands();
        for dy in -9..9 {
            for dx in -9..9 {
                let gx = center_gx + dx;
                let gy = dy;
                let wx = (gx as f32 + 0.5) * grid;
                let wy = (gy as f32 + 0.5) * grid;
                commands.spawn((
                    WaterTile {
                        body_id: 999,
                        cell: (gx, gy),
                        remaining: 500.0,
                        max_water: 500.0,
                        bed_elevation: 0.2,
                        depth_fraction: 0.8,
                        is_shallow_crossing: false,
                    },
                    Transform::from_translation(Vec3::new(wx, wy, 0.0)),
                ));
            }
        }
    }
    app.world_mut().resource_mut::<NavGrid>().refresh_timer = 999.0;
    app.update();

    // Spawn 1 Red Commander + 10 armed Red Light Combat drones along the east shore of the lake (auto-assigned to BG 1)
    let east_shore_x = red_hub.x - 1200.0;
    let mut red_drones = Vec::new();
    {
        let mut commands = app.world_mut().commands();
        let ce = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Red,
            DroneKind::Commander,
            Vec2::new(east_shore_x + 40.0, 0.0),
        );
        let mut ccu = CombatUnit::new(DroneKind::Commander, cfg.drones.commander.storage_capacity);
        ccu.ammo = ccu.max_ammo;
        ccu.ready_to_deploy = true;
        commands.entity(ce).try_insert((ccu, UnlimitedSupplies));
        for i in 0..10 {
            let y = -320.0 + i as f32 * 70.0;
            let pos = Vec2::new(east_shore_x, y);
            let e = sim::map::spawn_drone(
                &mut commands,
                &cfg,
                Faction::Red,
                DroneKind::LightCombat,
                pos,
            );
            let mut cu = CombatUnit::new(
                DroneKind::LightCombat,
                cfg.drones.light_combat.storage_capacity,
            );
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            commands.entity(e).try_insert((cu, UnlimitedSupplies));
            red_drones.push(e);
        }
    }
    app.update();

    // Advance Red BG 1 by assigning its Hold sector line cleanly on the dry far (west) shore of the lake
    let far_shore_x = lake_center_x - 360.0 - sim::battle_groups::sector_cell_size(&cfg).x * 0.55;
    {
        let (west_col, mid_row) = sector_cell_for_pos(Vec2::new(far_shore_x, 0.0), &cfg);
        let lo_r = mid_row.saturating_sub(1);
        let hi_r = (lo_r + 1).min(sim::battle_groups::sector_grid_dims(&cfg).1 - 1);
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        assert!(bgs.set_group_hold_line(
            Faction::Red,
            1,
            vec![(west_col, lo_r), (west_col, hi_r)],
            Some(red_hub),
            &cfg,
        ));
        bgs.set_group_stance(Faction::Red, 1, MovementStance::Hold);
    }

    // Simulate 75 seconds (1500 ticks @ 50ms): Red drones must pathfind around the 720u lake
    // onto the far (west) shore without deadlocking (scaled for light_combat speed = 50 u/s).
    for _ in 0..1500 {
        app.update();
    }

    let west_edge_x = lake_center_x - 360.0;
    let drones_past_lake = red_drones
        .iter()
        .filter(|&&e| {
            app.world()
                .entity(e)
                .get::<Transform>()
                .is_some_and(|tf| tf.translation.x < west_edge_x + 40.0)
        })
        .count();

    assert!(
        drones_past_lake >= 6,
        "Expected at least 6/10 Red drones to pathfind around the 720u lake onto the far shore, got {}",
        drones_past_lake
    );
}

#[test]
fn supply_drone_tops_off_entire_battle_group_before_returning_to_refill() {
    use sim::battle_groups::BattleGroupMember;
    use sim::types::{
        CombatUnit, Inventory, ResourceKind, UnlimitedPower, WorkerBehavior, WorkerTask,
    };

    let mut app = common::build_sim_app_with_step(50);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.map.cliffs_enabled = false;
        cfg.map.rivers_enabled = false;
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let bg_center = Vec2::new(-800.0, 0.0);
    let depot_pos = Vec2::new(-1500.0, 0.0);
    common::clear_procedural_terrain_near(&mut app, bg_center, 450.0);
    common::clear_procedural_terrain_near(&mut app, depot_pos, 250.0);

    // Spawn a stocked LightShell depot back at base, 3 Blue LightCombat drones in BG 1
    // (one at 28/36 to initiate service, two others at 34/36), and a partially loaded Supply Drone
    // right next to BG 1 carrying 39 LightAmmo + 40 ExplodingShell (0 LightShell).
    let (depot, sd, lcds) = {
        let mut commands = app.world_mut().commands();
        let dp = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::AmmoDepot,
            depot_pos,
        );
        let mut d_inv = Inventory::new(cfg.buildings.ammo_depot.storage_capacity);
        d_inv.set_domain_slice(&ResourceKind::AMMO_TYPES);
        d_inv.set_allowed_slice(&[ResourceKind::LightShell]);
        d_inv.add_unfiltered(ResourceKind::LightShell, d_inv.capacity);
        d_inv.infinite_supply = true;
        commands.entity(dp).try_insert(d_inv);

        let supply = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Supply,
            bg_center + Vec2::new(-70.0, 0.0),
        );
        commands.entity(supply).try_insert(UnlimitedPower);

        let mut units = Vec::new();
        for (idx, (dy, start_ammo)) in [(0.0_f32, 28.0_f32), (65.0, 34.0), (-65.0, 34.0)]
            .into_iter()
            .enumerate()
        {
            let u = sim::map::spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::LightCombat,
                bg_center + Vec2::new(0.0, dy),
            );
            let mut cu = CombatUnit::new(
                DroneKind::LightCombat,
                cfg.drones.light_combat.storage_capacity,
            );
            cu.ammo = start_ammo;
            cu.ready_to_deploy = true;
            commands
                .entity(u)
                .try_insert((cu, BattleGroupMember { group_id: 1 }, UnlimitedPower));
            let _ = idx;
            units.push(u);
        }
        (dp, supply, units)
    };
    app.world_mut().flush();

    {
        let mut s_inv = app.world_mut().get_mut::<Inventory>(sd).unwrap();
        s_inv.add_unfiltered(ResourceKind::LightAmmo, 39.0);
        s_inv.add_unfiltered(ResourceKind::ExplodingShell, 40.0);
    }

    // Hold all 3 LCDs stationary in BG 1 while the Supply Drone sweeps them;
    // verify the Supply Drone NEVER transitions to RefillingSupply until all 3 LCDs are full (>= 35.6/36).
    let max_ammo = cfg.drones.light_combat.storage_capacity;
    let mut returned_to_refill = false;
    for _ in 0..240 {
        for (idx, &u) in lcds.iter().enumerate() {
            let dy = [0.0_f32, 65.0, -65.0][idx];
            app.world_mut()
                .get_mut::<CombatUnit>(u)
                .unwrap()
                .move_target = None;
            app.world_mut().get_mut::<Transform>(u).unwrap().translation =
                (bg_center + Vec2::new(0.0, dy)).extend(3.5);
        }
        app.update();

        let task = app.world().get::<WorkerTask>(sd).unwrap().state.clone();
        if matches!(task, WorkerBehavior::RefillingSupply(e) if e == depot) {
            let all_full = lcds
                .iter()
                .all(|&u| app.world().get::<CombatUnit>(u).unwrap().ammo >= max_ammo * 0.99);
            assert!(
                all_full,
                "Supply Drone started RefillingSupply before topping off all 34/36 LCDs in BG 1! ammos={:?}",
                lcds.iter()
                    .map(|&u| app.world().get::<CombatUnit>(u).unwrap().ammo)
                    .collect::<Vec<_>>()
            );
            returned_to_refill = true;
            break;
        }
    }

    for (idx, &u) in lcds.iter().enumerate() {
        let ammo = app.world().get::<CombatUnit>(u).unwrap().ammo;
        assert!(
            ammo >= max_ammo * 0.99,
            "BG 1 LCD #{idx} should be topped off to full ({max_ammo}), got {ammo:.2}"
        );
    }
    assert!(
        returned_to_refill,
        "After topping off all 3 LCDs in BG 1, Supply Drone should head back to refill missing LightShell"
    );
}

#[test]
fn commander_factory_recipe_diesel_and_light_gun_combat() {
    use sim::config::EnemyAiMode;
    use sim::types::*;

    let mut app = common::build_sim_app_with_step(100);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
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
    let fac_pos = blue_hub + Vec2::new(160.0, 120.0);
    common::spawn_supplied_power_grid(
        &mut app,
        Faction::Blue,
        fac_pos + Vec2::new(-120.0, 140.0),
        &[fac_pos + Vec2::new(-40.0, 80.0)],
    );

    // Spawn a powered Factory selected to build Commander drones, initially missing CopperWire & Diesel
    let fac_e = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            fac_pos,
        )
    };
    app.world_mut().flush();
    {
        let mut fs = app.world_mut().get_mut::<FactoryState>(fac_e).unwrap();
        fs.selected = Some(FactoryRecipe::Drone(DroneKind::Commander));
        fs.active = Some(FactoryRecipe::Drone(DroneKind::Commander));
        let mut inv = app.world_mut().get_mut::<Inventory>(fac_e).unwrap();
        inv.add_unfiltered(ResourceKind::Metal, cfg.drones.commander.metal_cost + 10.0);
    }

    // Without CopperWire + Diesel, Factory cannot produce a Commander
    for _ in 0..100 {
        app.update();
    }
    let cmdr_before = app
        .world_mut()
        .query::<(&Faction, &Drone)>()
        .iter(app.world())
        .filter(|(f, d)| **f == Faction::Blue && d.kind == DroneKind::Commander)
        .count();
    assert_eq!(
        cmdr_before, 0,
        "Factory must not build a Commander without Copper Wire and Diesel"
    );

    // Supply CopperWire + Diesel -> Factory builds Commander and consumes Metal, CopperWire, Diesel
    {
        let mut inv = app.world_mut().get_mut::<Inventory>(fac_e).unwrap();
        inv.add_unfiltered(
            ResourceKind::CopperWire,
            cfg.drones.commander.copper_wire_cost,
        );
        let mut fl = app.world_mut().get_mut::<FluidStorage>(fac_e).unwrap();
        fl.add(FluidKind::Diesel, cfg.drones.commander.diesel_cost);
    }
    let mut built_cmdr: Option<Entity> = None;
    for _ in 0..120 {
        app.update();
        built_cmdr = app
            .world_mut()
            .query::<(Entity, &Faction, &Drone)>()
            .iter(app.world())
            .find(|(_, f, d)| **f == Faction::Blue && d.kind == DroneKind::Commander)
            .map(|(e, _, _)| e);
        if built_cmdr.is_some() {
            break;
        }
    }
    let cmdr_e = built_cmdr
        .expect("Factory must build Commander once Metal + CopperWire + Diesel are supplied");
    assert!(
        app.world().get::<Fuel>(cmdr_e).is_some() && app.world().get::<Power>(cmdr_e).is_none(),
        "Commander must run on Diesel Fuel (not electric Power)"
    );
    let init_fuel = app.world().get::<Fuel>(cmdr_e).unwrap().current;
    assert!(
        (init_fuel - cfg.drones.commander.diesel_cost).abs() < 1.0,
        "Built Commander must start with initial diesel_cost fuel ({init_fuel:.1} vs {})",
        cfg.drones.commander.diesel_cost
    );
    let cu = app.world().get::<CombatUnit>(cmdr_e).unwrap();
    assert_eq!(cu.ammo_kind, ResourceKind::LightAmmo);
    assert_eq!(cu.ammo, 0.0, "Commander spawns with 0 ammo");
    assert_eq!(
        DroneKind::Commander.weapon_stats(&cfg).unwrap().damage,
        cfg.weapons.light_gun.damage
    );

    // Arm Commander with LightAmmo and verify it fires light_gun at an enemy LightCombat drone
    let cmdr_pos = app
        .world()
        .get::<Transform>(cmdr_e)
        .unwrap()
        .translation
        .truncate();
    {
        let mut c = app.world_mut().get_mut::<CombatUnit>(cmdr_e).unwrap();
        c.ammo = c.max_ammo;
        c.ready_to_deploy = true;
        c.move_target = None;
    }
    let enemy_e = {
        let mut commands = app.world_mut().commands();
        let e = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Red,
            DroneKind::LightCombat,
            cmdr_pos + Vec2::new(110.0, 0.0),
        );
        let mut ecu = CombatUnit::new(
            DroneKind::LightCombat,
            cfg.drones.light_combat.storage_capacity,
        );
        ecu.ammo = 0.0;
        ecu.ready_to_deploy = true;
        commands.entity(e).try_insert(ecu);
        e
    };
    app.world_mut().flush();
    app.world_mut()
        .resource_mut::<sim::fog::FogOfWar>()
        .debug_reveal_all = true;

    let enemy_hp_before = app.world().get::<Health>(enemy_e).unwrap().current;
    let ammo_before = app.world().get::<CombatUnit>(cmdr_e).unwrap().ammo;
    for _ in 0..30 {
        app.world_mut()
            .get_mut::<CombatUnit>(cmdr_e)
            .unwrap()
            .move_target = None;
        app.update();
    }
    let ammo_after = app.world().get::<CombatUnit>(cmdr_e).unwrap().ammo;
    let enemy_hp_after = app
        .world()
        .get::<Health>(enemy_e)
        .map(|h| h.current)
        .unwrap_or(0.0);
    assert!(
        ammo_after < ammo_before && enemy_hp_after < enemy_hp_before,
        "Commander must fire LightAmmo using light_gun (ammo {ammo_before}->{ammo_after}, enemy HP {enemy_hp_before}->{enemy_hp_after})"
    );
}

#[test]
fn commander_anchors_bg_behind_artillery_rallies_reinforcements_and_caps_group_speed() {
    use sim::battle_groups::{BattleGroupsState, sector_cell_center, sector_cell_for_pos};
    use sim::config::EnemyAiMode;
    use sim::types::*;

    let mut app = common::build_sim_app_with_step(50);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
        cfg.map.rivers_enabled = false;
        cfg.map.cliffs_enabled = false;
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
    let hold_cell = (hub_col + 4, hub_row);
    let hold_center = sector_cell_center(hold_cell, &cfg);
    let start_base = sector_cell_center((hub_col + 1, hub_row), &cfg);

    let spawn_armed = |app: &mut App, kind: DroneKind, pos: Vec2| -> Entity {
        let mut commands = app.world_mut().commands();
        let e = sim::map::spawn_drone(&mut commands, &cfg, Faction::Blue, kind, pos);
        let mut cu = CombatUnit::new(kind, kind.stats(&cfg).storage_capacity);
        cu.ammo = cu.max_ammo;
        cu.ready_to_deploy = true;
        commands.entity(e).try_insert((cu, UnlimitedSupplies));
        e
    };

    // 1. Spawn 1 Commander + 2 Lights + 1 Heavy + 1 Artillery tightly grouped at `start_base`
    let cmdr = spawn_armed(&mut app, DroneKind::Commander, start_base);
    let l1 = spawn_armed(
        &mut app,
        DroneKind::LightCombat,
        start_base + Vec2::new(40.0, -25.0),
    );
    let l2 = spawn_armed(
        &mut app,
        DroneKind::LightCombat,
        start_base + Vec2::new(40.0, 25.0),
    );
    let heavy = spawn_armed(
        &mut app,
        DroneKind::HeavyCombat,
        start_base + Vec2::new(25.0, 0.0),
    );
    let arty = spawn_armed(
        &mut app,
        DroneKind::Artillery,
        start_base + Vec2::new(15.0, -30.0),
    );
    app.world_mut().flush();
    app.update();
    app.update();

    assert_eq!(
        app.world()
            .resource::<BattleGroupsState>()
            .blue_groups
            .len(),
        1
    );
    assert!(
        app.world_mut()
            .resource_mut::<BattleGroupsState>()
            .set_group_hold_line(Faction::Blue, 1, vec![hold_cell], Some(blue_hub), &cfg)
    );
    app.update();

    // 2. Slowest-member speed check: Commander (76) and Heavy (70) must NOT move faster than
    //    Artillery (48) during normal group movement!
    let group_speed = app
        .world()
        .resource::<BattleGroupsState>()
        .group(Faction::Blue, 1)
        .unwrap()
        .group_move_speed;
    let expected_slowest = cfg.drones.artillery.speed;
    assert!(
        (group_speed - expected_slowest).abs() < 0.1,
        "BG group_move_speed must equal slowest member (Artillery={expected_slowest}), got {group_speed}"
    );
    // Allow tracked units to clear initial spawn spacing & accelerate to steady-state cruise speed.
    for _ in 0..40 {
        app.update();
    }
    let cmdr_p0 = app
        .world()
        .get::<Transform>(cmdr)
        .unwrap()
        .translation
        .truncate();
    let heavy_p0 = app
        .world()
        .get::<Transform>(heavy)
        .unwrap()
        .translation
        .truncate();
    for _ in 0..20 {
        // 1.0 second
        app.update();
    }
    let cmdr_p1 = app
        .world()
        .get::<Transform>(cmdr)
        .unwrap()
        .translation
        .truncate();
    let heavy_p1 = app
        .world()
        .get::<Transform>(heavy)
        .unwrap()
        .translation
        .truncate();
    let cmdr_dist = cmdr_p0.distance(cmdr_p1);
    let heavy_dist = heavy_p0.distance(heavy_p1);
    assert!(
        cmdr_dist <= expected_slowest * 1.15 && cmdr_dist >= expected_slowest * 0.35,
        "Commander must move at slowest-member speed ({expected_slowest} u/s), moved {cmdr_dist:.1}u in 1s"
    );
    assert!(
        heavy_dist <= expected_slowest * 1.15,
        "HeavyCombat must not outrun slowest member ({expected_slowest} u/s), moved {heavy_dist:.1}u in 1s"
    );

    // 3. New reinforcement deployed to BG 1 back at Hub must rally to the COMMANDER's current
    //    location, NOT directly to the Hold location!
    let cmdr_live = app
        .world()
        .get::<Transform>(cmdr)
        .unwrap()
        .translation
        .truncate();
    assert!(
        cmdr_live.distance(hold_center) > 600.0,
        "Commander should still be mid-march well west of Hold sector"
    );
    let new_light = spawn_armed(
        &mut app,
        DroneKind::LightCombat,
        blue_hub + Vec2::new(-40.0, 0.0),
    );
    app.world_mut().flush();
    app.update();
    app.update();
    let new_tgt = app
        .world()
        .get::<CombatUnit>(new_light)
        .unwrap()
        .move_target
        .expect("Newly deployed BG unit must get a rally target");
    let cmdr_now = app
        .world()
        .get::<Transform>(cmdr)
        .unwrap()
        .translation
        .truncate();
    assert!(
        new_tgt.distance(cmdr_now) < 100.0 && new_tgt.distance(hold_center) > 400.0,
        "Newly deployed unit must rally to Commander ({cmdr_now:?}), NOT Hold ({hold_center:?}); got tgt={new_tgt:?}"
    );

    // 4. Deployed formation order: place BG inside the Hold sector -> Commander MUST position
    //    strictly behind Artillery (cmdr.x < arty.x < heavy.x < light.x)!
    for &(e, dx) in &[
        (l1, 0.0_f32),
        (l2, 0.0),
        (new_light, 0.0),
        (heavy, -70.0),
        (arty, -145.0),
        (cmdr, -195.0),
    ] {
        app.world_mut().get_mut::<Transform>(e).unwrap().translation =
            (hold_center + Vec2::new(dx, 0.0)).extend(2.0);
        app.world_mut()
            .get_mut::<CombatUnit>(e)
            .unwrap()
            .joined_bg_formation = true;
    }
    app.update();
    app.update();

    let cmdr_slot = app
        .world()
        .get::<CombatUnit>(cmdr)
        .unwrap()
        .move_target
        .unwrap();
    let arty_slot = app
        .world()
        .get::<CombatUnit>(arty)
        .unwrap()
        .move_target
        .unwrap();
    let heavy_slot = app
        .world()
        .get::<CombatUnit>(heavy)
        .unwrap()
        .move_target
        .unwrap();
    let light_slot = app
        .world()
        .get::<CombatUnit>(l1)
        .unwrap()
        .move_target
        .unwrap();
    assert!(
        cmdr_slot.x < arty_slot.x - 20.0
            && arty_slot.x < heavy_slot.x - 20.0
            && heavy_slot.x < light_slot.x - 20.0,
        "Deployed BG order must be Commander < Artillery < Heavy < Light: cmdr={:.1}, arty={:.1}, heavy={:.1}, light={:.1}",
        cmdr_slot.x,
        arty_slot.x,
        heavy_slot.x,
        light_slot.x
    );
}

#[test]
fn commander_destruction_locks_bg_orders_until_replacement_reaches_sector_while_defending() {
    use sim::battle_groups::{BattleGroupsState, sector_cell_center, sector_cell_for_pos};
    use sim::config::EnemyAiMode;
    use sim::types::*;

    let mut app = common::build_sim_app_with_step(100);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.update();
    app.update();
    app.world_mut()
        .resource_mut::<sim::fog::FogOfWar>()
        .debug_reveal_all = true;

    let cfg = app.world().resource::<GameConfig>().clone();
    let blue_hub = app
        .world()
        .resource::<sim::territory::TerritoryState>()
        .blue_front
        .hub_pos
        .expect("Blue Hub deployed");
    let (hub_col, hub_row) = sector_cell_for_pos(blue_hub, &cfg);
    let hold_cell = (hub_col + 3, hub_row);
    let new_hold_cell = (hub_col + 4, hub_row);
    let hold_center = sector_cell_center(hold_cell, &cfg);

    let spawn_armed =
        |app: &mut App, faction: Faction, kind: DroneKind, pos: Vec2, armed: bool| -> Entity {
            let mut commands = app.world_mut().commands();
            let e = sim::map::spawn_drone(&mut commands, &cfg, faction, kind, pos);
            let mut cu = CombatUnit::new(kind, kind.stats(&cfg).storage_capacity);
            cu.ammo = if armed { cu.max_ammo } else { 0.0 };
            cu.ready_to_deploy = true;
            if armed {
                commands.entity(e).try_insert((cu, UnlimitedSupplies));
            } else {
                commands.entity(e).try_insert(cu);
            }
            e
        };

    let cmdr = spawn_armed(
        &mut app,
        Faction::Blue,
        DroneKind::Commander,
        hold_center + Vec2::new(-160.0, 0.0),
        true,
    );
    let l1 = spawn_armed(
        &mut app,
        Faction::Blue,
        DroneKind::LightCombat,
        hold_center + Vec2::new(0.0, -30.0),
        true,
    );
    let l2 = spawn_armed(
        &mut app,
        Faction::Blue,
        DroneKind::LightCombat,
        hold_center + Vec2::new(0.0, 30.0),
        true,
    );
    app.world_mut().flush();
    app.update();
    app.update();

    assert!(
        app.world_mut()
            .resource_mut::<BattleGroupsState>()
            .set_group_hold_line(Faction::Blue, 1, vec![hold_cell], Some(blue_hub), &cfg)
    );
    app.update();
    assert!(
        app.world()
            .resource::<BattleGroupsState>()
            .can_receive_orders(Faction::Blue, 1)
    );

    // 1. Destroy the Commander -> BG 1 MUST be locked from receiving new movement orders!
    app.world_mut().despawn(cmdr);
    app.update();
    app.update();
    {
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        assert!(
            !bgs.can_receive_orders(Faction::Blue, 1),
            "BG without Commander must NOT be allowed to receive new movement orders"
        );
        assert!(
            !bgs.set_group_hold_line(Faction::Blue, 1, vec![new_hold_cell], Some(blue_hub), &cfg),
            "set_group_hold_line must be rejected while Commander is destroyed"
        );
        bgs.set_group_stance(Faction::Blue, 1, MovementStance::Retreat);
        assert_eq!(
            bgs.group(Faction::Blue, 1).unwrap().stance,
            MovementStance::Hold,
            "set_group_stance must be ignored while Commander is destroyed"
        );
        assert_eq!(
            bgs.group(Faction::Blue, 1).unwrap().hold_sector_line,
            vec![hold_cell]
        );
    }

    // 2. While headless, surviving Lights hold position and still fire & defend themselves!
    let enemy = spawn_armed(
        &mut app,
        Faction::Red,
        DroneKind::HeavyCombat,
        hold_center + Vec2::new(110.0, 0.0),
        false,
    );
    app.world_mut().flush();
    let enemy_hp0 = app.world().get::<Health>(enemy).unwrap().current;
    for _ in 0..25 {
        app.update();
    }
    let enemy_hp1 = app
        .world()
        .get::<Health>(enemy)
        .map(|h| h.current)
        .unwrap_or(0.0);
    assert!(
        enemy_hp1 < enemy_hp0,
        "Headless BG units must still fire and defend themselves (enemy HP {enemy_hp0}->{enemy_hp1})"
    );
    assert!(
        app.world()
            .get::<CombatUnit>(l1)
            .unwrap()
            .move_target
            .is_none()
            && app
                .world()
                .get::<CombatUnit>(l2)
                .unwrap()
                .move_target
                .is_none(),
        "Headless BG units must hold ground in place"
    );

    // 3. Spawn a replacement Commander back at Blue Hub -> fills BG 1's vacancy (no BG 2 created!),
    //    keeps orders locked while en route, and unlocks orders once it reaches the Hold sector!
    let repl_cmdr = spawn_armed(
        &mut app,
        Faction::Blue,
        DroneKind::Commander,
        blue_hub + Vec2::new(60.0, 0.0),
        true,
    );
    app.world_mut().flush();
    app.update();
    app.update();
    {
        let bgs = app.world().resource::<BattleGroupsState>();
        assert_eq!(
            bgs.blue_groups.len(),
            1,
            "Replacement Commander must fill BG 1 vacancy instead of creating BG 2"
        );
        assert!(
            !bgs.can_receive_orders(Faction::Blue, 1),
            "Orders must remain locked while replacement Commander has not yet reached BG 1's sector"
        );
        assert!(
            app.world()
                .get::<CombatUnit>(repl_cmdr)
                .unwrap()
                .move_target
                .is_some(),
            "Replacement Commander must route toward BG 1's sector"
        );
    }

    // Move replacement Commander into BG 1's Hold sector -> orders unlock immediately!
    app.world_mut()
        .get_mut::<Transform>(repl_cmdr)
        .unwrap()
        .translation = (hold_center + Vec2::new(-120.0, 0.0)).extend(2.0);
    app.update();
    app.update();
    {
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        assert!(
            bgs.can_receive_orders(Faction::Blue, 1),
            "Orders must unlock once replacement Commander reaches BG 1's sector"
        );
        assert!(
            bgs.set_group_hold_line(Faction::Blue, 1, vec![new_hold_cell], Some(blue_hub), &cfg),
            "New Hold order must succeed once replacement Commander reaches the sector"
        );
    }
}

#[test]
fn spawner_test_spawns_commanders_and_forms_battle_groups_for_both_factions() {
    use sim::battle_groups::BattleGroupsState;
    use sim::config::{EnemyAiDifficulty, EnemyAiMode};
    use sim::types::*;

    let mut app = common::build_sim_app_with_step(100);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Spawner;
        cfg.enemy_ai.difficulty = EnemyAiDifficulty::Medium;
        cfg.enemy_ai.spawner.blue_spawner_enabled = true;
        cfg.enemy_ai.spawner.medium.grace_period_secs = 2.0;
        cfg.enemy_ai.spawner.medium.commander_interval_secs = 12.0;
    }
    app.update();

    // Run 6 seconds (past 2s grace period) -> both factions spawn opening Commander & form BG 1
    for _ in 0..60 {
        app.update();
    }
    let red_cmdrs = app
        .world_mut()
        .query::<(&Faction, &Drone)>()
        .iter(app.world())
        .filter(|(f, d)| **f == Faction::Red && d.kind == DroneKind::Commander)
        .count();
    let blue_cmdrs = app
        .world_mut()
        .query::<(&Faction, &Drone)>()
        .iter(app.world())
        .filter(|(f, d)| **f == Faction::Blue && d.kind == DroneKind::Commander)
        .count();
    assert!(red_cmdrs >= 1, "Red spawner must spawn opening Commander");
    assert!(blue_cmdrs >= 1, "Blue spawner must spawn opening Commander");

    let bgs = app.world().resource::<BattleGroupsState>();
    assert!(
        !bgs.red_groups.is_empty() && bgs.red_groups[0].command_ready,
        "Red spawner opening Commander must create a command-ready BG 1"
    );
    assert!(
        !bgs.blue_groups.is_empty() && bgs.blue_groups[0].command_ready,
        "Blue spawner opening Commander must create a command-ready BG 1"
    );
}

#[test]
fn bg_maintains_line_formation_without_clumping_during_new_hold_order_transit() {
    use sim::battle_groups::{BattleGroupsState, sector_cell_center, sector_cell_for_pos};
    use sim::config::EnemyAiMode;
    use sim::types::*;

    let mut app = common::build_sim_app_with_step(50);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
        cfg.map.rivers_enabled = false;
        cfg.map.cliffs_enabled = false;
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
    let cell_a = (hub_col + 2, hub_row);
    let cell_b = (hub_col + 4, hub_row);
    let center_a = sector_cell_center(cell_a, &cfg);
    common::clear_procedural_terrain_near(&mut app, center_a + Vec2::new(400.0, 0.0), 1200.0);

    let spawn_armed = |app: &mut App, kind: DroneKind, pos: Vec2| -> Entity {
        let mut commands = app.world_mut().commands();
        let e = sim::map::spawn_drone(&mut commands, &cfg, Faction::Blue, kind, pos);
        let mut cu = CombatUnit::new(kind, kind.stats(&cfg).storage_capacity);
        cu.ammo = cu.max_ammo;
        cu.ready_to_deploy = true;
        cu.joined_bg_formation = true;
        commands.entity(e).try_insert((cu, UnlimitedSupplies));
        e
    };

    // Deploy 1 Commander + 1 Heavy + 9 Lights in a crisp vertical line at Sector A
    let cmdr = spawn_armed(
        &mut app,
        DroneKind::Commander,
        center_a + Vec2::new(-205.0, 0.0),
    );
    let heavy = spawn_armed(
        &mut app,
        DroneKind::HeavyCombat,
        center_a + Vec2::new(-72.0, 0.0),
    );
    let mut lights = Vec::new();
    for i in 0..9 {
        let y = ((i as f32 + 0.5) / 9.0 - 0.5) * 380.0;
        lights.push(spawn_armed(
            &mut app,
            DroneKind::LightCombat,
            center_a + Vec2::new(0.0, y),
        ));
    }
    app.world_mut().flush();
    app.update();
    app.update();

    assert!(
        app.world_mut()
            .resource_mut::<BattleGroupsState>()
            .set_group_hold_line(Faction::Blue, 1, vec![cell_a], Some(blue_hub), &cfg)
    );
    for _ in 0..20 {
        app.update();
    }

    // Issue a new Hold order 2 sectors East -> BG must maintain its vertical line & layering
    // throughout EVERY stage of transit without collapsing into a clump!
    assert!(
        app.world_mut()
            .resource_mut::<BattleGroupsState>()
            .set_group_hold_line(Faction::Blue, 1, vec![cell_b], Some(blue_hub), &cfg)
    );

    for sec in 1..=10 {
        for _ in 0..20 {
            app.update();
        }
        let cpos = app
            .world()
            .get::<Transform>(cmdr)
            .unwrap()
            .translation
            .truncate();
        let hpos = app
            .world()
            .get::<Transform>(heavy)
            .unwrap()
            .translation
            .truncate();
        let lpos: Vec<Vec2> = lights
            .iter()
            .map(|&e| {
                app.world()
                    .get::<Transform>(e)
                    .unwrap()
                    .translation
                    .truncate()
            })
            .collect();
        let min_y = lpos.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        let max_y = lpos.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
        let min_x = lpos.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
        let max_x = lpos.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
        let mean_lx = lpos.iter().map(|p| p.x).sum::<f32>() / lpos.len() as f32;
        let y_span = max_y - min_y;
        let x_spread = max_x - min_x;

        assert!(
            y_span >= 280.0,
            "At t={sec}s of transit, 9 Lights collapsed vertically (y_span={y_span:.1}u < 280u)"
        );
        assert!(
            x_spread <= 35.0,
            "At t={sec}s of transit, 9 Lights broke out of a straight line (x_spread={x_spread:.1}u > 35u)"
        );
        assert!(
            cpos.x < hpos.x - 60.0 && hpos.x < mean_lx - 40.0,
            "At t={sec}s of transit, layering broke: cmdr.x={:.1}, heavy.x={:.1}, lights_mean_x={:.1}",
            cpos.x,
            hpos.x,
            mean_lx
        );
        // Check lateral Y order stays strictly preserved (no crossing/tangling!)
        for w in lpos.windows(2) {
            assert!(
                w[1].y > w[0].y + 15.0,
                "At t={sec}s of transit, Lights crossed/bunched laterally: {:.1} vs {:.1}",
                w[0].y,
                w[1].y
            );
        }
    }
}

#[test]
fn full_bg_with_two_row_lcds_stays_strictly_inside_assigned_sector() {
    use sim::battle_groups::{
        BattleGroupsState, point_inside_sector_line, sector_cell_center, sector_cell_for_pos,
    };
    use sim::config::EnemyAiMode;
    use sim::types::*;

    let mut app = common::build_sim_app_with_step(50);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
        cfg.map.rivers_enabled = false;
        cfg.map.cliffs_enabled = false;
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
    let hold_cell = (hub_col + 3, hub_row);
    let hold_center = sector_cell_center(hold_cell, &cfg);
    common::clear_procedural_terrain_near(&mut app, hold_center, 800.0);

    let spawn_armed = |app: &mut App, kind: DroneKind, pos: Vec2| -> Entity {
        let mut commands = app.world_mut().commands();
        let e = sim::map::spawn_drone(&mut commands, &cfg, Faction::Blue, kind, pos);
        let mut cu = CombatUnit::new(kind, kind.stats(&cfg).storage_capacity);
        cu.ammo = cu.max_ammo;
        cu.ready_to_deploy = true;
        cu.joined_bg_formation = true;
        commands.entity(e).try_insert((cu, UnlimitedSupplies));
        e
    };

    // Max-size BG: 1 Commander + 20 Lights (2 rows) + 5 Heavies + 2 Artillery in a single sector!
    let cmdr = spawn_armed(
        &mut app,
        DroneKind::Commander,
        hold_center + Vec2::new(-180.0, 0.0),
    );
    let mut lights = Vec::new();
    for i in 0..20 {
        let y = ((i % 10) as f32 - 4.5) * 40.0;
        let x = if i < 10 { 0.0 } else { -38.0 };
        lights.push(spawn_armed(
            &mut app,
            DroneKind::LightCombat,
            hold_center + Vec2::new(x, y),
        ));
    }
    let mut heavies = Vec::new();
    for i in 0..5 {
        heavies.push(spawn_armed(
            &mut app,
            DroneKind::HeavyCombat,
            hold_center + Vec2::new(-95.0, (i as f32 - 2.0) * 65.0),
        ));
    }
    let mut artys = Vec::new();
    for i in 0..2 {
        artys.push(spawn_armed(
            &mut app,
            DroneKind::Artillery,
            hold_center + Vec2::new(-155.0, (i as f32 - 0.5) * 90.0),
        ));
    }
    app.world_mut().flush();
    app.update();
    app.update();

    assert!(
        app.world_mut()
            .resource_mut::<BattleGroupsState>()
            .set_group_hold_line(Faction::Blue, 1, vec![hold_cell], Some(blue_hub), &cfg)
    );
    for _ in 0..10 {
        app.update();
    }

    // Verify EVERY unit's assigned formation slot stays strictly inside `hold_cell` with body margin
    for (label, list, pad) in [
        (
            "Commander",
            vec![cmdr],
            cfg.drones.commander.body_radius + 8.0,
        ),
        (
            "Artillery",
            artys.clone(),
            cfg.drones.artillery.body_radius + 6.0,
        ),
        (
            "Heavy",
            heavies.clone(),
            cfg.drones.heavy_combat.body_radius + 6.0,
        ),
        (
            "Light",
            lights.clone(),
            cfg.drones.light_combat.body_radius + 4.0,
        ),
    ] {
        for e in list {
            let tgt = app
                .world()
                .get::<CombatUnit>(e)
                .unwrap()
                .move_target
                .expect("Deployed unit must have formation target");
            assert_eq!(
                sector_cell_for_pos(tgt, &cfg),
                hold_cell,
                "{label} slot {tgt:?} spilled outside assigned sector {hold_cell:?}"
            );
            assert!(
                point_inside_sector_line(tgt, &[hold_cell], pad, &cfg),
                "{label} slot {tgt:?} is too close to the sector border (required pad {pad}u)"
            );
        }
    }

    // Verify strict back-to-front layering even with 2-row LCDs: Commander < Artillery < Heavy < Light
    let cmdr_x = app
        .world()
        .get::<CombatUnit>(cmdr)
        .unwrap()
        .move_target
        .unwrap()
        .x;
    let arty_max_x = artys
        .iter()
        .map(|&e| {
            app.world()
                .get::<CombatUnit>(e)
                .unwrap()
                .move_target
                .unwrap()
                .x
        })
        .fold(f32::NEG_INFINITY, f32::max);
    let heavy_min_x = heavies
        .iter()
        .map(|&e| {
            app.world()
                .get::<CombatUnit>(e)
                .unwrap()
                .move_target
                .unwrap()
                .x
        })
        .fold(f32::INFINITY, f32::min);
    let light_min_x = lights
        .iter()
        .map(|&e| {
            app.world()
                .get::<CombatUnit>(e)
                .unwrap()
                .move_target
                .unwrap()
                .x
        })
        .fold(f32::INFINITY, f32::min);
    assert!(
        cmdr_x < arty_max_x - 20.0
            && arty_max_x < heavy_min_x - 20.0
            && heavy_min_x < light_min_x - 20.0,
        "2-row LCD layering must remain Commander < Artillery < Heavy < Light: cmdr={cmdr_x:.1}, arty={arty_max_x:.1}, heavy={heavy_min_x:.1}, light_rear={light_min_x:.1}"
    );
}

#[test]
fn doubled_map_keeps_resource_and_terrain_feature_counts_unchanged() {
    use sim::cliffs::TerrainElevation;
    use sim::types::*;
    use std::collections::HashSet;

    let mut app = common::build_sim_app_with_step(50);
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    assert_eq!(cfg.map.width, 20000.0);
    assert_eq!(cfg.map.height, 10000.0);
    assert_eq!(cfg.map.extra_scrap_heaps, 10);
    assert_eq!(cfg.map.extra_ore_deposits, 5);
    assert_eq!(cfg.map.forest_patches, 6);
    assert_eq!(cfg.map.water_bodies, 3);
    assert_eq!(cfg.map.oil_patches, 2);
    assert_eq!(cfg.map.rivers_min, 1);
    assert_eq!(cfg.map.rivers_max, 2);
    assert!(
        cfg.map.cliff_coverage <= 0.05,
        "cliff_coverage should stay scaled for 4x map area, got {}",
        cfg.map.cliff_coverage
    );

    let ore_patches: HashSet<u32> = app
        .world_mut()
        .query::<&OreDeposit>()
        .iter(app.world())
        .map(|o| o.patch_id)
        .collect();
    assert!(
        ore_patches.len() <= cfg.map.extra_ore_deposits + 2,
        "Ore patch count should not grow with doubled map dimensions (got {})",
        ore_patches.len()
    );

    let oil_reservoirs = app.world().resource::<OilReservoirs>().reservoirs.len();
    assert!(
        oil_reservoirs <= cfg.map.oil_patches * 2,
        "Oil reservoir count should stay at most 2 mirrored per configured pair (got {oil_reservoirs})"
    );

    let terrain = app.world().resource::<TerrainElevation>();
    let total_tiles = (terrain.cols * terrain.rows).max(1);
    let elevated_tiles = terrain.elevation.iter().filter(|&&e| e > 0).count();
    let elevated_frac = elevated_tiles as f32 / total_tiles as f32;
    assert!(
        elevated_frac <= 0.09,
        "Plateau area fraction on 20k x 10k map should remain scaled down (got {:.3})",
        elevated_frac
    );
}

#[test]
fn artillery_engages_visible_enemy_across_entirety_of_next_sector() {
    use sim::battle_groups::{
        BattleGroupsState, sector_cell_center, sector_cell_for_pos, sector_cell_size,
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
    let hold_cell = (hub_col + 3, hub_row);
    let next_cell = (hub_col + 4, hub_row);
    let hold_center = sector_cell_center(hold_cell, &cfg);
    let next_center = sector_cell_center(next_cell, &cfg);
    let sector_sz = sector_cell_size(&cfg);
    common::clear_procedural_terrain_near(&mut app, (hold_center + next_center) * 0.5, 1600.0);
    app.world_mut()
        .resource_mut::<sim::fog::FogOfWar>()
        .debug_reveal_all = true;

    let spawn_ready = |app: &mut App, faction: Faction, kind: DroneKind, pos: Vec2| -> Entity {
        let mut commands = app.world_mut().commands();
        let e = sim::map::spawn_drone(&mut commands, &cfg, faction, kind, pos);
        let mut cu = CombatUnit::new(kind, kind.stats(&cfg).storage_capacity);
        cu.ammo = cu.max_ammo;
        cu.ready_to_deploy = true;
        commands.entity(e).try_insert((cu, UnlimitedSupplies));
        e
    };

    // Deploy a 2-row-LCD Battle Group (Commander + 20 Lights + 2 Artillery) in `hold_cell`
    let _cmdr = spawn_ready(
        &mut app,
        Faction::Blue,
        DroneKind::Commander,
        hold_center + Vec2::new(-200.0, 0.0),
    );
    for i in 0..20 {
        let dy = (i as f32 - 9.5) * 24.0;
        spawn_ready(
            &mut app,
            Faction::Blue,
            DroneKind::LightCombat,
            hold_center + Vec2::new(-10.0, dy),
        );
    }
    let arty = spawn_ready(
        &mut app,
        Faction::Blue,
        DroneKind::Artillery,
        hold_center + Vec2::new(-165.0, 0.0),
    );
    app.world_mut().flush();
    app.update();
    app.update();

    assert!(
        app.world_mut()
            .resource_mut::<BattleGroupsState>()
            .set_group_hold_line(Faction::Blue, 1, vec![hold_cell], Some(blue_hub), &cfg)
    );
    for _ in 0..10 {
        app.update();
    }

    // Snap Artillery onto its assigned 2-row-LCD rear slot inside `hold_cell`
    let arty_slot = app
        .world()
        .get::<CombatUnit>(arty)
        .unwrap()
        .move_target
        .expect("Artillery assigned a deployed rear slot");
    app.world_mut()
        .get_mut::<Transform>(arty)
        .unwrap()
        .translation = arty_slot.extend(2.0);

    // Place a visible enemy Heavy at the FAR CORNER of the entire next sector `(c + 1, r)`
    let far_corner = next_center + Vec2::new(sector_sz.x * 0.45, sector_sz.y * 0.45);
    let enemy = {
        let mut commands = app.world_mut().commands();
        let e = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Red,
            DroneKind::HeavyCombat,
            far_corner,
        );
        // Keep enemy stationary with 0 ammo so it stays at the far corner under bombardment
        let mut cu = CombatUnit::new(DroneKind::HeavyCombat, 20.0);
        cu.ammo = 0.0;
        cu.ready_to_deploy = false;
        commands.entity(e).try_insert(cu);
        e
    };
    app.world_mut().flush();
    let initial_hp = app.world().get::<Health>(enemy).unwrap().current;

    // Run ~12 seconds so Artillery fires and shells travel across the full next sector
    for _ in 0..120 {
        // Pin enemy at far corner so only artillery range is tested
        if let Some(mut tf) = app.world_mut().get_mut::<Transform>(enemy) {
            tf.translation = far_corner.extend(2.0);
        }
        app.update();
    }

    let enemy_damaged_or_destroyed = app
        .world()
        .get::<Health>(enemy)
        .is_none_or(|h| h.current < initial_hp - 1.0);
    assert!(
        enemy_damaged_or_destroyed,
        "Artillery at {arty_slot:?} (range={:.0}) must hit visible enemy at far corner of next sector {far_corner:?} (dist={:.1}, hp={:.1}/{:.1})",
        cfg.weapons.heavy_cannon.range,
        arty_slot.distance(far_corner),
        app.world()
            .get::<Health>(enemy)
            .map(|h| h.current)
            .unwrap_or(0.0),
        initial_hp
    );
}

#[test]
fn bg_short_move_uses_standard_formation_long_move_uses_column_and_transitions_in_penultimate_sector()
 {
    use sim::battle_groups::{BattleGroupMember, BattleGroupsState, sector_cell_center};
    use sim::fog::FogOfWar;
    use sim::map::spawn_drone;
    use sim::nav::NavGrid;
    use sim::types::*;

    let mut app = common::build_sim_app();
    app.insert_resource(sim::core::SimRng::from_seed(42));
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
        cfg.map.rivers_enabled = false;
        cfg.map.cliffs_enabled = false;
    }
    for _ in 0..2 {
        app.update();
    }

    let cfg = app.world().resource::<GameConfig>().clone();
    let mid_row = cfg.territory.sector_grid_rows / 2;
    let start_cell = (6usize, mid_row);
    let short_dest = (9usize, mid_row); // 3 sectors away (<= bg_column_min_sectors = 3)
    let long_dest = (12usize, mid_row); // 6 sectors away (> 3)
    let mid_cell = (10usize, mid_row); // 2 sectors away from long_dest
    let penult_cell = (11usize, mid_row); // 1 sector away from long_dest (penultimate!)

    // Clear terrain across the entire march corridor (including adjacent HPA* chunk margins)
    let clear_r = sim::battle_groups::sector_cell_size(&cfg).x * 1.25;
    for col in 5..=13 {
        common::clear_procedural_terrain_near(
            &mut app,
            sector_cell_center((col, mid_row), &cfg),
            clear_r,
        );
    }
    app.world_mut().resource_mut::<FogOfWar>().debug_reveal_all = true;
    app.world_mut().resource_mut::<NavGrid>().refresh_timer = 999.0;
    for _ in 0..3 {
        app.update();
    }

    // Spawn a full-composition Blue Battle Group anchored at `start_cell`
    let anchor = sector_cell_center(start_cell, &cfg);
    let mut lights = Vec::new();
    let mut heavies = Vec::new();
    let mut artys = Vec::new();
    let cmdr_e = {
        let mut commands = app.world_mut().commands();
        let cmdr_e = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Commander,
            anchor,
        );
        commands.entity(cmdr_e).insert((
            UnlimitedSupplies,
            UnlimitedPower,
            BattleGroupMember { group_id: 1 },
        ));
        for i in 0..12 {
            let off = Vec2::new(140.0, (i as f32 - 5.5) * 32.0);
            let e = spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::LightCombat,
                anchor + off,
            );
            commands.entity(e).insert((
                UnlimitedSupplies,
                UnlimitedPower,
                BattleGroupMember { group_id: 1 },
            ));
            lights.push(e);
        }
        for i in 0..4 {
            let off = Vec2::new(80.0, (i as f32 - 1.5) * 44.0);
            let e = spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::HeavyCombat,
                anchor + off,
            );
            commands.entity(e).insert((
                UnlimitedSupplies,
                UnlimitedPower,
                BattleGroupMember { group_id: 1 },
            ));
            heavies.push(e);
        }
        for i in 0..2 {
            let off = Vec2::new(40.0, (i as f32 - 0.5) * 48.0);
            let e = spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::Artillery,
                anchor + off,
            );
            commands.entity(e).insert((
                UnlimitedSupplies,
                UnlimitedPower,
                BattleGroupMember { group_id: 1 },
            ));
            artys.push(e);
        }
        cmdr_e
    };

    // Ensure BG 1 exists with its initial Hold line set before stepping, and all units start ready & joined
    {
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        if bgs.group(Faction::Blue, 1).is_none() {
            bgs.assign_unit_to_group(Faction::Blue, DroneKind::Commander, &cfg);
        }
        assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![short_dest], None, &cfg));
    }
    app.update();
    for &e in std::iter::once(&cmdr_e)
        .chain(lights.iter())
        .chain(heavies.iter())
        .chain(artys.iter())
    {
        if let Some(mut cu) = app.world_mut().get_mut::<CombatUnit>(e) {
            cu.ready_to_deploy = true;
            cu.joined_bg_formation = true;
        }
    }
    for _ in 0..2 {
        app.update();
    }

    let measure_targets = |app: &App, units: &[Entity]| -> (f32, f32, f32) {
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut sum_x = 0.0_f32;
        let mut cnt = 0usize;
        for &e in units {
            if let Some(t) = app.world().get::<CombatUnit>(e).and_then(|c| c.move_target) {
                min_y = min_y.min(t.y);
                max_y = max_y.max(t.y);
                sum_x += t.x;
                cnt += 1;
            }
        }
        let span_y = if cnt > 0 { max_y - min_y } else { 0.0 };
        let avg_x = if cnt > 0 { sum_x / cnt as f32 } else { 0.0 };
        (span_y, avg_x, cnt as f32)
    };

    // 1. Short move (3 sectors away -> standard formation, NOT column)
    {
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![short_dest], None, &cfg));
    }
    for _ in 0..3 {
        app.update();
    }
    {
        let g = app
            .world()
            .resource::<BattleGroupsState>()
            .group(Faction::Blue, 1)
            .unwrap();
        assert!(
            !g.in_column_march,
            "Short move (3 sectors <= bg_column_min_sectors) must stay in standard formation"
        );
        let (light_y_span, _, _) = measure_targets(&app, &lights);
        assert!(
            light_y_span > 160.0,
            "Standard transit formation should stay wide (light_y_span={light_y_span:.1})"
        );
    }

    // 2. Long move (6 sectors away -> narrow elongated column with Light > Heavy > Artillery > Commander)
    //    Start from a tight disorganized clump right around the Commander (worst-case staging blob)
    //    and simulate 260 ticks (13s) of real movement & collisions to verify actual unit positions
    //    form and hold a neat ordered column while advancing!
    let clump_center = app
        .world()
        .get::<Transform>(cmdr_e)
        .unwrap()
        .translation
        .truncate();
    for (idx, &e) in lights
        .iter()
        .chain(heavies.iter())
        .chain(artys.iter())
        .enumerate()
    {
        let ang = (idx as f32) * 0.7;
        let rad = 22.0 + (idx % 3) as f32 * 14.0;
        let p = clump_center + Vec2::from_angle(ang) * rad;
        app.world_mut().get_mut::<Transform>(e).unwrap().translation = p.extend(2.0);
    }
    let start_cmdr_x = clump_center.x;
    {
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![long_dest], None, &cfg));
    }
    for _ in 0..380 {
        app.update();
    }
    {
        let g = app
            .world()
            .resource::<BattleGroupsState>()
            .group(Faction::Blue, 1)
            .unwrap();
        assert!(
            g.in_column_march,
            "Long move (6 sectors > bg_column_min_sectors) must enter column formation"
        );
        let measure_actual = |units: &[Entity]| -> (f32, f32, f32, f32) {
            let mut min_y = f32::INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            let mut min_x = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut sum_x = 0.0_f32;
            let mut max_slot_err = 0.0_f32;
            for &e in units {
                let p = app
                    .world()
                    .get::<Transform>(e)
                    .unwrap()
                    .translation
                    .truncate();
                min_y = min_y.min(p.y);
                max_y = max_y.max(p.y);
                min_x = min_x.min(p.x);
                max_x = max_x.max(p.x);
                sum_x += p.x;
                if let Some(t) = app.world().get::<CombatUnit>(e).and_then(|c| c.move_target) {
                    max_slot_err = max_slot_err.max(p.distance(t));
                }
            }
            (
                max_y - min_y,
                max_x - min_x,
                sum_x / units.len() as f32,
                max_slot_err,
            )
        };
        let (light_y_span, light_x_span, light_avg_x, light_err) = measure_actual(&lights);
        let (heavy_y_span, _, heavy_avg_x, heavy_err) = measure_actual(&heavies);
        let (arty_y_span, _, arty_avg_x, arty_err) = measure_actual(&artys);
        let cmdr_x = app.world().get::<Transform>(cmdr_e).unwrap().translation.x;

        assert!(
            cmdr_x > start_cmdr_x + 40.0,
            "Formed column must actively advance forward toward destination (start_x={start_cmdr_x:.1}, cmdr_x={cmdr_x:.1})"
        );
        assert!(
            light_err < 25.0 && heavy_err < 25.0 && arty_err < 25.0,
            "Units must stay locked into their crisp column slots rather than clumping (err: L={light_err:.1}, H={heavy_err:.1}, A={arty_err:.1}, form_mult={:.2}, col_hdg={:?}, cmdr_x={cmdr_x:.1})",
            g.commander_formation_mult,
            g.column_heading,
        );
        assert!(
            light_y_span < 95.0 && heavy_y_span < 95.0 && arty_y_span < 95.0,
            "Actual column formation must stay narrow (light_y={light_y_span:.1}, heavy_y={heavy_y_span:.1}, arty_y={arty_y_span:.1})"
        );
        assert!(
            light_x_span > 80.0,
            "12 Lights in 3-abreast column should stretch longitudinally across 4 neat rows (light_x_span={light_x_span:.1})"
        );
        assert!(
            light_avg_x > heavy_avg_x + 45.0
                && heavy_avg_x > arty_avg_x + 45.0
                && arty_avg_x > cmdr_x + 35.0,
            "Actual column positions must maintain strict front-to-back order Light ({light_avg_x:.1}) > Heavy ({heavy_avg_x:.1}) > Artillery ({arty_avg_x:.1}) > Commander ({cmdr_x:.1})"
        );
    }

    // 3. Mid-march (2 sectors away from destination -> STILL in column)
    let mid_pos = sector_cell_center(mid_cell, &cfg);
    app.world_mut()
        .get_mut::<Transform>(cmdr_e)
        .unwrap()
        .translation = mid_pos.extend(2.0);
    for _ in 0..2 {
        app.update();
    }
    {
        let g = app
            .world()
            .resource::<BattleGroupsState>()
            .group(Faction::Blue, 1)
            .unwrap();
        assert!(
            g.in_column_march,
            "BG at 2 sectors away must remain in column march until reaching penultimate sector"
        );
    }

    // 4. Penultimate sector (1 sector away -> transitions back to standard wide formation!)
    let penult_pos = sector_cell_center(penult_cell, &cfg);
    app.world_mut()
        .get_mut::<Transform>(cmdr_e)
        .unwrap()
        .translation = penult_pos.extend(2.0);
    for _ in 0..2 {
        app.update();
    }
    {
        let g = app
            .world()
            .resource::<BattleGroupsState>()
            .group(Faction::Blue, 1)
            .unwrap();
        assert!(
            !g.in_column_march,
            "BG entering penultimate sector must transition back to standard formation"
        );
        let (light_y_span, _, _) = measure_targets(&app, &lights);
        assert!(
            light_y_span > 160.0,
            "After penultimate transition, BG should expand back to wide standard formation (light_y_span={light_y_span:.1})"
        );
    }
}

#[test]
fn light_combat_squads_group_by_eight_and_ifv_forms_dedicated_row_between_light_and_heavy() {
    use sim::battle_groups::{BattleGroupsState, sector_cell_center, sector_cell_for_pos};
    use sim::config::EnemyAiMode;
    use sim::types::*;

    let mut app = common::build_sim_app_with_step(100);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
        cfg.map.cliffs_enabled = false;
        cfg.map.rivers_enabled = false;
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
    let hold_cell = (hub_col + 2, hub_row);
    let hold_center = sector_cell_center(hold_cell, &cfg);
    common::clear_procedural_terrain_near(&mut app, hold_center, 1200.0);

    let spawn_ready = |app: &mut App, kind: DroneKind, pos: Vec2| -> Entity {
        let mut commands = app.world_mut().commands();
        let e = sim::map::spawn_drone(&mut commands, &cfg, Faction::Blue, kind, pos);
        let mut cu = CombatUnit::new(kind, kind.stats(&cfg).storage_capacity);
        cu.ammo = cu.max_ammo;
        cu.ready_to_deploy = true;
        cu.joined_bg_formation = true;
        commands.entity(e).try_insert((cu, UnlimitedSupplies));
        e
    };

    let _cmdr = spawn_ready(
        &mut app,
        DroneKind::Commander,
        hold_center + Vec2::new(-220.0, 0.0),
    );
    let lights: Vec<Entity> = (0..16)
        .map(|i| {
            let y = -220.0 + (i as f32 / 15.0) * 440.0;
            spawn_ready(
                &mut app,
                DroneKind::LightCombat,
                hold_center + Vec2::new(-6.0, y),
            )
        })
        .collect();
    // Spawn 5 IFVs -> BG cap (`max_ifv = 4`) must admit exactly 4 and leave the 5th unassigned!
    let ifvs: Vec<Entity> = (0..5)
        .map(|i| {
            spawn_ready(
                &mut app,
                DroneKind::Ifv,
                hold_center + Vec2::new(-50.0, -100.0 + i as f32 * 50.0),
            )
        })
        .collect();
    let heavies: Vec<Entity> = (0..2)
        .map(|i| {
            spawn_ready(
                &mut app,
                DroneKind::HeavyCombat,
                hold_center + Vec2::new(-95.0, -60.0 + i as f32 * 120.0),
            )
        })
        .collect();
    let _arty = spawn_ready(
        &mut app,
        DroneKind::Artillery,
        hold_center + Vec2::new(-150.0, 0.0),
    );

    app.update();
    {
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![hold_cell], Some(blue_hub), &cfg));
    }
    for _ in 0..4 {
        app.update();
    }

    // 1. Verify 16 LCDs are organized into two full squads of 8 (`squad_id` 0 and 1)
    let mut sq0_ys: Vec<f32> = Vec::new();
    let mut sq1_ys: Vec<f32> = Vec::new();
    let mut light_min_x = f32::INFINITY;
    for &e in &lights {
        let cu = app.world().get::<CombatUnit>(e).unwrap();
        let tgt = cu.move_target.expect("arrived LCD must have Hold slot");
        light_min_x = light_min_x.min(tgt.x);
        match cu.squad_id {
            Some(0) => sq0_ys.push(tgt.y),
            Some(1) => sq1_ys.push(tgt.y),
            other => panic!("Expected LCD squad_id 0 or 1, got {other:?}"),
        }
    }
    assert_eq!(sq0_ys.len(), 8, "Squad 0 must contain exactly 8 LCDs");
    assert_eq!(sq1_ys.len(), 8, "Squad 1 must contain exactly 8 LCDs");
    let sq0_min = sq0_ys.iter().copied().fold(f32::INFINITY, f32::min);
    let sq0_max = sq0_ys.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let sq1_min = sq1_ys.iter().copied().fold(f32::INFINITY, f32::min);
    let sq1_max = sq1_ys.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    assert!(
        sq0_max < sq1_min || sq1_max < sq0_min,
        "Squads 0 and 1 must hold contiguous non-interleaved slices along the Hold line (sq0=[{sq0_min:.1}..{sq0_max:.1}], sq1=[{sq1_min:.1}..{sq1_max:.1}])"
    );

    // 2. Verify BG IFV cap (`max_ifv == 4`) and dedicated IFV row strictly between Lights and Heavies
    let bg1 = app
        .world()
        .resource::<BattleGroupsState>()
        .group(Faction::Blue, 1)
        .unwrap();
    assert_eq!(bg1.ifv_count, 4, "BG 1 must cap IFVs at max_ifv=4");
    let assigned_ifvs: Vec<Entity> = ifvs
        .iter()
        .copied()
        .filter(|&e| {
            app.world()
                .get::<sim::battle_groups::BattleGroupMember>(e)
                .is_some()
        })
        .collect();
    assert_eq!(assigned_ifvs.len(), 4);

    let ifv_xs: Vec<f32> = assigned_ifvs
        .iter()
        .map(|&e| {
            app.world()
                .get::<CombatUnit>(e)
                .unwrap()
                .move_target
                .unwrap()
                .x
        })
        .collect();
    let heavy_xs: Vec<f32> = heavies
        .iter()
        .map(|&e| {
            app.world()
                .get::<CombatUnit>(e)
                .unwrap()
                .move_target
                .unwrap()
                .x
        })
        .collect();
    let ifv_max_x = ifv_xs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let ifv_min_x = ifv_xs.iter().copied().fold(f32::INFINITY, f32::min);
    let heavy_max_x = heavy_xs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    assert!(
        ifv_max_x < light_min_x - 15.0 && heavy_max_x < ifv_min_x - 15.0,
        "IFV row must sit strictly behind Light Combat and ahead of Heavy Combat (light_min_x={light_min_x:.1}, ifv=[{ifv_min_x:.1}..{ifv_max_x:.1}], heavy_max_x={heavy_max_x:.1})"
    );
}

#[test]
fn ifv_wide_move_stays_dismounted_while_column_move_mounts_one_squad_per_ifv_before_march_and_dismounts()
 {
    use sim::battle_groups::{BattleGroupsState, sector_cell_center, sector_cell_for_pos};
    use sim::config::EnemyAiMode;
    use sim::types::*;

    let mut app = common::build_sim_app_with_step(100);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
        cfg.map.cliffs_enabled = false;
        cfg.map.rivers_enabled = false;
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
    let start_cell = (hub_col + 1, hub_row);
    let short_cell = (hub_col + 3, hub_row); // 2 sectors away (<= 3 -> wide formation, NO mounting)
    let long_cell = (hub_col + 8, hub_row); // 5 sectors east of short_cell (> 3 -> mount + column)
    let penult_cell = (hub_col + 7, hub_row);
    let start_pos = sector_cell_center(start_cell, &cfg);
    common::clear_procedural_terrain_near(
        &mut app,
        (start_pos + sector_cell_center(long_cell, &cfg)) * 0.5,
        4000.0,
    );
    app.world_mut()
        .resource_mut::<sim::fog::FogOfWar>()
        .debug_reveal_all = true;

    let spawn_ready = |app: &mut App, kind: DroneKind, pos: Vec2| -> Entity {
        let mut commands = app.world_mut().commands();
        let e = sim::map::spawn_drone(&mut commands, &cfg, Faction::Blue, kind, pos);
        let mut cu = CombatUnit::new(kind, kind.stats(&cfg).storage_capacity);
        cu.ammo = cu.max_ammo;
        cu.ready_to_deploy = true;
        cu.joined_bg_formation = true;
        commands.entity(e).try_insert((cu, UnlimitedSupplies));
        e
    };

    let cmdr = spawn_ready(
        &mut app,
        DroneKind::Commander,
        start_pos + Vec2::new(-80.0, 0.0),
    );
    let lights: Vec<Entity> = (0..16)
        .map(|i| {
            let sq_off = if i < 8 { -90.0 } else { 90.0 };
            let local_y = ((i % 8) as f32 - 3.5) * 18.0;
            spawn_ready(
                &mut app,
                DroneKind::LightCombat,
                start_pos + Vec2::new(20.0, sq_off + local_y),
            )
        })
        .collect();
    let ifvs: Vec<Entity> = (0..2)
        .map(|i| {
            let y = if i == 0 { -90.0 } else { 90.0 };
            spawn_ready(&mut app, DroneKind::Ifv, start_pos + Vec2::new(-30.0, y))
        })
        .collect();
    app.update();

    // 1. Short move (2 sectors away): wide formation, ZERO LCDs mount into IFVs!
    {
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![short_cell], Some(blue_hub), &cfg));
    }
    for _ in 0..8 {
        app.update();
    }
    let embarked_short = lights
        .iter()
        .filter(|&&e| app.world().get::<EmbarkedIn>(e).is_some())
        .count();
    let g_short = app
        .world()
        .resource::<BattleGroupsState>()
        .group(Faction::Blue, 1)
        .unwrap();
    assert_eq!(
        embarked_short, 0,
        "Wide short-distance move must NOT mount LCDs into IFVs"
    );
    assert!(!g_short.mounting_for_column && !g_short.in_column_march);

    // 2. Long move (7 sectors from start_cell -> > bg_column_min_sectors):
    //    Commander holds stationary while paired squads mount 1-squad-per-IFV BEFORE march commences!
    let cmdr_pos_before_mount = app
        .world()
        .get::<Transform>(cmdr)
        .unwrap()
        .translation
        .truncate();
    {
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![long_cell], Some(blue_hub), &cfg));
    }
    app.update();
    {
        let g = app
            .world()
            .resource::<BattleGroupsState>()
            .group(Faction::Blue, 1)
            .unwrap();
        assert!(
            g.mounting_for_column,
            "Long move with available IFVs must enter pre-column mounting phase first"
        );
        let cmdr_pos_during_mount = app
            .world()
            .get::<Transform>(cmdr)
            .unwrap()
            .translation
            .truncate();
        assert!(
            cmdr_pos_during_mount.distance(cmdr_pos_before_mount) < 12.0,
            "Commander must hold stationary while squads board IFVs before column march commences"
        );
    }

    // Step until boarding completes and column march begins (up to 6s sim time)
    let mut mounted_and_marching = false;
    for _ in 0..80 {
        app.update();
        let g = app
            .world()
            .resource::<BattleGroupsState>()
            .group(Faction::Blue, 1)
            .unwrap();
        if g.in_column_march && !g.mounting_for_column {
            mounted_and_marching = true;
            break;
        }
    }
    assert!(
        mounted_and_marching,
        "BG must finish boarding IFVs and transition into column march"
    );

    // Verify each IFV carries exactly 8 LCDs, all belonging to ONE single squad!
    let mut squad_per_ifv: Vec<u8> = Vec::new();
    for &ie in &ifvs {
        let troops = app
            .world()
            .get::<EmbarkedTroops>(ie)
            .expect("Each IFV should hold embarked troops during column march");
        assert_eq!(
            troops.len(),
            8,
            "Each IFV must carry a full squad of 8 LCDs"
        );
        let sqs: std::collections::HashSet<Option<u8>> = troops
            .iter()
            .map(|pe| app.world().get::<CombatUnit>(pe).unwrap().squad_id)
            .collect();
        assert_eq!(
            sqs.len(),
            1,
            "Each IFV must carry strictly ONE squad (got {sqs:?})"
        );
        squad_per_ifv.push(sqs.into_iter().next().unwrap().unwrap());
    }
    assert_ne!(
        squad_per_ifv[0], squad_per_ifv[1],
        "The two IFVs must carry two distinct squads (one squad per IFV)"
    );

    // 3. Entering penultimate sector exits column march and dismounts all 16 LCDs cleanly!
    let penult_pos = sector_cell_center(penult_cell, &cfg);
    app.world_mut()
        .get_mut::<Transform>(cmdr)
        .unwrap()
        .translation = penult_pos.extend(2.0);
    for (idx, &ie) in ifvs.iter().enumerate() {
        app.world_mut()
            .get_mut::<Transform>(ie)
            .unwrap()
            .translation = (penult_pos + Vec2::new(40.0, (idx as f32 - 0.5) * 60.0)).extend(2.0);
    }
    for _ in 0..3 {
        app.update();
    }
    let embarked_after = lights
        .iter()
        .filter(|&&e| app.world().get::<EmbarkedIn>(e).is_some())
        .count();
    assert_eq!(
        embarked_after, 0,
        "All LCDs must dismount from IFVs upon exiting column march in penultimate sector"
    );
    assert!(
        lights
            .iter()
            .all(|&e| app.world().get::<CombatUnit>(e).is_some()),
        "All dismounted LCDs must remain alive and intact"
    );
}

#[test]
fn carrier_disabled_dismounts_lcds_safely_while_carrier_destroyed_destroys_embarked_lcds() {
    use sim::config::EnemyAiMode;
    use sim::types::*;

    let mut app = common::build_sim_app_with_step(100);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
        cfg.map.cliffs_enabled = false;
        cfg.map.rivers_enabled = false;
    }
    app.update();
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let pos_a = Vec2::new(-500.0, 200.0);
    let pos_b = Vec2::new(-500.0, -200.0);
    common::clear_procedural_terrain_near(&mut app, Vec2::new(-500.0, 0.0), 800.0);

    let spawn_embarked_group =
        |app: &mut App, carrier_kind: DroneKind, pos: Vec2| -> (Entity, Vec<Entity>) {
            let mut commands = app.world_mut().commands();
            let carrier =
                sim::map::spawn_drone(&mut commands, &cfg, Faction::Blue, carrier_kind, pos);
            let mut passengers = Vec::new();
            for _ in 0..4 {
                let p = sim::map::spawn_drone(
                    &mut commands,
                    &cfg,
                    Faction::Blue,
                    DroneKind::LightCombat,
                    pos,
                );
                commands.entity(p).try_insert(EmbarkedIn(carrier));
                passengers.push(p);
            }
            (carrier, passengers)
        };

    let (ifv_disable, pax_disable) = spawn_embarked_group(&mut app, DroneKind::Ifv, pos_a);
    let (apc_destroy, pax_destroy) = spawn_embarked_group(&mut app, DroneKind::Apc, pos_b);
    app.update();

    // Case A: Disable carrier (`DamageTier::Heavy` — health <= heavy_threshold * max, > 0)
    {
        let mut h = app.world_mut().get_mut::<Health>(ifv_disable).unwrap();
        h.current = h.max * (cfg.health.heavy_threshold * 0.5);
        assert!(h.is_disabled(&cfg.health) && !h.is_destroyed());
    }
    // Case B: Destroy carrier (`health == 0`)
    {
        let mut h = app.world_mut().get_mut::<Health>(apc_destroy).unwrap();
        h.current = 0.0;
        assert!(h.is_destroyed());
    }
    app.update();
    app.update();

    // Verify Case A: all 4 LCDs dismounted safely and remain alive!
    for &p in &pax_disable {
        assert!(
            app.world().get_entity(p).is_ok(),
            "Embarked LCD must survive when its carrier is disabled"
        );
        assert!(
            app.world().get::<EmbarkedIn>(p).is_none(),
            "Embarked LCD must dismount when its carrier is disabled"
        );
        assert!(
            !app.world().get::<Health>(p).unwrap().is_destroyed(),
            "Dismounted LCD must remain healthy/alive"
        );
    }

    // Verify Case B: carrier and all 4 embarked LCDs are destroyed/despawned!
    assert!(
        app.world().get_entity(apc_destroy).is_err(),
        "Destroyed carrier should be despawned"
    );
    for &p in &pax_destroy {
        assert!(
            app.world().get_entity(p).is_err(),
            "Embarked LCD must be destroyed when its carrying IFV/APC is destroyed"
        );
    }
}

#[test]
fn formation_rows_have_generous_spacing_and_staggered_backline_columns() {
    use sim::battle_groups::{
        BattleGroupsState, point_inside_sector_line, sector_cell_center, sector_cell_for_pos,
    };
    use sim::config::EnemyAiMode;
    use sim::types::*;

    for (n_ifv, n_heavy, n_arty) in [(3usize, 3usize, 1usize), (4usize, 5usize, 2usize)] {
        let mut app = common::build_sim_app_with_step(50);
        {
            let mut cfg = app.world_mut().resource_mut::<GameConfig>();
            cfg.enemy_ai.mode = EnemyAiMode::Disabled;
            cfg.enemy_ai.spawner.blue_spawner_enabled = false;
            cfg.map.rivers_enabled = false;
            cfg.map.cliffs_enabled = false;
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
        let hold_cell = (hub_col + 3, hub_row);
        let hold_center = sector_cell_center(hold_cell, &cfg);
        common::clear_procedural_terrain_near(&mut app, hold_center, 900.0);

        let spawn_armed = |app: &mut App, kind: DroneKind, pos: Vec2| -> Entity {
            let mut commands = app.world_mut().commands();
            let e = sim::map::spawn_drone(&mut commands, &cfg, Faction::Blue, kind, pos);
            let mut cu = CombatUnit::new(kind, kind.stats(&cfg).storage_capacity);
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            cu.joined_bg_formation = true;
            commands.entity(e).try_insert((cu, UnlimitedSupplies));
            e
        };

        let cmdr = spawn_armed(
            &mut app,
            DroneKind::Commander,
            hold_center + Vec2::new(-280.0, 0.0),
        );
        let lights: Vec<Entity> = (0..12)
            .map(|i| {
                spawn_armed(
                    &mut app,
                    DroneKind::LightCombat,
                    hold_center + Vec2::new(-4.0, (i as f32 - 5.5) * 45.0),
                )
            })
            .collect();
        let ifvs: Vec<Entity> = (0..n_ifv)
            .map(|i| {
                spawn_armed(
                    &mut app,
                    DroneKind::Ifv,
                    hold_center + Vec2::new(-66.0, (i as f32 - (n_ifv as f32 - 1.0) * 0.5) * 90.0),
                )
            })
            .collect();
        let heavies: Vec<Entity> = (0..n_heavy)
            .map(|i| {
                spawn_armed(
                    &mut app,
                    DroneKind::HeavyCombat,
                    hold_center
                        + Vec2::new(-136.0, (i as f32 - (n_heavy as f32 - 1.0) * 0.5) * 80.0),
                )
            })
            .collect();
        let artys: Vec<Entity> = (0..n_arty)
            .map(|i| {
                spawn_armed(
                    &mut app,
                    DroneKind::Artillery,
                    hold_center
                        + Vec2::new(-210.0, (i as f32 - (n_arty as f32 - 1.0) * 0.5) * 100.0),
                )
            })
            .collect();
        app.world_mut().flush();
        app.update();

        assert!(
            app.world_mut()
                .resource_mut::<BattleGroupsState>()
                .set_group_hold_line(Faction::Blue, 1, vec![hold_cell], Some(blue_hub), &cfg)
        );
        for _ in 0..8 {
            app.update();
        }

        let slot = |e: Entity| -> Vec2 {
            app.world()
                .get::<CombatUnit>(e)
                .unwrap()
                .move_target
                .expect("unit must have Hold formation slot")
        };
        let light_slots: Vec<Vec2> = lights.iter().map(|&e| slot(e)).collect();
        let ifv_slots: Vec<Vec2> = ifvs.iter().map(|&e| slot(e)).collect();
        let heavy_slots: Vec<Vec2> = heavies.iter().map(|&e| slot(e)).collect();
        let arty_slots: Vec<Vec2> = artys.iter().map(|&e| slot(e)).collect();
        let cmdr_slot = slot(cmdr);

        // 1. Generous row-to-row depth separation (>= 60u center-to-center between every adjacent class)
        let light_x = light_slots
            .iter()
            .map(|p| p.x)
            .fold(f32::INFINITY, f32::min);
        let ifv_x = ifv_slots.iter().map(|p| p.x).sum::<f32>() / ifv_slots.len() as f32;
        let heavy_x = heavy_slots.iter().map(|p| p.x).sum::<f32>() / heavy_slots.len() as f32;
        let arty_x = arty_slots.iter().map(|p| p.x).sum::<f32>() / arty_slots.len() as f32;
        assert!(
            light_x - ifv_x >= 60.0,
            "IFV row must sit >= 60u behind Lights (gap={:.1})",
            light_x - ifv_x
        );
        assert!(
            ifv_x - heavy_x >= 60.0,
            "Heavy row must sit >= 60u behind IFVs (gap={:.1})",
            ifv_x - heavy_x
        );
        assert!(
            heavy_x - arty_x >= 60.0,
            "Artillery row must sit >= 60u behind Heavies (gap={:.1})",
            heavy_x - arty_x
        );
        assert!(
            arty_x - cmdr_slot.x >= 60.0,
            "Commander must sit >= 60u behind Artillery (gap={:.1})",
            arty_x - cmdr_slot.x
        );
        assert!(
            point_inside_sector_line(
                cmdr_slot,
                &[hold_cell],
                cfg.drones.commander.body_radius + 8.0,
                &cfg
            ),
            "Commander slot {cmdr_slot:?} must remain strictly inside assigned sector"
        );

        // 2. Staggered backline columns: no Heavy directly behind any IFV, no Artillery directly
        //    behind any Heavy, and Commander not directly behind any Artillery.
        for &hp in &heavy_slots {
            for &ip in &ifv_slots {
                assert!(
                    (hp.y - ip.y).abs() >= 30.0,
                    "({n_ifv}I/{n_heavy}H/{n_arty}A): Heavy {hp:?} must not align directly behind IFV {ip:?} (dy={:.1})",
                    (hp.y - ip.y).abs()
                );
            }
        }
        for &ap in &arty_slots {
            for &hp in &heavy_slots {
                assert!(
                    (ap.y - hp.y).abs() >= 30.0,
                    "({n_ifv}I/{n_heavy}H/{n_arty}A): Artillery {ap:?} must not align directly behind Heavy {hp:?} (dy={:.1})",
                    (ap.y - hp.y).abs()
                );
            }
        }
        for &ap in &arty_slots {
            assert!(
                (cmdr_slot.y - ap.y).abs() >= 30.0,
                "({n_ifv}I/{n_heavy}H/{n_arty}A): Commander {cmdr_slot:?} must not align directly behind Artillery {ap:?} (dy={:.1})",
                (cmdr_slot.y - ap.y).abs()
            );
        }
    }
}

#[test]
fn tangled_battle_groups_given_simultaneous_hold_orders_untangle_and_reach_sectors() {
    use sim::battle_groups::{
        BattleGroupMember, BattleGroupsState, sector_cell_center, sector_cell_for_pos,
    };
    use sim::config::EnemyAiMode;
    use sim::fog::FogOfWar;
    use sim::types::*;

    let mut app = common::build_sim_app_with_step(50);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
        cfg.map.rivers_enabled = false;
        cfg.map.cliffs_enabled = false;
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
    // Clear terrain around Blue Hub and both target sectors
    common::clear_procedural_terrain_near(&mut app, blue_hub + Vec2::new(600.0, 0.0), 2600.0);
    app.world_mut().resource_mut::<FogOfWar>().debug_reveal_all = true;
    app.world_mut()
        .resource_mut::<sim::nav::NavGrid>()
        .refresh_timer = 999.0;
    for _ in 0..3 {
        app.update();
    }

    // Create BG 1 and BG 2 explicitly, then spawn all members of BOTH BGs interleaved in a tight
    // overlapping tangle right beside Blue Hub (plus 2 Supply drones mixed into the blob).
    {
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        assert_eq!(
            bgs.assign_unit_to_group(Faction::Blue, DroneKind::Commander, &cfg),
            Some(1)
        );
        assert_eq!(
            bgs.assign_unit_to_group(Faction::Blue, DroneKind::Commander, &cfg),
            Some(2)
        );
    }

    let tangle_origin = blue_hub + Vec2::new(160.0, 0.0);
    let mut bg1_units = Vec::new();
    let mut bg2_units = Vec::new();

    let spawn_member = |app: &mut App, gid: u32, kind: DroneKind, idx: usize| -> Entity {
        let ang = idx as f32 * 0.61;
        let rad = 18.0 + (idx % 5) as f32 * 22.0;
        let pos = tangle_origin + Vec2::from_angle(ang) * rad;
        let mut commands = app.world_mut().commands();
        let e = sim::map::spawn_drone(&mut commands, &cfg, Faction::Blue, kind, pos);
        let mut cu = CombatUnit::new(kind, kind.stats(&cfg).storage_capacity);
        cu.ammo = cu.max_ammo;
        cu.ready_to_deploy = true;
        cu.joined_bg_formation = true;
        commands.entity(e).try_insert((
            cu,
            UnlimitedSupplies,
            UnlimitedPower,
            BattleGroupMember { group_id: gid },
        ));
        e
    };

    let bg1_cmdr = spawn_member(&mut app, 1, DroneKind::Commander, 0);
    let bg2_cmdr = spawn_member(&mut app, 2, DroneKind::Commander, 1);
    let mut idx = 2usize;
    for _ in 0..16 {
        bg1_units.push(spawn_member(&mut app, 1, DroneKind::LightCombat, idx));
        idx += 1;
        bg2_units.push(spawn_member(&mut app, 2, DroneKind::LightCombat, idx));
        idx += 1;
    }
    for _ in 0..4 {
        bg1_units.push(spawn_member(&mut app, 1, DroneKind::Ifv, idx));
        idx += 1;
        bg2_units.push(spawn_member(&mut app, 2, DroneKind::Ifv, idx));
        idx += 1;
    }
    for _ in 0..4 {
        bg1_units.push(spawn_member(&mut app, 1, DroneKind::HeavyCombat, idx));
        idx += 1;
        bg2_units.push(spawn_member(&mut app, 2, DroneKind::HeavyCombat, idx));
        idx += 1;
    }
    for _ in 0..2 {
        bg1_units.push(spawn_member(&mut app, 1, DroneKind::Artillery, idx));
        idx += 1;
        bg2_units.push(spawn_member(&mut app, 2, DroneKind::Artillery, idx));
        idx += 1;
    }

    // Mix 2 stationary Supply drones right into the tangle as in the user's screenshot
    {
        let mut commands = app.world_mut().commands();
        for off in [Vec2::new(28.0, 22.0), Vec2::new(-24.0, -26.0)] {
            let s = sim::map::spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::Supply,
                tangle_origin + off,
            );
            commands.entity(s).try_insert(UnlimitedPower);
        }
    }
    app.world_mut().flush();
    app.update();

    // Give BOTH tangled BGs simultaneous long-range Hold orders (>= column_formation_min_sectors
    // away, triggering IFV boarding + column march, matching the user's screenshot).
    let dest1 = (hub_col + 4, hub_row + 1);
    let dest2 = (hub_col + 4, hub_row.saturating_sub(1));
    {
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        assert!(bgs.set_group_hold_line(Faction::Blue, 1, vec![dest1], Some(blue_hub), &cfg));
        assert!(bgs.set_group_hold_line(Faction::Blue, 2, vec![dest2], Some(blue_hub), &cfg));
    }

    // Run 190 seconds (3800 ticks * 50ms): 4-sector diagonal march (~3170px) plus initial
    // untangling, IFV mounting, column march, and penultimate-sector deployment.
    for _ in 0..3800 {
        app.update();
    }

    let pos_of = |e: Entity| {
        app.world()
            .get::<Transform>(e)
            .unwrap()
            .translation
            .truncate()
    };
    let c1_pos = pos_of(bg1_cmdr);
    let c2_pos = pos_of(bg2_cmdr);
    assert_eq!(
        sector_cell_for_pos(c1_pos, &cfg),
        dest1,
        "Tangled BG 1 Commander must untangle and reach Hold sector {dest1:?} (pos={c1_pos:?}, dest_center={:?})",
        sector_cell_center(dest1, &cfg)
    );
    assert_eq!(
        sector_cell_for_pos(c2_pos, &cfg),
        dest2,
        "Tangled BG 2 Commander must untangle and reach Hold sector {dest2:?} (pos={c2_pos:?}, dest_center={:?})",
        sector_cell_center(dest2, &cfg)
    );

    let bg1_arrived = bg1_units
        .iter()
        .filter(|&&e| sector_cell_for_pos(pos_of(e), &cfg) == dest1)
        .count();
    let bg2_arrived = bg2_units
        .iter()
        .filter(|&&e| sector_cell_for_pos(pos_of(e), &cfg) == dest2)
        .count();
    assert!(
        bg1_arrived * 5 >= bg1_units.len() * 4,
        "At least 80% of BG 1 must untangle and reach {dest1:?} (got {bg1_arrived}/{})",
        bg1_units.len()
    );
    assert!(
        bg2_arrived * 5 >= bg2_units.len() * 4,
        "At least 80% of BG 2 must untangle and reach {dest2:?} (got {bg2_arrived}/{})",
        bg2_units.len()
    );
}

#[test]
fn new_battle_group_automatically_assigned_open_unobstructed_sector_near_base() {
    use sim::battle_groups::{BattleGroupsState, sector_cell_center, sector_cell_for_pos};
    use sim::config::EnemyAiMode;
    use sim::types::*;

    let mut app = common::build_sim_app_with_step(100);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
        cfg.map.rivers_enabled = false;
        cfg.map.cliffs_enabled = false;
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
    let hub_cell = sector_cell_for_pos(blue_hub, &cfg);

    // Clear a 3x3 ring around Blue Hub, then deliberately obstruct two prime neighbor sectors:
    // - `(hub_col + 1, hub_row)` with a Warehouse building
    // - `(hub_col + 1, hub_row + 1)` with a WaterTile obstruction
    common::clear_procedural_terrain_near(&mut app, blue_hub, 2600.0);
    let bldg_cell = (hub_col_of(hub_cell) + 1, hub_cell.1);
    let water_cell = (hub_col_of(hub_cell) + 1, hub_cell.1 + 1);
    let wc_grid = sim::map::world_to_build_grid(sector_cell_center(water_cell, &cfg), &cfg);
    {
        let mut water_bodies = app.world_mut().resource_mut::<WaterBodies>().clone();
        let mut commands = app.world_mut().commands();
        sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            sector_cell_center(bldg_cell, &cfg),
        );
        sim::water::spawn_water_body(
            &mut commands,
            &cfg,
            &mut water_bodies,
            &[
                wc_grid,
                (wc_grid.0 + 1, wc_grid.1),
                (wc_grid.0, wc_grid.1 + 1),
            ],
            200.0,
        );
        app.world_mut().insert_resource(water_bodies);
    }
    app.world_mut().flush();
    app.world_mut()
        .resource_mut::<sim::nav::NavGrid>()
        .refresh_timer = 999.0;
    app.update();
    app.update();

    // Spawn TWO Blue Commanders -> creating BG 1 and BG 2 automatically without manual Hold orders
    {
        let mut commands = app.world_mut().commands();
        for i in 0..2 {
            let e = sim::map::spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::Commander,
                blue_hub + Vec2::new(110.0, (i as f32 - 0.5) * 60.0),
            );
            let mut cu =
                CombatUnit::new(DroneKind::Commander, cfg.drones.commander.storage_capacity);
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            commands
                .entity(e)
                .try_insert((cu, UnlimitedSupplies, UnlimitedPower));
        }
    }
    app.world_mut().flush();
    for _ in 0..8 {
        app.update();
    }

    let bgs = app.world().resource::<BattleGroupsState>();
    let bg1 = bgs.group(Faction::Blue, 1).expect("BG 1 must exist");
    let bg2 = bgs.group(Faction::Blue, 2).expect("BG 2 must exist");
    assert!(
        bg1.has_hold_sector_line(),
        "Newly created BG 1 must automatically be assigned an open Hold sector near base"
    );
    assert!(
        bg2.has_hold_sector_line(),
        "Newly created BG 2 must automatically be assigned an open Hold sector near base"
    );
    let c1 = bg1.hold_sector_line[0];
    let c2 = bg2.hold_sector_line[0];
    assert_ne!(
        c1, c2,
        "BG 1 and BG 2 must receive distinct open staging sectors"
    );
    for (gid, cell) in [(1u32, c1), (2u32, c2)] {
        assert_ne!(
            cell, hub_cell,
            "Auto-staged BG {gid} must not be assigned to the Hub's own obstructed sector"
        );
        assert_ne!(
            cell, bldg_cell,
            "Auto-staged BG {gid} must avoid sector {bldg_cell:?} containing a building"
        );
        assert_ne!(
            cell, water_cell,
            "Auto-staged BG {gid} must avoid sector {water_cell:?} containing water terrain"
        );
        assert!(
            cell.0.abs_diff(hub_cell.0).max(cell.1.abs_diff(hub_cell.1)) <= 2,
            "Auto-staged BG {gid} sector {cell:?} should be near the player's base {hub_cell:?}"
        );
    }
}

fn hub_col_of(cell: (usize, usize)) -> usize {
    cell.0
}

#[test]
fn reserve_combat_units_stage_in_nearby_open_sector_neatly_arranged_in_rows_by_type() {
    use sim::battle_groups::{BattleGroupsState, sector_cell_center, sector_cell_for_pos};
    use sim::config::EnemyAiMode;
    use sim::types::*;

    let mut app = common::build_sim_app_with_step(100);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
        cfg.map.rivers_enabled = false;
        cfg.map.cliffs_enabled = false;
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
    let hub_cell = sector_cell_for_pos(blue_hub, &cfg);
    common::clear_procedural_terrain_near(&mut app, blue_hub, 2600.0);
    app.world_mut()
        .resource_mut::<sim::nav::NavGrid>()
        .refresh_timer = 999.0;
    app.update();
    app.update();

    // Spawn armed reserve combat units with NO Commander -> all units are Reserves!
    let spawn_reserve = |app: &mut App, kind: DroneKind, idx: usize| -> Entity {
        let mut commands = app.world_mut().commands();
        let e = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            kind,
            blue_hub
                + Vec2::new(
                    120.0 + (idx % 4) as f32 * 30.0,
                    (idx / 4) as f32 * 35.0 - 60.0,
                ),
        );
        let mut cu = CombatUnit::new(kind, kind.stats(&cfg).storage_capacity);
        cu.ammo = cu.max_ammo;
        cu.ready_to_deploy = true;
        commands
            .entity(e)
            .try_insert((cu, UnlimitedSupplies, UnlimitedPower));
        e
    };

    let lights: Vec<Entity> = (0..6)
        .map(|i| spawn_reserve(&mut app, DroneKind::LightCombat, i))
        .collect();
    let ifvs: Vec<Entity> = (0..2)
        .map(|i| spawn_reserve(&mut app, DroneKind::Ifv, 6 + i))
        .collect();
    let heavies: Vec<Entity> = (0..3)
        .map(|i| spawn_reserve(&mut app, DroneKind::HeavyCombat, 8 + i))
        .collect();
    let artys: Vec<Entity> = (0..2)
        .map(|i| spawn_reserve(&mut app, DroneKind::Artillery, 11 + i))
        .collect();
    app.world_mut().flush();

    for _ in 0..8 {
        app.update();
    }

    let tgt_of = |e: Entity| {
        app.world()
            .get::<CombatUnit>(e)
            .and_then(|c| c.move_target)
            .unwrap_or_else(|| {
                app.world()
                    .get::<Transform>(e)
                    .unwrap()
                    .translation
                    .truncate()
            })
    };

    let all_targets: Vec<Vec2> = lights
        .iter()
        .chain(ifvs.iter())
        .chain(heavies.iter())
        .chain(artys.iter())
        .map(|&e| tgt_of(e))
        .collect();

    // 1. All reserves must be assigned to the SAME clean open sector near the base (NOT Hub sector)
    let res_cell = sector_cell_for_pos(all_targets[0], &cfg);
    assert_ne!(
        res_cell, hub_cell,
        "Reserve units must stage in a nearby empty sector, not pile around the Hub sector {hub_cell:?}"
    );
    assert!(
        res_cell
            .0
            .abs_diff(hub_cell.0)
            .max(res_cell.1.abs_diff(hub_cell.1))
            <= 2,
        "Reserve sector {res_cell:?} must be near Blue Hub {hub_cell:?}"
    );
    for &t in &all_targets {
        assert_eq!(
            sector_cell_for_pos(t, &cfg),
            res_cell,
            "Every reserve target {t:?} must lie inside the assigned reserve sector {res_cell:?} (center={:?})",
            sector_cell_center(res_cell, &cfg)
        );
    }

    // 2. Units must be neatly arranged in distinct rows by unit type (same row coordinate within
    //    each type, strictly separated row coordinates across different types, and well-spaced
    //    within each row).
    let class_rows = [
        ("Light", &lights),
        ("Ifv", &ifvs),
        ("Heavy", &heavies),
        ("Artillery", &artys),
    ];
    let mut row_xs: Vec<f32> = Vec::new();
    for (label, list) in class_rows {
        let pts: Vec<Vec2> = list.iter().map(|&e| tgt_of(e)).collect();
        let min_x = pts.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
        let max_x = pts.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
        assert!(
            (max_x - min_x) < 12.0,
            "Reserve {label} units must align neatly in a row (x spread={:.1}, pts={pts:?})",
            max_x - min_x
        );
        for i in 0..pts.len() {
            for j in (i + 1)..pts.len() {
                assert!(
                    pts[i].distance(pts[j]) >= 34.0,
                    "Reserve {label} units in the same row must have clean spacing (dist={:.1})",
                    pts[i].distance(pts[j])
                );
            }
        }
        row_xs.push((min_x + max_x) * 0.5);
    }
    for i in 0..row_xs.len() {
        for j in (i + 1)..row_xs.len() {
            assert!(
                (row_xs[i] - row_xs[j]).abs() >= 42.0,
                "Distinct unit types must occupy separate rows in the reserve sector (row_xs={row_xs:?})"
            );
        }
    }

    // 3. Spawning a new Commander to form BG 1 must NOT assign BG 1 onto the active Reserve sector!
    {
        let mut commands = app.world_mut().commands();
        let ce = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Commander,
            blue_hub + Vec2::new(110.0, 0.0),
        );
        let mut cu = CombatUnit::new(DroneKind::Commander, cfg.drones.commander.storage_capacity);
        cu.ammo = cu.max_ammo;
        cu.ready_to_deploy = true;
        commands
            .entity(ce)
            .try_insert((cu, UnlimitedSupplies, UnlimitedPower));
    }
    app.world_mut().flush();
    for _ in 0..6 {
        app.update();
    }
    let bg1_cell = app
        .world()
        .resource::<BattleGroupsState>()
        .group(Faction::Blue, 1)
        .expect("BG 1 created")
        .hold_sector_line[0];
    assert_ne!(
        bg1_cell, res_cell,
        "Auto-staged BG 1 must not overlap the active Reserve sector {res_cell:?}"
    );
}
