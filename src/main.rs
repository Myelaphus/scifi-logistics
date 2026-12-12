mod buildings;
mod combat;
mod config;
mod enemy_ai;
mod fog;
mod logistics;
mod map;
mod nav;
mod power;
mod render;
mod territory;
mod types;
mod ui;

use bevy::diagnostic::FrameTimeDiagnosticsPlugin;
use bevy::prelude::*;

use crate::buildings::BuildingsPlugin;
use crate::combat::CombatPlugin;
use crate::config::GameConfig;
use crate::enemy_ai::EnemyAiPlugin;
use crate::fog::FogPlugin;
use crate::logistics::LogisticsPlugin;
use crate::map::MapPlugin;
use crate::nav::NavPlugin;
use crate::power::PowerPlugin;
use crate::render::RenderOverlayPlugin;
use crate::territory::TerritoryPlugin;
use crate::types::{BuildQueueCounter, MatchOutcome, PlayerControl, SimSpeed};
use crate::ui::UiPlugin;

fn main() {
    let cfg = GameConfig::load_from_disk();

    App::new()
        .insert_resource(cfg)
        .init_resource::<BuildQueueCounter>()
        .init_resource::<MatchOutcome>()
        .init_resource::<SimSpeed>()
        .init_resource::<PlayerControl>()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "Sci-Fi Logistics Prototype".into(),
                resolution: (1400, 880).into(),
                ..default()
            }),
            ..default()
        }))
        .add_plugins(FrameTimeDiagnosticsPlugin::default())
        .add_plugins((
            MapPlugin,
            NavPlugin,
            FogPlugin,
            PowerPlugin,
            BuildingsPlugin,
            LogisticsPlugin,
            TerritoryPlugin,
            CombatPlugin,
            EnemyAiPlugin,
            RenderOverlayPlugin,
            UiPlugin,
        ))
        .run();
}

#[cfg(test)]
mod ecs_integration_tests {
    use super::*;
    use bevy::gizmos::config::{DefaultGizmoConfigGroup, GizmoConfig, GizmoConfigStore};
    use bevy::gizmos::gizmos::GizmoStorage;
    use bevy::input::mouse::{MouseMotion, MouseWheel};
    use crate::types::{
        BuildingKind, Drone, DroneKind, Faction, HubMode, HubState, OreDeposit, VisualAssets,
    };

    fn build_headless_app() -> App {
        let cfg = GameConfig::load_from_disk();
        let mut gizmo_store = GizmoConfigStore::default();
        gizmo_store.insert(GizmoConfig::default(), DefaultGizmoConfigGroup);
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<ColorMaterial>>()
            .init_resource::<Assets<Image>>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .add_message::<MouseWheel>()
            .add_message::<MouseMotion>()
            .insert_resource(gizmo_store)
            .init_resource::<GizmoStorage<DefaultGizmoConfigGroup, ()>>()
            .insert_resource(cfg)
            .init_resource::<BuildQueueCounter>()
            .init_resource::<MatchOutcome>()
            .init_resource::<SimSpeed>()
            .init_resource::<PlayerControl>()
            .add_plugins((
                MapPlugin,
                NavPlugin,
                FogPlugin,
                PowerPlugin,
                BuildingsPlugin,
                LogisticsPlugin,
                TerritoryPlugin,
                CombatPlugin,
                EnemyAiPlugin,
                RenderOverlayPlugin,
                UiPlugin,
            ));
        app
    }

    #[test]
    fn all_plugins_initialize_and_tick_without_ecs_conflicts() {
        let mut app = build_headless_app();

        // First update runs Startup + first Update tick (catches all B0001 / B0002 / missing-resource panics)
        app.update();

        // Verify both Hubs and ore deposits spawned
        let world = app.world_mut();
        let hub_count = world
            .query::<(&Faction, &Drone, &HubState)>()
            .iter(world)
            .filter(|(_, d, _)| d.kind == DroneKind::Hub)
            .count();
        assert_eq!(hub_count, 2, "Expected Blue and Red Hubs to spawn");

        let ore_count = world.query::<&OreDeposit>().iter(world).count();
        assert!(ore_count >= 2, "Expected random ore deposits to spawn");
        let scrap_count = world
            .query::<&crate::types::ScrapHeap>()
            .iter(world)
            .count();
        assert!(
            scrap_count >= 2,
            "Expected starting scrap heaps to spawn for both players"
        );

        // Deploy Blue Hub into Building mode and accelerate simulation to exercise all systems
        let mut hub_q = world.query::<(&Faction, &mut HubState)>();
        for (f, mut hs) in hub_q.iter_mut(world) {
            if *f == Faction::Blue {
                hs.mode = HubMode::Building;
            }
        }
        world.resource_mut::<SimSpeed>().multiplier = 4.0;

        for _ in 0..25 {
            app.update();
        }

        // Verify deployed Blue Hub does not auto-build anything when its queue is empty
        let world = app.world_mut();
        let blue_non_hub = world
            .query::<(&Faction, &Drone)>()
            .iter(world)
            .filter(|(f, d)| **f == Faction::Blue && d.kind != DroneKind::Hub)
            .count();
        assert_eq!(
            blue_non_hub, 0,
            "Blue Hub should not produce any drones unless queued from its menu"
        );
    }

    #[test]
    fn ore_overlap_blocks_buildings_and_hub_deployment() {
        let cfg = GameConfig::load_from_disk();
        let ore_pos = Vec2::new(100.0, 100.0);
        let ore_r = cfg.map.ore_deposit_radius;
        let wh_r = cfg.buildings.warehouse.radius;
        let hub_r = cfg.drones.hub.body_radius;

        assert!(crate::map::overlaps_ore_deposit(
            ore_pos,
            wh_r,
            ore_r,
            [ore_pos],
        ));
        assert!(crate::map::overlaps_ore_deposit(
            ore_pos + Vec2::new(hub_r + ore_r, 0.0),
            hub_r,
            ore_r,
            [ore_pos],
        ));
        assert!(!crate::map::overlaps_ore_deposit(
            ore_pos + Vec2::new(hub_r + ore_r + 12.0, 0.0),
            hub_r,
            ore_r,
            [ore_pos],
        ));

        // Buildings cannot be placed on existing buildings
        assert!(crate::map::overlaps_any_obstacle(
            Vec2::new(10.0, 10.0),
            wh_r,
            [(Vec2::new(30.0, 10.0), wh_r)],
        ));
        assert!(!crate::map::overlaps_any_obstacle(
            Vec2::new(10.0, 10.0),
            wh_r,
            [(Vec2::new(10.0 + wh_r * 2.0 + 12.0, 10.0), wh_r)],
        ));
    }

    #[test]
    fn astar_pathfinding_routes_around_building_wall() {
        let cfg = GameConfig::load_from_disk();
        let mut nav = crate::nav::NavGrid::new(&cfg);
        // Build a vertical wall of 3 buildings along x = 0 from y = -80 to y = 80
        let wall = vec![
            (Vec2::new(0.0, -70.0), 30.0),
            (Vec2::new(0.0, 0.0), 30.0),
            (Vec2::new(0.0, 70.0), 30.0),
        ];
        nav.rebuild_from_obstacles(&wall);

        let start = Vec2::new(-160.0, 0.0);
        let goal = Vec2::new(160.0, 0.0);
        let large_r = cfg.drones.recharge.body_radius;
        assert!(!nav.line_of_sight_clear(start, goal, large_r));

        let path = nav.find_path(start, goal, large_r);
        assert!(path.len() >= 2, "Expected multi-waypoint detour around wall");
        // No waypoint may land inside a cell that lacks clearance for a large Recharge Drone
        for wp in &path {
            let (cx, cy) = nav.world_to_cell(*wp);
            assert!(
                nav.is_passable(cx, cy, large_r),
                "Waypoint {:?} lacked clearance for large drone",
                wp
            );
        }
        // Final waypoint reaches near goal
        assert!(path.back().unwrap().distance(goal) < 48.0);

        // An obstructed desired position inside a building resolves to the next best clear position
        let light_r = cfg.drones.light_combat.body_radius;
        let resolved = nav.nearest_clear_point(Vec2::ZERO, light_r, Some(Vec2::new(-100.0, 0.0)));
        let (rcx, rcy) = nav.world_to_cell(resolved);
        assert!(nav.is_passable(rcx, rcy, light_r));
        assert!(resolved.distance(Vec2::ZERO) > 30.0);
    }

    #[test]
    fn collision_resolution_prevents_unit_and_building_overlap() {
        let mut app = build_headless_app();
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let assets = app.world().resource::<VisualAssets>().clone();
        // Spawn a solid Warehouse and two overlapping LightCombat drones right on top of it
        let center = Vec2::new(0.0, 0.0);
        let bldg_r = cfg.buildings.warehouse.radius;
        let drone_r = cfg.drones.light_combat.body_radius;
        let mut commands = app.world_mut().commands();
        crate::map::spawn_completed_building(
            &mut commands,
            &cfg,
            &assets,
            Faction::Blue,
            BuildingKind::Warehouse,
            center,
        );
        let d1 = crate::map::spawn_drone(
            &mut commands,
            &cfg,
            &assets,
            Faction::Blue,
            DroneKind::LightCombat,
            center + Vec2::new(5.0, 0.0),
        );
        let d2 = crate::map::spawn_drone(
            &mut commands,
            &cfg,
            &assets,
            Faction::Blue,
            DroneKind::LightCombat,
            center + Vec2::new(5.0, 0.0),
        );
        app.world_mut().flush();

        // Run a few updates to let resolve_collisions separate units & push out of building
        for _ in 0..4 {
            app.update();
        }

        let p1 = app.world().get::<Transform>(d1).unwrap().translation.truncate();
        let p2 = app.world().get::<Transform>(d2).unwrap().translation.truncate();
        assert!(
            p1.distance(center) >= bldg_r + drone_r,
            "Drone 1 should be pushed outside building: dist={}",
            p1.distance(center)
        );
        assert!(
            p2.distance(center) >= bldg_r + drone_r,
            "Drone 2 should be pushed outside building: dist={}",
            p2.distance(center)
        );
        assert!(
            p1.distance(p2) >= drone_r * 2.0 - 0.5,
            "Overlapping drones should be separated: dist={}",
            p1.distance(p2)
        );
    }

    #[test]
    fn opposing_heavy_and_light_drones_pass_each_other_near_building() {
        let mut app = build_headless_app();
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(50),
        ));
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let assets = app.world().resource::<VisualAssets>().clone();
        // Place an Ammo Depot to the left and two drones moving in opposite directions beside it
        let mut commands = app.world_mut().commands();
        crate::map::spawn_completed_building(
            &mut commands,
            &cfg,
            &assets,
            Faction::Blue,
            BuildingKind::AmmoDepot,
            Vec2::new(-18.0, 20.0),
        );
        let heavy = crate::map::spawn_drone(
            &mut commands,
            &cfg,
            &assets,
            Faction::Blue,
            DroneKind::HeavyCombat,
            Vec2::new(30.0, -45.0),
        );
        let light = crate::map::spawn_drone(
            &mut commands,
            &cfg,
            &assets,
            Faction::Blue,
            DroneKind::LightCombat,
            Vec2::new(30.0, 25.0),
        );
        app.world_mut().flush();

        // Give them directly opposing targets (Heavy going +Y, Light going -Y)
        // Note: Blue Hub is still in Vehicle mode so assign_combat_positions won't overwrite move_target
        {
            let world = app.world_mut();
            let mut hc = world.get_mut::<crate::types::CombatUnit>(heavy).unwrap();
            hc.ready_to_deploy = true;
            hc.ammo = 20.0;
            hc.move_target = Some(Vec2::new(30.0, 95.0));

            let mut lc = world.get_mut::<crate::types::CombatUnit>(light).unwrap();
            lc.ready_to_deploy = true;
            lc.ammo = 20.0;
            lc.move_target = Some(Vec2::new(30.0, -110.0));
        }

        // Simulate 5 seconds (100 steps * 50ms)
        for _ in 0..100 {
            app.update();
        }

        let hp = app.world().get::<Transform>(heavy).unwrap().translation.truncate();
        let lp = app.world().get::<Transform>(light).unwrap().translation.truncate();
        assert!(
            hp.y > 55.0,
            "Heavy drone should pass Light drone and advance north: pos={:?}",
            hp
        );
        assert!(
            lp.y < -65.0,
            "Light drone should pass Heavy drone and advance south: pos={:?}",
            lp
        );
    }

    #[test]
    fn unarmed_waiting_drones_settle_into_spaced_ring_without_spinning() {
        let mut app = build_headless_app();
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(50),
        ));
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let assets = app.world().resource::<VisualAssets>().clone();

        // Deploy Blue Hub and empty its Light Ammo so waiting drones must stage calmly
        let hub_pos = {
            let world = app.world_mut();
            let mut hp = Vec2::ZERO;
            let mut q = world.query::<(&Faction, &Transform, &mut HubState, &mut crate::types::Inventory)>();
            for (f, tf, mut hs, mut inv) in q.iter_mut(world) {
                if *f == Faction::Blue {
                    hs.mode = HubMode::Building;
                    inv.take(crate::types::ResourceKind::LightAmmo, 9999.0);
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
                let d = crate::map::spawn_drone(
                    &mut commands,
                    &cfg,
                    &assets,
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
            .map(|&d| app.world().get::<Transform>(d).unwrap().translation.truncate())
            .collect();

        // Advance another 1.5 seconds (30 steps) -> settled drones should stay still (no spinning!)
        for _ in 0..30 {
            app.update();
        }
        let pos_after: Vec<Vec2> = drones
            .iter()
            .map(|&d| app.world().get::<Transform>(d).unwrap().translation.truncate())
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
    fn enemy_ai_bootstraps_economy_and_produces_light_combat_drones() {
        let mut app = build_headless_app();
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ));
        app.update();

        // Advance simulation with deterministic fixed dt (0.1s per step * 1200 steps = 120s game time)
        for _ in 0..1200 {
            app.update();
        }
        let lights_at_2m = app
            .world_mut()
            .query::<(&Faction, &Drone)>()
            .iter(app.world())
            .filter(|(f, d)| **f == Faction::Red && d.kind == DroneKind::LightCombat)
            .count();
        let pp_at_2m = app
            .world_mut()
            .query::<(&Faction, &crate::types::Building)>()
            .iter(app.world())
            .filter(|(f, b)| **f == Faction::Red && b.kind == BuildingKind::PowerPlant)
            .count();
        if lights_at_2m < 3 {
            let mut bldgs_info = Vec::new();
            for (f, b, inv, fs, ps) in app
                .world_mut()
                .query::<(
                    &Faction,
                    &crate::types::Building,
                    &crate::types::Inventory,
                    Option<&crate::types::FactoryState>,
                    &crate::types::PowerStatus,
                )>()
                .iter(app.world())
            {
                if *f == Faction::Red {
                    bldgs_info.push(format!(
                        "{:?}(m={:.0},sm={:.0},sc={:.0},bp={:.0},eff={:.2},rec={:?})",
                        b.kind,
                        inv.amount(crate::types::ResourceKind::Metal),
                        inv.amount(crate::types::ResourceKind::ScrapMetal),
                        inv.amount(crate::types::ResourceKind::Scrap),
                        inv.amount(crate::types::ResourceKind::BatteryPack),
                        ps.efficiency,
                        fs.and_then(|x| x.active)
                    ));
                }
            }
            let mut sites_info = Vec::new();
            for (f, s) in app
                .world_mut()
                .query::<(&Faction, &crate::types::ConstructionSite)>()
                .iter(app.world())
            {
                if *f == Faction::Red {
                    sites_info.push(format!(
                        "{:?}({:.0}/{:.0},w={:.1}/{:.1})",
                        s.kind, s.metal_delivered, s.metal_required, s.work_done, s.work_required
                    ));
                }
            }
            let mut hub_m = 0.0;
            for (f, _, inv) in app
                .world_mut()
                .query::<(&Faction, &HubState, &crate::types::Inventory)>()
                .iter(app.world())
            {
                if *f == Faction::Red {
                    hub_m = inv.amount(crate::types::ResourceKind::Metal);
                }
            }
            panic!(
                "Red AI should produce at least 3 LightCombat drones by 2:00 (got {lights_at_2m}); hub_m={hub_m:.0}, bldgs={bldgs_info:?}, sites={sites_info:?}"
            );
        }
        assert!(
            pp_at_2m <= 2,
            "Red AI should not over-build duplicate PowerPlants by 2:00 (got {pp_at_2m})"
        );

        // Continue to 220s total game time
        for _ in 0..1000 {
            app.update();
        }

        let world = app.world_mut();
        let red_hub_deployed = world
            .query::<(&Faction, &HubState)>()
            .iter(world)
            .any(|(f, hs)| *f == Faction::Red && hs.mode == HubMode::Building);
        assert!(red_hub_deployed, "Red AI should deploy its Hub into Building mode");

        let mut red_bldgs = std::collections::HashMap::<BuildingKind, usize>::new();
        for (f, b) in world.query::<(&Faction, &crate::types::Building)>().iter(world) {
            if *f == Faction::Red {
                *red_bldgs.entry(b.kind).or_insert(0) += 1;
            }
        }
        assert!(
            red_bldgs.get(&BuildingKind::PowerPlant).copied().unwrap_or(0) >= 1,
            "Red AI should build a PowerPlant: {:?}",
            red_bldgs
        );
        assert!(
            red_bldgs.get(&BuildingKind::RecyclingPlant).copied().unwrap_or(0) >= 1,
            "Red AI should build a RecyclingPlant: {:?}",
            red_bldgs
        );
        assert!(
            red_bldgs.get(&BuildingKind::Smelter).copied().unwrap_or(0) >= 1,
            "Red AI should build a Smelter: {:?}",
            red_bldgs
        );
        assert!(
            red_bldgs.get(&BuildingKind::Factory).copied().unwrap_or(0) >= 1,
            "Red AI should build a Factory: {:?}",
            red_bldgs
        );

        let mut red_drones = std::collections::HashMap::<DroneKind, usize>::new();
        for (f, d) in world.query::<(&Faction, &Drone)>().iter(world) {
            if *f == Faction::Red {
                *red_drones.entry(d.kind).or_insert(0) += 1;
            }
        }
        assert!(
            red_drones.get(&DroneKind::Harvester).copied().unwrap_or(0) >= 1,
            "Red AI should build Harvester(s): {:?}",
            red_drones
        );
        assert!(
            red_drones.get(&DroneKind::Transport).copied().unwrap_or(0) >= 1,
            "Red AI should build Transport(s): {:?}",
            red_drones
        );
        let mut df_diag = Vec::new();
        for (f, b, ps, inv, df) in world
            .query::<(
                &Faction,
                &crate::types::Building,
                &crate::types::PowerStatus,
                &crate::types::Inventory,
                Option<&crate::types::FactoryState>,
            )>()
            .iter(world)
        {
            if *f == Faction::Red {
                df_diag.push(format!(
                    "{:?}(eff={:.2},ore={:.0},met={:.0},tot={:.0}/{:.0},df={:?})",
                    b.kind,
                    ps.efficiency,
                    inv.amount(crate::types::ResourceKind::Ore),
                    inv.amount(crate::types::ResourceKind::Metal),
                    inv.total(),
                    inv.capacity,
                    df.map(|d| (d.selected, d.active, d.switch_timer, d.progress))
                ));
            }
        }
        let mut t_diag = Vec::new();
        for (f, d, p, inv, wt) in world
            .query::<(
                &Faction,
                &Drone,
                &crate::types::Power,
                &crate::types::Inventory,
                &crate::types::WorkerTask,
            )>()
            .iter(world)
        {
            if *f == Faction::Red {
                t_diag.push(format!(
                    "{:?}(pow={:.0},tot={:.0},task={:?})",
                    d.kind,
                    p.current,
                    inv.total(),
                    wt.state
                ));
            }
        }
        assert!(
            red_drones.get(&DroneKind::LightCombat).copied().unwrap_or(0) >= 4,
            "Red AI should produce multiple LightCombat drones: {:?}\nBuildings: {:#?}\nWorkers: {:#?}",
            red_drones,
            df_diag,
            t_diag
        );
        let deployed_red_lights = world
            .query::<(&Faction, &Drone, &crate::types::CombatUnit)>()
            .iter(world)
            .filter(|(f, d, c)| {
                **f == Faction::Red && d.kind == DroneKind::LightCombat && c.ready_to_deploy
            })
            .count();
        assert!(
            deployed_red_lights >= 2,
            "Red LightCombat drones should load ammo and deploy to the perimeter (got {})",
            deployed_red_lights
        );
        // Verify Red's powered buildings are not left chronically power-starved
        let starved_red_bldgs = world
            .query::<(&Faction, &crate::types::Building, &crate::types::PowerStatus)>()
            .iter(world)
            .filter(|(f, b, ps)| **f == Faction::Red && b.kind.requires_power() && ps.efficiency < 0.85)
            .count();
        assert_eq!(
            starved_red_bldgs, 0,
            "Red AI should keep its powered buildings supplied without chronic power starvation\nBuildings: {:#?}",
            df_diag
        );
    }

    #[test]
    fn streamed_loading_and_unloading_transfers_gradually_over_time() {
        let mut app = build_headless_app();
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(200),
        ));
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let assets = app.world().resource::<VisualAssets>().clone();
        let expected_step = cfg.logistics.transfer_rate * 0.2;

        // Spawn Warehouse (with 100 Metal), DroneFactory (0 Metal), and Transport next to Warehouse
        let (wh, df, tr) = {
            let mut commands = app.world_mut().commands();
            let wh = crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::Warehouse,
                Vec2::new(-400.0, 400.0),
            );
            let df = crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::Factory,
                Vec2::new(-200.0, 400.0),
            );
            let tr = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Transport,
                Vec2::new(-360.0, 400.0),
            );
            (wh, df, tr)
        };
        app.world_mut().flush();

        app.world_mut()
            .get_mut::<crate::types::Inventory>(wh)
            .unwrap()
            .add_unfiltered(crate::types::ResourceKind::Metal, 100.0);
        app.world_mut()
            .get_mut::<crate::types::WorkerTask>(tr)
            .unwrap()
            .state = crate::types::WorkerBehavior::TransportPickup {
            source: wh,
            dest: df,
            resource: crate::types::ResourceKind::Metal,
            amount: 45.0,
        };

        // Tick 1 (0.2s): Transport should stream ONLY ~expected_step (5.0), NOT all 45 at once!
        app.update();
        let loaded_after_1 = app
            .world()
            .get::<crate::types::Inventory>(tr)
            .unwrap()
            .amount(crate::types::ResourceKind::Metal);
        assert!(
            (loaded_after_1 - expected_step).abs() < 0.5,
            "Expected streamed pickup of ~{:.1} after 0.2s, got {:.1}",
            expected_step,
            loaded_after_1
        );
        assert!(
            matches!(
                app.world().get::<crate::types::WorkerTask>(tr).unwrap().state,
                crate::types::WorkerBehavior::TransportPickup { .. }
            ),
            "Transport should remain in TransportPickup while loading gradually"
        );

        // Finish loading over the remaining ~1.8s
        for _ in 0..10 {
            app.update();
        }
        let loaded_full = app
            .world()
            .get::<crate::types::Inventory>(tr)
            .unwrap()
            .amount(crate::types::ResourceKind::Metal);
        assert!(
            (loaded_full - 45.0).abs() < 0.5,
            "Transport should finish streaming full 45 Metal, got {:.1}",
            loaded_full
        );
        assert!(
            matches!(
                app.world().get::<crate::types::WorkerTask>(tr).unwrap().state,
                crate::types::WorkerBehavior::TransportDeliver { .. }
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
            .get::<crate::types::Inventory>(df)
            .unwrap()
            .amount(crate::types::ResourceKind::Metal);
        assert!(
            (df_after_1 - expected_step).abs() < 0.5,
            "Expected streamed unload of ~{:.1} after 0.2s, got {:.1}",
            expected_step,
            df_after_1
        );
        assert!(
            matches!(
                app.world().get::<crate::types::WorkerTask>(tr).unwrap().state,
                crate::types::WorkerBehavior::TransportDeliver { .. }
            ),
            "Transport should stay in TransportDeliver while streaming unload"
        );

        for _ in 0..10 {
            app.update();
        }
        let df_final = app
            .world()
            .get::<crate::types::Inventory>(df)
            .unwrap()
            .amount(crate::types::ResourceKind::Metal);
        assert!(
            (df_final - 45.0).abs() < 0.5,
            "DroneFactory should receive all 45 streamed Metal, got {:.1}",
            df_final
        );
    }

    #[test]
    fn grid_based_building_and_interactive_trench_drawing_work() {
        let mut app = build_headless_app();
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let g = cfg.map.build_grid_size;

        // 1. Verify grid snapping aligns arbitrary coordinates to build-grid cell centers
        let snapped = crate::map::snap_to_build_grid(Vec2::new(13.7, -91.2), &cfg);
        assert_eq!(snapped, Vec2::new(0.5 * g, -2.5 * g));

        // 2. Verify compute_trench_line creates continuous grid-aligned oriented segments
        let diag = crate::map::compute_trench_line(Vec2::new(0.0, 0.0), Vec2::new(160.0, 160.0), &cfg);
        assert_eq!(diag.len(), 5);
        for i in 1..diag.len() {
            let step = diag[i].0 - diag[i - 1].0;
            assert!(
                step.x.abs() <= g + 0.01 && step.y.abs() <= g + 0.01,
                "Trench cells must be 8-connected on the build grid"
            );
        }
        assert!((diag[0].1 - std::f32::consts::FRAC_PI_4).abs() < 0.01);

        // 3. Verify interactive Trench mouse controls in UiPlugin:
        //    Left-click start -> Move -> Right-click cancels; then Left-click start -> Move -> Left-click finalizes!
        app.world_mut().resource_mut::<PlayerControl>().placing = Some(BuildingKind::Trench);
        app.world_mut().resource_mut::<PlayerControl>().pointer_over_ui = false;
        app.world_mut().resource_mut::<PlayerControl>().cursor_world = Some(Vec2::new(-800.0, 600.0));

        // Left-click #1: start trench
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .clear_just_pressed(MouseButton::Left);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(MouseButton::Left);
        assert!(
            app.world().resource::<PlayerControl>().trench_start.is_some(),
            "First left-click should start drawing a trench"
        );

        // Right-click in between: cancels active trench draw without placing sites
        app.world_mut().resource_mut::<PlayerControl>().cursor_world = Some(Vec2::new(-640.0, 600.0));
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .clear_just_pressed(MouseButton::Right);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(MouseButton::Right);
        assert!(
            app.world().resource::<PlayerControl>().trench_start.is_none(),
            "Right-click in between should cancel the active trench"
        );
        let sites_after_cancel = app
            .world_mut()
            .query::<&crate::types::ConstructionSite>()
            .iter(app.world())
            .filter(|s| s.kind == BuildingKind::Trench)
            .count();
        assert_eq!(sites_after_cancel, 0);

        // Now Left-click #1 at (-800, 600), move to (-640, 600), Left-click #2 to finalize!
        app.world_mut().resource_mut::<PlayerControl>().cursor_world = Some(Vec2::new(-800.0, 600.0));
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .clear_just_pressed(MouseButton::Left);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(MouseButton::Left);

        app.world_mut().resource_mut::<PlayerControl>().cursor_world = Some(Vec2::new(-640.0, 600.0));
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();

        let sites_after_finalize = app
            .world_mut()
            .query::<&crate::types::ConstructionSite>()
            .iter(app.world())
            .filter(|s| s.kind == BuildingKind::Trench)
            .count();
        assert_eq!(
            sites_after_finalize, 5,
            "Left-click finalize should queue all 5 grid-aligned trench segments"
        );
        assert!(app.world().resource::<PlayerControl>().trench_start.is_none());
    }

    #[test]
    fn play_again_restart_rebuilds_world_size_and_config_settings() {
        assert!(
            GameConfig::try_load_from_disk().is_ok(),
            "try_load_from_disk must succeed on config.toml"
        );

        let mut app = build_headless_app();
        app.update();

        // Simulate post-victory state + modified world size / config settings
        {
            let mut cfg = app.world_mut().resource_mut::<GameConfig>();
            cfg.map.width = 4800.0;
            cfg.map.height = 2400.0;
            cfg.map.start_x_offset = 800.0;
            cfg.map.starting_scrap_amount = 7777.0;
            cfg.camera.initial_zoom = 2.0;
            cfg.fog_of_war.cell_size = 60.0;
            cfg.territory.cell_size = 80.0;
            cfg.buildings.warehouse.metal_cost = 99.0;
        }
        *app.world_mut().resource_mut::<MatchOutcome>() = MatchOutcome::Victory(Faction::Blue);
        app.world_mut().resource_mut::<SimSpeed>().paused = true;
        app.world_mut().resource_mut::<crate::enemy_ai::EnemyAiState>().elapsed = 123.0;
        app.world_mut().resource_mut::<crate::ui::MatchClock>().elapsed_secs = 245.0;
        app.world_mut().resource_mut::<BuildQueueCounter>().next_order = 42;
        {
            let mut cam_q = app
                .world_mut()
                .query_filtered::<(&mut Transform, &mut crate::map::CameraZoomTarget), With<Camera2d>>();
            for (mut tf, mut z) in cam_q.iter_mut(app.world_mut()) {
                tf.translation = Vec3::new(3500.0, 1200.0, 999.0);
                z.target_scale = 4.5;
            }
        }

        // Trigger restart (using the modified in-memory GameConfig)
        {
            let mut req = app
                .world_mut()
                .resource_mut::<crate::ui::MatchRestartRequest>();
            req.requested = true;
            req.reload_config_from_disk = false;
        }
        app.update();
        app.update();

        assert_eq!(*app.world().resource::<MatchOutcome>(), MatchOutcome::Playing);
        assert!(!app.world().resource::<SimSpeed>().paused);
        assert_eq!(app.world().resource::<BuildQueueCounter>().next_order, 0);
        assert!(
            app.world().resource::<crate::ui::MatchClock>().elapsed_secs < 1.0,
            "MatchClock should reset to 0 on restart"
        );

        // Fog of War & overlay sprite rebuilt to 4800x2400 @ cell_size 60
        let fog = app.world().resource::<crate::fog::FogOfWar>();
        assert!((fog.map_width - 4800.0).abs() < 0.01);
        assert!((fog.map_height - 2400.0).abs() < 0.01);
        assert_eq!(fog.cols, 80);
        assert_eq!(fog.rows, 40);
        let fog_size = app
            .world_mut()
            .query_filtered::<&Sprite, With<crate::fog::FogOverlay>>()
            .iter(app.world())
            .next()
            .and_then(|s| s.custom_size)
            .expect("FogOverlay sprite should exist");
        assert_eq!(fog_size, Vec2::new(4800.0, 2400.0));

        // Territory & NavGrid rebuilt to 4800x2400
        let terr = app.world().resource::<crate::territory::TerritoryState>();
        assert!((terr.map_width - 4800.0).abs() < 0.01);
        assert!((terr.map_height - 2400.0).abs() < 0.01);
        assert_eq!(terr.cols, 60);
        assert_eq!(terr.rows, 30);

        let nav = app.world().resource::<crate::nav::NavGrid>();
        assert!((nav.map_width - 4800.0).abs() < 0.01);
        assert!((nav.map_height - 2400.0).abs() < 0.01);

        // Camera re-centered on Blue Hub with initial_zoom = 2.0
        let (cam_pos, cam_target_zoom, cam_ortho_scale) = {
            let mut cam_q = app.world_mut().query_filtered::<(
                &Transform,
                &crate::map::CameraZoomTarget,
                &Projection,
            ), With<Camera2d>>();
            let (tf, z, p) = cam_q.iter(app.world()).next().expect("Camera2d should exist");
            let s = match p {
                Projection::Orthographic(o) => o.scale,
                _ => 0.0,
            };
            (tf.translation.truncate(), z.target_scale, s)
        };
        assert!((cam_pos.x - (-800.0 + 120.0)).abs() < 1.0, "cam_pos={cam_pos:?}");
        assert!(cam_pos.y.abs() < 1.0);
        assert!((cam_target_zoom - 2.0).abs() < 0.01);
        assert!((cam_ortho_scale - 2.0).abs() < 0.01);

        // Hubs respawned at +/-800 and starting ores have 7777 ore
        let hubs: Vec<(Faction, Vec2)> = app
            .world_mut()
            .query::<(&Faction, &Drone, &Transform)>()
            .iter(app.world())
            .filter(|(_, d, _)| d.kind == DroneKind::Hub)
            .map(|(f, _, tf)| (*f, tf.translation.truncate()))
            .collect();
        assert_eq!(hubs.len(), 2);
        let blue_hub = hubs.iter().find(|(f, _)| *f == Faction::Blue).unwrap().1;
        let red_hub = hubs.iter().find(|(f, _)| *f == Faction::Red).unwrap().1;
        assert!((blue_hub.x + 800.0).abs() < 1.0, "blue_hub={blue_hub:?}");
        assert!((red_hub.x - 800.0).abs() < 1.0, "red_hub={red_hub:?}");

        let starting_scraps = app
            .world_mut()
            .query::<&crate::types::ScrapHeap>()
            .iter(app.world())
            .filter(|s| (s.max_scrap - 7777.0).abs() < 0.01)
            .count();
        assert_eq!(
            starting_scraps, 2,
            "Both starting scrap heaps should use updated starting_scrap_amount"
        );
    }

    #[test]
    fn unified_factory_retool_penalties_armor_plates_and_red_arc_default() {
        use crate::types::{FactoryRecipe, FactoryState, Inventory, PerimeterFormation, ResourceKind};

        let mut app = build_headless_app();
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(200),
        ));
        app.update();

        // 1. Red defaults to Arc formation, Blue defaults to Circle
        {
            let terr = app.world().resource::<crate::territory::TerritoryState>();
            assert_eq!(terr.red_front.formation, PerimeterFormation::Arc);
            assert_eq!(terr.blue_front.formation, PerimeterFormation::Circle);
        }

        let cfg = app.world().resource::<GameConfig>().clone();
        let assets = app.world().resource::<VisualAssets>().clone();
        let fstats = &cfg.buildings.factory;

        // 2. Retool penalty: same-section < cross-section
        let same_sec = FactoryState::switch_downtime_for(
            Some(FactoryRecipe::Drone(DroneKind::LightCombat)),
            Some(FactoryRecipe::Drone(DroneKind::HeavyCombat)),
            fstats,
        );
        let cross_sec = FactoryState::switch_downtime_for(
            Some(FactoryRecipe::Drone(DroneKind::LightCombat)),
            Some(FactoryRecipe::Ammo(ResourceKind::LightAmmo)),
            fstats,
        );
        let cross_metals = FactoryState::switch_downtime_for(
            Some(FactoryRecipe::Ammo(ResourceKind::LightAmmo)),
            Some(FactoryRecipe::ArmorPlate),
            fstats,
        );
        assert!((same_sec - fstats.switch_downtime).abs() < 0.01);
        assert!((cross_sec - fstats.section_switch_downtime).abs() < 0.01);
        assert!((cross_metals - fstats.section_switch_downtime).abs() < 0.01);
        assert!(cross_sec > same_sec);

        // 3. Spawn a powered Factory + PowerPlant and test Metals -> ArmorPlate + HeavyCombat plate requirement
        let fac = {
            let mut commands = app.world_mut().commands();
            crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::PowerPlant,
                Vec2::new(0.0, 500.0),
            );
            crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::Factory,
                Vec2::new(80.0, 500.0),
            )
        };
        app.world_mut().flush();

        // Stock Metal and switch to Metals -> ArmorPlate (cross-section penalty!)
        app.world_mut()
            .entity_mut(fac)
            .get_mut::<Inventory>()
            .unwrap()
            .add_unfiltered(ResourceKind::Metal, 140.0);
        app.world_mut()
            .entity_mut(fac)
            .get_mut::<FactoryState>()
            .unwrap()
            .selected = Some(FactoryRecipe::ArmorPlate);

        app.update();
        let timer_after_cross = app.world().entity(fac).get::<FactoryState>().unwrap().switch_timer;
        assert!(
            timer_after_cross > fstats.switch_downtime,
            "Cross-section switch should incur larger downtime ({:.2}s > {:.2}s)",
            timer_after_cross,
            fstats.switch_downtime
        );

        // Advance through retooling + several ArmorPlate batches (12s retool + 10s production = 110 ticks @ 0.2s)
        for _ in 0..120 {
            app.update();
        }
        let plates_made = app
            .world()
            .entity(fac)
            .get::<Inventory>()
            .unwrap()
            .amount(ResourceKind::ArmorPlate);
        assert!(
            plates_made >= cfg.drones.heavy_combat.armor_plate_cost,
            "Metals section should produce Armor Plates, got {:.1}",
            plates_made
        );

        // 4. Heavy Combat requires Armor Plates: clear plates, switch to HeavyCombat -> must NOT build!
        {
            let mut em = app.world_mut().entity_mut(fac);
            let mut inv = em.get_mut::<Inventory>().unwrap();
            inv.take(ResourceKind::ArmorPlate, 999.0);
            inv.add_unfiltered(ResourceKind::Metal, 140.0);
            let mut fs = em.get_mut::<FactoryState>().unwrap();
            fs.selected = Some(FactoryRecipe::Drone(DroneKind::HeavyCombat));
            fs.active = Some(FactoryRecipe::Drone(DroneKind::HeavyCombat));
            fs.switch_timer = 0.0;
            fs.progress = 0.0;
        }
        for _ in 0..60 {
            app.update();
        }
        let heavies_without_plates = app
            .world_mut()
            .query::<(&Faction, &Drone)>()
            .iter(app.world())
            .filter(|(f, d)| **f == Faction::Blue && d.kind == DroneKind::HeavyCombat)
            .count();
        assert_eq!(
            heavies_without_plates, 0,
            "Heavy Combat drone must NOT be built without Armor Plates"
        );

        // Supply Armor Plates -> Heavy Combat drone builds and consumes both Metal and Armor Plates
        app.world_mut()
            .entity_mut(fac)
            .get_mut::<Inventory>()
            .unwrap()
            .add_unfiltered(ResourceKind::ArmorPlate, cfg.drones.heavy_combat.armor_plate_cost);
        for _ in 0..60 {
            app.update();
        }
        let heavies_with_plates = app
            .world_mut()
            .query::<(&Faction, &Drone)>()
            .iter(app.world())
            .filter(|(f, d)| **f == Faction::Blue && d.kind == DroneKind::HeavyCombat)
            .count();
        assert_eq!(
            heavies_with_plates, 1,
            "Heavy Combat drone should build once Metal + Armor Plates are supplied"
        );
    }

    #[test]
    fn recharge_drone_and_station_simultaneous_charging_limits() {
        use crate::types::{Power, WorkerBehavior, WorkerTask};

        let mut app = build_headless_app();
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ));
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let assets = app.world().resource::<VisualAssets>().clone();
        assert_eq!(cfg.drones.recharge.max_simultaneous_targets, 2);
        assert_eq!(cfg.buildings.recharge_station.max_simultaneous_drones, 3);

        // 1. Recharge Drone with 3 low-power friendly drones in service_radius -> charges 2 at once
        let (rc_drone, u1, u2, u3) = {
            let mut commands = app.world_mut().commands();
            let base = Vec2::new(-1800.0, 1200.0);
            let rc = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Recharge,
                base,
            );
            let d1 = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Transport,
                base + Vec2::new(25.0, 0.0),
            );
            let d2 = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Transport,
                base + Vec2::new(-25.0, 0.0),
            );
            let d3 = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Transport,
                base + Vec2::new(0.0, 25.0),
            );
            (rc, d1, d2, d3)
        };
        app.world_mut().flush();

        // Set staggered low power levels: u1 (20%) < u2 (35%) < u3 (60%)
        app.world_mut().entity_mut(u1).get_mut::<Power>().unwrap().current = 26.0;
        app.world_mut().entity_mut(u2).get_mut::<Power>().unwrap().current = 45.0;
        app.world_mut().entity_mut(u3).get_mut::<Power>().unwrap().current = 78.0;
        app.world_mut().entity_mut(rc_drone).get_mut::<WorkerTask>().unwrap().state =
            WorkerBehavior::RechargingUnit(u1);

        app.update();

        let p1 = app.world().entity(u1).get::<Power>().unwrap().current;
        let p2 = app.world().entity(u2).get::<Power>().unwrap().current;
        let p3 = app.world().entity(u3).get::<Power>().unwrap().current;
        assert!(p1 > 27.0, "Primary target u1 should recharge (got {p1:.2})");
        assert!(p2 > 46.0, "Second-lowest target u2 should also recharge simultaneously (got {p2:.2})");
        assert!(p3 <= 78.0, "Third target u3 should NOT be charged when max_simultaneous_targets=2 (got {p3:.2})");

        // 2. Recharge Station with 4 low-power drones in service_radius -> charges 3 at once
        let (s1, s2, s3, s4) = {
            let mut commands = app.world_mut().commands();
            let base = Vec2::new(-1800.0, -1200.0);
            crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::PowerPlant,
                base + Vec2::new(100.0, 0.0),
            );
            crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::RechargeStation,
                base,
            );
            let a = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Miner,
                base + Vec2::new(45.0, 0.0),
            );
            let b = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Miner,
                base + Vec2::new(-45.0, 0.0),
            );
            let c = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Miner,
                base + Vec2::new(0.0, 45.0),
            );
            let d = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Miner,
                base + Vec2::new(0.0, -45.0),
            );
            (a, b, c, d)
        };
        app.world_mut().flush();

        app.world_mut().entity_mut(s1).get_mut::<Power>().unwrap().current = 20.0;
        app.world_mut().entity_mut(s2).get_mut::<Power>().unwrap().current = 35.0;
        app.world_mut().entity_mut(s3).get_mut::<Power>().unwrap().current = 50.0;
        app.world_mut().entity_mut(s4).get_mut::<Power>().unwrap().current = 80.0;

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
        let mut app = build_headless_app();
        app.set_error_handler(bevy::ecs::error::panic);
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ));
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let assets = app.world().resource::<VisualAssets>().clone();
        let base = Vec2::new(-500.0, 200.0);
        let (station, hauler, carried) = {
            let mut commands = app.world_mut().commands();
            let st = crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::RepairStation,
                base,
            );
            let h = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Hauler,
                base + Vec2::new(35.0, 0.0),
            );
            let u = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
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
            let mut task = w.get_mut::<crate::types::WorkerTask>().unwrap();
            task.carrying_unit = Some(carried);
            task.state = crate::types::WorkerBehavior::DeliveringDisabledUnit {
                unit: carried,
                station,
            };
        }
        app.world_mut()
            .entity_mut(carried)
            .insert(crate::types::CarriedBy(hauler));

        // Kill the carried unit before the hauler drops it off
        app.world_mut().entity_mut(carried).despawn();

        // Tick several frames; panic error handler will fail if any command targets despawned `carried`
        for _ in 0..3 {
            app.update();
        }

        let task = app
            .world()
            .entity(hauler)
            .get::<crate::types::WorkerTask>()
            .unwrap();
        assert_eq!(
            task.carrying_unit, None,
            "Hauler should clear stale carrying_unit when cargo is destroyed"
        );
        assert!(
            !matches!(
                task.state,
                crate::types::WorkerBehavior::DeliveringDisabledUnit { .. }
            ),
            "Hauler should abort DeliveringDisabledUnit when cargo is destroyed"
        );
    }

    #[test]
    fn two_constructors_finishing_demolition_despawn_and_refund_once() {
        let mut app = build_headless_app();
        app.set_error_handler(bevy::ecs::error::panic);
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(200),
        ));
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let assets = app.world().resource::<VisualAssets>().clone();
        let base = Vec2::new(-500.0, -250.0);

        // Drain any existing Blue warehouses/hubs or place a fresh Warehouse to measure exact refund
        let (warehouse, smelter, c1, c2) = {
            let mut commands = app.world_mut().commands();
            let wh = crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::Warehouse,
                base + Vec2::new(-120.0, 0.0),
            );
            let sm = crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::Smelter,
                base,
            );
            let con1 = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Constructor,
                base + Vec2::new(35.0, 0.0),
            );
            let con2 = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Constructor,
                base + Vec2::new(-35.0, 0.0),
            );
            (wh, sm, con1, con2)
        };
        app.world_mut().flush();

        // Mark smelter almost done demolishing and assign both constructors directly to it
        let demo_dur = cfg.health.demolition_time;
        app.world_mut()
            .entity_mut(smelter)
            .insert(crate::types::DemolitionOrder {
                progress: demo_dur - 0.05,
                duration: demo_dur,
            });
        for con in [c1, c2] {
            app.world_mut()
                .entity_mut(con)
                .get_mut::<crate::types::WorkerTask>()
                .unwrap()
                .state = crate::types::WorkerBehavior::Demolishing(smelter);
        }

        // Measure total Blue warehouse metal before demolition
        let metal_before: f32 = {
            let mut q = app
                .world_mut()
                .query::<(&Faction, &crate::types::Building, &crate::types::Inventory)>();
            q.iter(app.world())
                .filter(|(f, b, _)| **f == Faction::Blue && b.kind == BuildingKind::Warehouse)
                .map(|(_, _, inv)| inv.amount(crate::types::ResourceKind::Metal))
                .sum()
        };

        // Single tick where both constructors push DemolishTick on `smelter`
        app.update();

        assert!(
            app.world().get_entity(smelter).is_err(),
            "Demolished smelter should be despawned"
        );
        let metal_after: f32 = {
            let mut q = app
                .world_mut()
                .query::<(&Faction, &crate::types::Building, &crate::types::Inventory)>();
            q.iter(app.world())
                .filter(|(f, b, _)| **f == Faction::Blue && b.kind == BuildingKind::Warehouse)
                .map(|(_, _, inv)| inv.amount(crate::types::ResourceKind::Metal))
                .sum()
        };
        let expected_refund =
            BuildingKind::Smelter.stats(&cfg).metal_cost * cfg.health.demolition_refund_fraction;
        let gained = metal_after - metal_before;
        assert!(
            (gained - expected_refund).abs() < 0.1,
            "Demolition should refund exactly once ({expected_refund:.1}), got {gained:.1} (warehouse={warehouse:?})"
        );
    }

    #[test]
    fn destroyed_and_finished_construction_site_does_not_double_despawn() {
        let mut app = build_headless_app();
        app.set_error_handler(bevy::ecs::error::panic);
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let assets = app.world().resource::<VisualAssets>().clone();
        let pos = Vec2::new(-400.0, 300.0);
        let mut counter = BuildQueueCounter::default();
        let site = {
            let mut commands = app.world_mut().commands();
            crate::map::spawn_construction_site(
                &mut commands,
                &cfg,
                &assets,
                &mut counter,
                Faction::Blue,
                BuildingKind::Smelter,
                pos,
            )
        };
        app.world_mut().flush();

        // Mark construction site simultaneously completed AND destroyed
        {
            let mut e = app.world_mut().entity_mut(site);
            let mut cs = e.get_mut::<crate::types::ConstructionSite>().unwrap();
            cs.work_done = cs.work_required;
            cs.metal_delivered = cs.metal_required;
            e.get_mut::<crate::types::Health>().unwrap().current = 0.0;
        }

        let smelters_before = {
            let mut q = app.world_mut().query::<&crate::types::Building>();
            q.iter(app.world())
                .filter(|b| b.kind == BuildingKind::Smelter)
                .count()
        };

        app.update();

        assert!(
            app.world().get_entity(site).is_err(),
            "Destroyed construction site should be despawned"
        );
        let smelters_after = {
            let mut q = app.world_mut().query::<&crate::types::Building>();
            q.iter(app.world())
                .filter(|b| b.kind == BuildingKind::Smelter)
                .count()
        };
        assert_eq!(
            smelters_after, smelters_before,
            "Destroyed construction site should not spawn a completed building"
        );
    }

    #[test]
    fn starting_scrap_heaps_and_random_ore_and_scrap_spawn() {
        let mut app = build_headless_app();
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let hubs: Vec<(Faction, Vec2)> = app
            .world_mut()
            .query::<(&Faction, &Drone, &Transform)>()
            .iter(app.world())
            .filter(|(_, d, _)| d.kind == DroneKind::Hub)
            .map(|(f, _, tf)| (*f, tf.translation.truncate()))
            .collect();
        assert_eq!(hubs.len(), 2);

        let scrap_positions: Vec<(Vec2, f32)> = app
            .world_mut()
            .query::<(&Transform, &crate::types::ScrapHeap)>()
            .iter(app.world())
            .map(|(tf, s)| (tf.translation.truncate(), s.max_scrap))
            .collect();
        let ore_positions: Vec<Vec2> = app
            .world_mut()
            .query::<(&Transform, &OreDeposit)>()
            .iter(app.world())
            .map(|(tf, _)| tf.translation.truncate())
            .collect();

        // Each Hub has a guaranteed starting Scrap Heap within starting_scrap_min_dist..=max_dist
        for (faction, hpos) in &hubs {
            let near_scrap = scrap_positions.iter().any(|&(sp, amt)| {
                let d = hpos.distance(sp);
                d >= cfg.map.starting_scrap_min_dist - 1.0
                    && d <= cfg.map.starting_scrap_max_dist + 1.0
                    && (amt - cfg.map.starting_scrap_amount).abs() < 0.1
            });
            assert!(
                near_scrap,
                "{faction:?} Hub should have a starting Scrap Heap nearby"
            );
            // Ore deposits do NOT spawn right inside the starting Hub radius (<260)
            let near_ore = ore_positions.iter().any(|op| hpos.distance(*op) < 250.0);
            assert!(
                !near_ore,
                "{faction:?} Hub should start next to a Scrap Heap rather than an Ore Deposit"
            );
        }

        // Random extra scrap heaps and random ore deposits also exist elsewhere on the map
        assert!(
            scrap_positions.len() > 2,
            "Expected extra random scrap heaps beyond the 2 starting heaps (got {})",
            scrap_positions.len()
        );
        assert!(
            ore_positions.len() >= 4,
            "Expected random ore deposits scattered across the map (got {})",
            ore_positions.len()
        );
    }

    #[test]
    fn scrap_economy_harvester_recycling_smelter_and_light_combat_battery_requirement() {
        use crate::types::{FactoryRecipe, FactoryState, Inventory, ResourceKind, ScrapHeap};

        let mut app = build_headless_app();
        app.set_error_handler(bevy::ecs::error::panic);
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ));
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let assets = app.world().resource::<VisualAssets>().clone();
        let base = Vec2::new(-1800.0, 1200.0);

        // 1. Test Harvester harvesting Scrap vs mining Ore (slower than Miner)
        let (scrap_heap, ore_node, harvester_scrap, harvester_ore, miner_ore, rp, smelter, fac) = {
            let mut commands = app.world_mut().commands();
            crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::PowerPlant,
                base + Vec2::new(0.0, 90.0),
            );
            let sh = crate::map::spawn_scrap_heap(
                &mut commands,
                &cfg,
                &assets,
                base + Vec2::new(-120.0, 0.0),
                1000.0,
            );
            let on = crate::map::spawn_ore_deposit(
                &mut commands,
                &cfg,
                &assets,
                base + Vec2::new(220.0, 0.0),
                1000.0,
            );
            let hs = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Harvester,
                base + Vec2::new(-100.0, 0.0),
            );
            let ho = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Harvester,
                base + Vec2::new(200.0, 0.0),
            );
            let mo = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Miner,
                base + Vec2::new(240.0, 0.0),
            );
            let rp = crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::RecyclingPlant,
                base + Vec2::new(-40.0, 0.0),
            );
            let sm = crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::Smelter,
                base + Vec2::new(40.0, 0.0),
            );
            let fa = crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::Factory,
                base + Vec2::new(120.0, 0.0),
            );
            (sh, on, hs, ho, mo, rp, sm, fa)
        };
        app.world_mut().flush();

        // Pin harvesters/miner to specific nodes and run 10 ticks (1.0s)
        app.world_mut()
            .entity_mut(harvester_scrap)
            .insert(crate::types::MinerAssignment {
                ore_deposit: scrap_heap,
            });
        app.world_mut()
            .entity_mut(harvester_ore)
            .insert(crate::types::MinerAssignment {
                ore_deposit: ore_node,
            });
        app.world_mut()
            .entity_mut(miner_ore)
            .insert(crate::types::MinerAssignment {
                ore_deposit: ore_node,
            });

        // Reveal area for Blue fog
        app.world_mut().resource_mut::<crate::fog::FogOfWar>().debug_reveal_all = true;
        for _ in 0..10 {
            app.update();
        }

        let h_scrap_collected = app
            .world()
            .entity(harvester_scrap)
            .get::<Inventory>()
            .unwrap()
            .amount(ResourceKind::Scrap);
        let h_ore_collected = app
            .world()
            .entity(harvester_ore)
            .get::<Inventory>()
            .unwrap()
            .amount(ResourceKind::Ore);
        let m_ore_collected = app
            .world()
            .entity(miner_ore)
            .get::<Inventory>()
            .unwrap()
            .amount(ResourceKind::Ore);
        assert!(
            h_scrap_collected > 8.0,
            "Harvester should harvest scrap efficiently (got {h_scrap_collected:.2})"
        );
        assert!(
            h_ore_collected > 1.0 && m_ore_collected > h_ore_collected * 2.0,
            "Harvester should mine ore much less efficiently than Miner (harvester={h_ore_collected:.2}, miner={m_ore_collected:.2})"
        );

        // Despawn the gatherers before measuring exact RecyclingPlant conversion counts
        app.world_mut().entity_mut(harvester_scrap).despawn();
        app.world_mut().entity_mut(harvester_ore).despawn();
        app.world_mut().entity_mut(miner_ore).despawn();

        // 2. Test RecyclingPlant probabilistic conversion: 100% ScrapMetal, 25% BatteryPack per scrap
        let mut total_scrap_metal = 0.0_f32;
        let mut total_battery_packs = 0.0_f32;
        for _batch in 0..8 {
            // Feed 40 scrap each batch, drain outputs after processing (320 total scrap => 320 scrap metal, ~80 packs)
            {
                let mut inv = app.world_mut().entity_mut(rp);
                let mut inv = inv.get_mut::<Inventory>().unwrap();
                inv.take(ResourceKind::Scrap, 999.0);
                inv.take(ResourceKind::ScrapMetal, 999.0);
                inv.take(ResourceKind::BatteryPack, 999.0);
                inv.add_unfiltered(ResourceKind::Scrap, 40.0);
            }
            for _ in 0..110 {
                app.update();
            }
            let inv = app.world().entity(rp).get::<Inventory>().unwrap();
            assert!(
                inv.amount(ResourceKind::Scrap) < 0.01,
                "RecyclingPlant should consume all 40 scrap"
            );
            total_scrap_metal += inv.amount(ResourceKind::ScrapMetal);
            total_battery_packs += inv.amount(ResourceKind::BatteryPack);
        }
        assert!(
            (total_scrap_metal - 320.0).abs() < 0.1,
            "RecyclingPlant should yield 100% ScrapMetal per scrap (expected 320, got {total_scrap_metal:.1})"
        );
        let expected_packs = 320.0 * cfg.buildings.recycling_plant.battery_pack_chance;
        let std_dev = (expected_packs * (1.0 - cfg.buildings.recycling_plant.battery_pack_chance)).sqrt().max(2.0);
        let lo = (expected_packs - 5.0 * std_dev).max(1.0);
        let hi = expected_packs + 5.0 * std_dev;
        assert!(
            total_battery_packs >= lo && total_battery_packs <= hi,
            "RecyclingPlant should yield ~{:.0}% BatteryPacks per scrap over 320 trials (expected ~{expected_packs:.1}, got {total_battery_packs:.1})",
            cfg.buildings.recycling_plant.battery_pack_chance * 100.0
        );

        // 3. Test Smelter converting ScrapMetal -> Metal
        {
            let mut sm_e = app.world_mut().entity_mut(smelter);
            let mut inv = sm_e.get_mut::<Inventory>().unwrap();
            inv.take(ResourceKind::Ore, 999.0);
            inv.take(ResourceKind::ScrapMetal, 999.0);
            inv.take(ResourceKind::Metal, 999.0);
            inv.add_unfiltered(ResourceKind::ScrapMetal, 30.0);
        }
        for _ in 0..80 {
            app.update();
        }
        let sm_metal = app
            .world()
            .entity(smelter)
            .get::<Inventory>()
            .unwrap()
            .amount(ResourceKind::Metal);
        assert!(
            sm_metal >= 29.9,
            "Smelter should smelt 30 ScrapMetal into 30 Metal (got {sm_metal:.1})"
        );

        // 4. Test LightCombat requires 1 BatteryPack + Metal in Factory
        {
            let mut fe = app.world_mut().entity_mut(fac);
            let mut fs = fe.get_mut::<FactoryState>().unwrap();
            fs.selected = Some(FactoryRecipe::Drone(DroneKind::LightCombat));
            fs.active = Some(FactoryRecipe::Drone(DroneKind::LightCombat));
            fs.switch_timer = 0.0;
            fs.progress = 0.0;
            let mut inv = fe.get_mut::<Inventory>().unwrap();
            inv.take(ResourceKind::Metal, 999.0);
            inv.take(ResourceKind::BatteryPack, 999.0);
            inv.add_unfiltered(ResourceKind::Metal, 100.0);
        }
        let lights_before = app
            .world_mut()
            .query::<(&Faction, &Drone)>()
            .iter(app.world())
            .filter(|(f, d)| **f == Faction::Blue && d.kind == DroneKind::LightCombat)
            .count();
        for _ in 0..60 {
            app.update();
        }
        let lights_without_battery = app
            .world_mut()
            .query::<(&Faction, &Drone)>()
            .iter(app.world())
            .filter(|(f, d)| **f == Faction::Blue && d.kind == DroneKind::LightCombat)
            .count();
        assert_eq!(
            lights_without_battery, lights_before,
            "Factory must NOT build LightCombat without Battery Packs"
        );

        // Now deliver exactly 1 BatteryPack and verify 1 LightCombat drone spawns
        app.world_mut()
            .entity_mut(fac)
            .get_mut::<Inventory>()
            .unwrap()
            .add_unfiltered(ResourceKind::BatteryPack, 1.0);
        for _ in 0..60 {
            app.update();
        }
        let lights_after_battery = app
            .world_mut()
            .query::<(&Faction, &Drone)>()
            .iter(app.world())
            .filter(|(f, d)| **f == Faction::Blue && d.kind == DroneKind::LightCombat)
            .count();
        assert_eq!(
            lights_after_battery,
            lights_before + 1,
            "Factory should build exactly 1 LightCombat drone when supplied with 1 Battery Pack"
        );
        let remaining_packs = app
            .world()
            .entity(fac)
            .get::<Inventory>()
            .unwrap()
            .amount(ResourceKind::BatteryPack);
        assert!(
            remaining_packs < 0.01,
            "Building 1 LightCombat drone should consume 1 Battery Pack (remaining={remaining_packs:.2})"
        );

        // Keep scrap_heap variable referenced to verify it drained
        assert!(
            app.world().entity(scrap_heap).get::<ScrapHeap>().unwrap().remaining < 1000.0
        );
    }

    #[test]
    fn fractional_hub_metal_deficit_does_not_freeze_transports_at_warehouse() {
        use crate::types::{FactoryRecipe, FactoryState, Inventory, ResourceKind};

        let mut app = build_headless_app();
        app.set_error_handler(bevy::ecs::error::panic);
        // Use 60fps-like frame time (16ms -> xfer_budget = 0.4) to exercise streamed transfer edges
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(16),
        ));
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let assets = app.world().resource::<VisualAssets>().clone();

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
            crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::PowerPlant,
                hub_pos + Vec2::new(-80.0, -120.0),
            );
            let wh = crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::Warehouse,
                wh_pos,
            );
            let af = crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::Factory,
                hub_pos + Vec2::new(-220.0, -160.0),
            );
            let df = crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::Factory,
                hub_pos + Vec2::new(60.0, -240.0),
            );
            crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Transport,
                wh_pos + Vec2::new(56.0, 0.0),
            );
            crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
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
        let drone_supplied =
            lights_built > 0 || (drone_fac_metal > 0.0 && drone_fac_bat >= 1.0);
        assert!(
            drone_supplied,
            "Drone Factory should receive Metal and Battery Packs from Warehouse (metal={drone_fac_metal:.1}, bat={drone_fac_bat:.1}, lights={lights_built})",
        );
    }

    #[test]
    fn light_combat_uses_battery_packs_not_electric_recharging() {
        use crate::types::{Inventory, Power, ResourceKind};

        let mut app = build_headless_app();
        app.set_error_handler(bevy::ecs::error::panic);
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ));
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let assets = app.world().resource::<VisualAssets>().clone();
        let base = Vec2::new(-1600.0, -900.0);

        let (_rc, light) = {
            let mut commands = app.world_mut().commands();
            crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::PowerPlant,
                base + Vec2::new(0.0, 120.0),
            );
            let rc = crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::RechargeStation,
                base,
            );
            crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Recharge,
                base + Vec2::new(-60.0, 0.0),
            );
            let lc = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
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
            crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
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
    fn supply_drone_carries_and_delivers_battery_packs_from_supply_cache() {
        use crate::types::{CombatUnit, Inventory, Power, ResourceKind};

        let mut app = build_headless_app();
        app.set_error_handler(bevy::ecs::error::panic);
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ));
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let assets = app.world().resource::<VisualAssets>().clone();
        let base = Vec2::new(-1800.0, 1400.0);

        let (cache, supply, light) = {
            let mut commands = app.world_mut().commands();
            let sc = crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::SupplyCache,
                base,
            );
            let sd = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                DroneKind::Supply,
                base + Vec2::new(40.0, 0.0),
            );
            let lc = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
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
    fn grid_matched_building_footprints_snap_scale_and_allow_flush_placement() {
        let mut app = build_headless_app();
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let assets = app.world().resource::<VisualAssets>().clone();
        let g = cfg.map.build_grid_size;

        // Every building's snapped edges align cleanly with multiples of build_grid_size
        for &kind in &BuildingKind::ALL {
            if kind == BuildingKind::Trench {
                continue;
            }
            let pos = crate::map::snap_building_to_grid(Vec2::new(17.3, -63.9), kind, &cfg);
            let half = kind.half_extents(&cfg);
            let min_edge = pos - half;
            let max_edge = pos + half;
            assert!(
                (min_edge.x / g - (min_edge.x / g).round()).abs() < 0.001
                    && (min_edge.y / g - (min_edge.y / g).round()).abs() < 0.001,
                "{kind:?} min edge {:?} should lie on exact grid line (g={g})",
                min_edge
            );
            assert!(
                (max_edge.x / g - (max_edge.x / g).round()).abs() < 0.001
                    && (max_edge.y / g - (max_edge.y / g).round()).abs() < 0.001,
                "{kind:?} max edge {:?} should lie on exact grid line (g={g})",
                max_edge
            );
        }

        // SupplyCache (1x1) is strictly smaller than Warehouse (2x2), and Factory (3x2) is larger still
        let sc_half = BuildingKind::SupplyCache.half_extents(&cfg);
        let wh_half = BuildingKind::Warehouse.half_extents(&cfg);
        let fa_half = BuildingKind::Factory.half_extents(&cfg);
        assert!(sc_half.x < wh_half.x && sc_half.y < wh_half.y);
        assert!(fa_half.x > wh_half.x);

        // Two adjacent 2x2 Warehouses sharing a grid border do NOT overlap, while shifting by 1 cell DOES
        let w1 = crate::map::snap_building_to_grid(Vec2::new(0.0, 0.0), BuildingKind::Warehouse, &cfg);
        let w_adj = w1 + Vec2::new(wh_half.x * 2.0, 0.0);
        let w_overlap = w1 + Vec2::new(g, 0.0);
        assert!(!crate::map::overlaps_box_footprint(
            w_adj,
            wh_half,
            [],
            [(w1, wh_half)]
        ));
        assert!(crate::map::overlaps_box_footprint(
            w_overlap,
            wh_half,
            [],
            [(w1, wh_half)]
        ));

        // Spawned Factory transform scale matches its 3x2 grid footprint (minus 2px seam)
        let fac = {
            let mut commands = app.world_mut().commands();
            crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::Factory,
                Vec2::new(-200.0, 200.0),
            )
        };
        app.world_mut().flush();
        let scale = app.world().entity(fac).get::<Transform>().unwrap().scale;
        assert!((scale.x - (fa_half.x - 2.0)).abs() < 0.01);
        assert!((scale.y - (fa_half.y - 2.0)).abs() < 0.01);
    }

    #[test]
    fn transport_delivers_metal_to_queued_construction_site_and_constructor_builds_it() {
        use crate::types::{Building, ConstructionSite, Inventory, ResourceKind};

        let mut app = build_headless_app();
        app.set_error_handler(bevy::ecs::error::panic);
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(50),
        ));
        app.update();

        let cfg = app.world().resource::<GameConfig>().clone();
        let assets = app.world().resource::<VisualAssets>().clone();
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
            let wh = crate::map::spawn_completed_building(
                &mut commands,
                &cfg,
                &assets,
                Faction::Blue,
                BuildingKind::Warehouse,
                wh_pos,
            );
            let site = crate::map::spawn_construction_site(
                &mut commands,
                &cfg,
                &assets,
                &mut queue_counter,
                Faction::Blue,
                BuildingKind::SupplyCache,
                site_pos,
            );
            let transport = crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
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
            crate::map::spawn_drone(
                &mut commands,
                &cfg,
                &assets,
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
}
