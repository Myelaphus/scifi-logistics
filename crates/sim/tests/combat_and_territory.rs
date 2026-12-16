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

    // Spawn 10 armed Red Light Combat drones along the east shore of the lake (auto-assigned to BG 1)
    let east_shore_x = red_hub.x - 1200.0;
    let mut red_drones = Vec::new();
    {
        let mut commands = app.world_mut().commands();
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

    // Simulate 35 seconds (700 ticks @ 50ms): Red drones must pathfind around the 720u lake
    // onto the far (west) shore without deadlocking.
    for _ in 0..700 {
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
