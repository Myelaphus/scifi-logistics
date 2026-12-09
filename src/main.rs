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
        assert!(ore_count >= 2, "Expected starting ore deposits to spawn");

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

        // Advance simulation with deterministic fixed dt (0.1s per step * 2200 steps = 220s game time)
        for _ in 0..2200 {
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
            red_bldgs.get(&BuildingKind::Smelter).copied().unwrap_or(0) >= 1,
            "Red AI should build a Smelter: {:?}",
            red_bldgs
        );
        assert!(
            red_bldgs.get(&BuildingKind::DroneFactory).copied().unwrap_or(0) >= 1,
            "Red AI should build a DroneFactory: {:?}",
            red_bldgs
        );

        let mut red_drones = std::collections::HashMap::<DroneKind, usize>::new();
        for (f, d) in world.query::<(&Faction, &Drone)>().iter(world) {
            if *f == Faction::Red {
                *red_drones.entry(d.kind).or_insert(0) += 1;
            }
        }
        assert!(
            red_drones.get(&DroneKind::Miner).copied().unwrap_or(0) >= 1,
            "Red AI should build Miner(s): {:?}",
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
                Option<&crate::types::DroneFactoryState>,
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
}
