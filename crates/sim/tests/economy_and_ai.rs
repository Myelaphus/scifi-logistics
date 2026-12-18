mod common;

use bevy::prelude::*;
use sim::config::GameConfig;
use sim::types::{
    BuildQueueCounter, BuildingKind, Drone, DroneKind, Faction, HubMode, HubState, OreDeposit,
    SimSpeed,
};

#[test]
fn all_plugins_initialize_and_tick_without_ecs_conflicts() {
    let mut app = common::build_sim_app();
    // Ensure Blue auto-spawner is OFF so we specifically verify the Hub doesn't auto-build drones
    app.world_mut()
        .resource_mut::<GameConfig>()
        .enemy_ai
        .spawner
        .blue_spawner_enabled = false;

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
    let scrap_count = world.query::<&sim::types::ScrapHeap>().iter(world).count();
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
    // (players start with 1 generalist Worker Drone beside their Hub)
    let world = app.world_mut();
    let blue_non_hub: Vec<DroneKind> = world
        .query::<(&Faction, &Drone)>()
        .iter(world)
        .filter(|(f, d)| **f == Faction::Blue && d.kind != DroneKind::Hub)
        .map(|(_, d)| d.kind)
        .collect();
    assert_eq!(
        blue_non_hub,
        vec![DroneKind::Worker],
        "Blue starts with 1 Worker Drone and Hub should not auto-build additional drones unless queued"
    );
}

#[test]
#[ignore = "Enemy AI temporarily disabled while iterating on logistics"]
fn enemy_ai_bootstraps_economy_and_produces_light_combat_drones() {
    let mut app = common::build_sim_app();
    app.world_mut().resource_mut::<GameConfig>().enemy_ai.mode =
        sim::config::EnemyAiMode::FullEconomy;
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    // Advance simulation with deterministic fixed dt (0.1s per step * 1500 steps = 150s game time;
    // accounts for Red building WaterPump -> Pipes -> Wood-fueled PowerPlant -> PowerPoles -> Factory)
    for _ in 0..1500 {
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
        .query::<(&Faction, &sim::types::Building)>()
        .iter(app.world())
        .filter(|(f, b)| **f == Faction::Red && b.kind == BuildingKind::PowerPlant)
        .count();
    if lights_at_2m < 3 {
        let mut bldgs_info = Vec::new();
        for (f, b, inv, fs, ps) in app
            .world_mut()
            .query::<(
                &Faction,
                &sim::types::Building,
                &sim::types::Inventory,
                Option<&sim::types::FactoryState>,
                &sim::types::PowerStatus,
            )>()
            .iter(app.world())
        {
            if *f == Faction::Red {
                bldgs_info.push(format!(
                    "{:?}(m={:.0},sc={:.0},bp={:.0},eff={:.2},rec={:?})",
                    b.kind,
                    inv.amount(sim::types::ResourceKind::Metal),
                    inv.amount(sim::types::ResourceKind::Scrap),
                    inv.amount(sim::types::ResourceKind::BatteryPack),
                    ps.efficiency,
                    fs.and_then(|x| x.active)
                ));
            }
        }
        let mut sites_info = Vec::new();
        for (f, s) in app
            .world_mut()
            .query::<(&Faction, &sim::types::ConstructionSite)>()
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
            .query::<(&Faction, &HubState, &sim::types::Inventory)>()
            .iter(app.world())
        {
            if *f == Faction::Red {
                hub_m = inv.amount(sim::types::ResourceKind::Metal);
            }
        }
        panic!(
            "Red AI should produce at least 3 LightCombat drones by 2:00 (got {lights_at_2m}); hub_m={hub_m:.0}, bldgs={bldgs_info:?}, sites={sites_info:?}"
        );
    }
    assert!(
        pp_at_2m <= 2,
        "Red AI should not over-build duplicate PowerPlants by 2:30 (got {pp_at_2m})"
    );
    let red_pumps = app
        .world_mut()
        .query::<(&Faction, &sim::types::Building)>()
        .iter(app.world())
        .filter(|(f, b)| **f == Faction::Red && b.kind == BuildingKind::WaterPump)
        .count();
    let red_poles = app
        .world_mut()
        .query::<(&Faction, &sim::types::Building)>()
        .iter(app.world())
        .filter(|(f, b)| **f == Faction::Red && b.kind == BuildingKind::PowerPole)
        .count();
    assert!(
        red_pumps >= 1 && red_poles >= 1,
        "Red AI should build WaterPump ({red_pumps}) and PowerPole ({red_poles}) power infrastructure"
    );

    // Continue to 320s total game time (accounts for unpowered drone-staffed RecyclingPlant,
    // 0-starting-CopperWire recovery, WaterPump + Pipes + Wood + PowerPole + LightAmmo bootstrap)
    for _ in 0..2000 {
        app.update();
    }

    let world = app.world_mut();
    let red_hub_deployed = world
        .query::<(&Faction, &HubState)>()
        .iter(world)
        .any(|(f, hs)| *f == Faction::Red && hs.mode == HubMode::Building);
    assert!(
        red_hub_deployed,
        "Red AI should deploy its Hub into Building mode"
    );

    let mut red_bldgs = std::collections::HashMap::<BuildingKind, usize>::new();
    for (f, b) in world
        .query::<(&Faction, &sim::types::Building)>()
        .iter(world)
    {
        if *f == Faction::Red {
            *red_bldgs.entry(b.kind).or_insert(0) += 1;
        }
    }
    assert!(
        red_bldgs
            .get(&BuildingKind::PowerPlant)
            .copied()
            .unwrap_or(0)
            >= 1,
        "Red AI should build a PowerPlant: {:?}",
        red_bldgs
    );
    assert!(
        red_bldgs
            .get(&BuildingKind::RecyclingPlant)
            .copied()
            .unwrap_or(0)
            >= 1,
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
        red_drones.get(&DroneKind::Worker).copied().unwrap_or(0) >= 2,
        "Red AI should build generalist Worker Drone(s) from its Hub: {:?}",
        red_drones
    );
    let mut df_diag = Vec::new();
    for (f, b, ps, inv, df) in world
        .query::<(
            &Faction,
            &sim::types::Building,
            &sim::types::PowerStatus,
            &sim::types::Inventory,
            Option<&sim::types::FactoryState>,
        )>()
        .iter(world)
    {
        if *f == Faction::Red {
            df_diag.push(format!(
                "{:?}(eff={:.2},ore={:.0},met={:.0},tot={:.0}/{:.0},df={:?})",
                b.kind,
                ps.efficiency,
                inv.amount(sim::types::ResourceKind::Ore),
                inv.amount(sim::types::ResourceKind::Metal),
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
            &sim::types::Power,
            &sim::types::Inventory,
            &sim::types::WorkerTask,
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
        red_drones
            .get(&DroneKind::LightCombat)
            .copied()
            .unwrap_or(0)
            >= 4,
        "Red AI should produce multiple LightCombat drones: {:?}\nBuildings: {:#?}\nWorkers: {:#?}",
        red_drones,
        df_diag,
        t_diag
    );
    let deployed_red_lights = world
        .query::<(&Faction, &Drone, &sim::types::CombatUnit)>()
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
        .query::<(&Faction, &sim::types::Building, &sim::types::PowerStatus)>()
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
fn unified_factory_retool_penalties_armor_plates_and_red_arc_default() {
    use sim::types::{FactoryRecipe, FactoryState, Inventory, ResourceKind};

    let mut app = common::build_sim_app();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(200),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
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

    // 3. Spawn a powered Factory + supplied PowerPlant/PowerPole grid and test Metals -> ArmorPlate + HeavyCombat plate requirement
    common::clear_procedural_terrain_near(&mut app, Vec2::new(40.0, 500.0), 450.0);
    common::spawn_supplied_power_grid(
        &mut app,
        Faction::Blue,
        Vec2::new(-80.0, 500.0),
        &[Vec2::new(20.0, 580.0)],
    );
    let fac = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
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
    let timer_after_cross = app
        .world()
        .entity(fac)
        .get::<FactoryState>()
        .unwrap()
        .switch_timer;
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

    // Supply Armor Plates + Diesel -> Heavy Combat drone builds and consumes Metal, Armor Plates, and Diesel
    {
        let mut em = app.world_mut().entity_mut(fac);
        em.get_mut::<Inventory>().unwrap().add_unfiltered(
            ResourceKind::ArmorPlate,
            cfg.drones.heavy_combat.armor_plate_cost,
        );
        let mut fs = em.get_mut::<sim::types::FluidStorage>().unwrap();
        fs.filter = Some(sim::types::FluidKind::Diesel);
        fs.add(
            sim::types::FluidKind::Diesel,
            cfg.drones.heavy_combat.diesel_cost,
        );
    }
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
        "Heavy Combat drone should build once Metal + Armor Plates + Diesel are supplied"
    );
}

#[test]
fn destroyed_and_finished_construction_site_does_not_double_despawn() {
    let mut app = common::build_sim_app();
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.set_error_handler(bevy::ecs::error::panic);
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let pos = Vec2::new(-400.0, 300.0);
    let mut counter = BuildQueueCounter::default();
    let site = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_construction_site(
            &mut commands,
            &cfg,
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
        let mut cs = e.get_mut::<sim::types::ConstructionSite>().unwrap();
        cs.work_done = cs.work_required;
        cs.metal_delivered = cs.metal_required;
        e.get_mut::<sim::types::Health>().unwrap().current = 0.0;
    }

    let smelters_before = {
        let mut q = app.world_mut().query::<&sim::types::Building>();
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
        let mut q = app.world_mut().query::<&sim::types::Building>();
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
    use std::collections::{HashMap, HashSet, VecDeque};

    let mut app = common::build_sim_app();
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

    let mut scrap_patches: HashMap<u32, Vec<(Vec2, f32)>> = HashMap::new();
    let mut all_cells: HashSet<(i32, i32)> = HashSet::new();
    for (tf, s) in app
        .world_mut()
        .query::<(&Transform, &sim::types::ScrapHeap)>()
        .iter(app.world())
    {
        let p = tf.translation.truncate();
        let cell = sim::map::world_to_build_grid(p, &cfg);
        assert!(
            all_cells.insert(cell),
            "Scrap tile cell {cell:?} must not overlap any other resource tile"
        );
        scrap_patches
            .entry(s.patch_id)
            .or_default()
            .push((p, s.max_scrap));
    }

    let mut ore_patches: HashMap<u32, Vec<(Vec2, f32)>> = HashMap::new();
    let mut ore_positions: Vec<Vec2> = Vec::new();
    for (tf, o) in app
        .world_mut()
        .query::<(&Transform, &OreDeposit)>()
        .iter(app.world())
    {
        let p = tf.translation.truncate();
        let cell = sim::map::world_to_build_grid(p, &cfg);
        assert!(
            all_cells.insert(cell),
            "Ore tile cell {cell:?} must not overlap any other resource tile"
        );
        ore_positions.push(p);
        ore_patches
            .entry(o.patch_id)
            .or_default()
            .push((p, o.max_ore));
    }

    // Helper: verify all tiles in a patch form a single 4-connected cluster on the build grid
    let assert_contiguous = |tiles: &[(Vec2, f32)], label: &str| {
        let cells: HashSet<(i32, i32)> = tiles
            .iter()
            .map(|&(p, _)| sim::map::world_to_build_grid(p, &cfg))
            .collect();
        let start = *cells.iter().next().unwrap();
        let mut visited = HashSet::from([start]);
        let mut q = VecDeque::from([start]);
        while let Some((cx, cy)) = q.pop_front() {
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = (cx + dx, cy + dy);
                if cells.contains(&nb) && visited.insert(nb) {
                    q.push_back(nb);
                }
            }
        }
        assert_eq!(
            visited.len(),
            cells.len(),
            "{label} patch tiles must be 4-connected on the build grid (visited {}/{})",
            visited.len(),
            cells.len()
        );
    };

    // Each Hub has a guaranteed multi-tile starting Scrap patch nearby
    for (faction, hpos) in &hubs {
        let near_patch = scrap_patches.values().find(|tiles| {
            tiles.iter().any(|&(sp, amt)| {
                let d = hpos.distance(sp);
                d >= cfg.map.starting_scrap_min_dist - 1.0
                    && d <= cfg.map.starting_scrap_max_dist + 1.0
                    && (amt - cfg.map.starting_scrap_amount).abs() < 0.1
            })
        });
        let tiles = near_patch.unwrap_or_else(|| {
            panic!("{faction:?} Hub should have a starting multi-tile Scrap patch nearby")
        });
        assert!(
            tiles.len() >= cfg.map.starting_scrap_tiles_min
                && tiles.len() <= cfg.map.starting_scrap_tiles_max,
            "{faction:?} starting scrap patch tile count {} outside {}..={}",
            tiles.len(),
            cfg.map.starting_scrap_tiles_min,
            cfg.map.starting_scrap_tiles_max
        );
        assert!(
            tiles
                .iter()
                .all(|&(_, amt)| (amt - cfg.map.starting_scrap_amount).abs() < 0.1),
            "Every tile in starting scrap patch should have its own starting_scrap_amount pool"
        );
        assert_contiguous(tiles, "Starting scrap");

        // Ore deposits do NOT spawn right inside the starting Hub radius (<250)
        let near_ore = ore_positions.iter().any(|op| hpos.distance(*op) < 250.0);
        assert!(
            !near_ore,
            "{faction:?} Hub should start next to a Scrap patch rather than an Ore patch"
        );
    }

    // Extra scrap patches and ore deposit patches are also contiguous multi-tile clusters
    assert!(
        scrap_patches.len() > 2,
        "Expected extra random scrap patches beyond the 2 starting patches (got {})",
        scrap_patches.len()
    );
    assert!(
        ore_patches.len() >= 4,
        "Expected random ore deposit patches scattered across the map (got {})",
        ore_patches.len()
    );
    for tiles in ore_patches.values() {
        assert!(
            tiles.len() >= cfg.map.extra_ore_tiles_min
                && tiles.len() <= cfg.map.extra_ore_tiles_max,
            "Ore patch tile count {} outside {}..={}",
            tiles.len(),
            cfg.map.extra_ore_tiles_min,
            cfg.map.extra_ore_tiles_max
        );
        assert!(
            tiles
                .iter()
                .all(|&(_, amt)| (amt - cfg.map.extra_ore_amount).abs() < 0.1)
        );
        assert_contiguous(tiles, "Ore deposit");
    }
}

#[test]
fn scrap_economy_harvester_recycling_smelter_and_light_combat_battery_requirement() {
    use sim::types::{FactoryRecipe, FactoryState, Inventory, ResourceKind, ScrapHeap};

    let mut app = common::build_sim_app();
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-1800.0, 1200.0);
    common::clear_procedural_terrain_near(&mut app, base, 550.0);
    common::spawn_supplied_power_grid(
        &mut app,
        Faction::Blue,
        base + Vec2::new(40.0, 160.0),
        &[base + Vec2::new(40.0, 80.0)],
    );
    app.update();

    // 1. Test Harvester harvesting Scrap vs mining Ore (slower than Miner)
    let (scrap_heap, ore_node, harvester_scrap, harvester_ore, miner_ore, rp, smelter, fac) = {
        let mut commands = app.world_mut().commands();
        let sh =
            sim::map::spawn_scrap_heap(&mut commands, &cfg, base + Vec2::new(-220.0, 0.0), 1000.0);
        let on =
            sim::map::spawn_ore_deposit(&mut commands, &cfg, base + Vec2::new(220.0, 0.0), 1000.0);
        let hs = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Harvester,
            base + Vec2::new(-200.0, 0.0),
        );
        let ho = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Harvester,
            base + Vec2::new(200.0, 0.0),
        );
        let mo = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Miner,
            base + Vec2::new(240.0, 0.0),
        );
        let rp = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::RecyclingPlant,
            base + Vec2::new(-80.0, 0.0),
        );
        let sm = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Smelter,
            base + Vec2::new(40.0, 0.0),
        );
        let fa = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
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
        .insert(sim::types::MinerAssignment {
            ore_deposit: scrap_heap,
        });
    app.world_mut()
        .entity_mut(harvester_ore)
        .insert(sim::types::MinerAssignment {
            ore_deposit: ore_node,
        });
    app.world_mut()
        .entity_mut(miner_ore)
        .insert(sim::types::MinerAssignment {
            ore_deposit: ore_node,
        });

    // Reveal area for Blue fog
    app.world_mut()
        .resource_mut::<sim::fog::FogOfWar>()
        .debug_reveal_all = true;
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

    // Despawn all non-Hub Blue gatherers/workers before measuring exact RecyclingPlant conversion counts,
    // then station 2 manually assigned Harvesters on the plant's sorting tiles (1.8x sorting speed).
    let blue_non_hub: Vec<Entity> = app
        .world_mut()
        .query::<(Entity, &Faction, &Drone)>()
        .iter(app.world())
        .filter(|(_, f, d)| **f == Faction::Blue && d.kind != DroneKind::Hub)
        .map(|(e, _, _)| e)
        .collect();
    for e in blue_non_hub {
        app.world_mut().entity_mut(e).despawn();
    }
    let rp_slots = BuildingKind::recycling_work_slots(base + Vec2::new(-80.0, 0.0), &cfg);
    let sorters: Vec<Entity> = {
        let mut commands = app.world_mut().commands();
        (0..2)
            .map(|i| {
                let h = sim::map::spawn_drone(
                    &mut commands,
                    &cfg,
                    Faction::Blue,
                    DroneKind::Harvester,
                    rp_slots[i],
                );
                commands
                    .entity(h)
                    .insert(sim::types::RecyclingAssignment { plant: rp });
                h
            })
            .collect()
    };
    app.world_mut().flush();

    // 2. Test RecyclingPlant probabilistic conversion: 100% Metal directly, BatteryPack, LightAmmo, CopperWire per scrap
    let mut total_metal = 0.0_f32;
    let mut total_battery_packs = 0.0_f32;
    let mut total_light_ammo = 0.0_f32;
    for _batch in 0..8 {
        // Feed 40 scrap each batch, drain outputs after processing (320 total scrap)
        {
            let mut inv = app.world_mut().entity_mut(rp);
            let mut inv = inv.get_mut::<Inventory>().unwrap();
            inv.take(ResourceKind::Scrap, 999.0);
            inv.take(ResourceKind::Metal, 999.0);
            inv.take(ResourceKind::BatteryPack, 999.0);
            inv.take(ResourceKind::LightAmmo, 999.0);
            inv.take(ResourceKind::CopperWire, 999.0);
            inv.take(ResourceKind::Lead, 999.0);
            inv.add_unfiltered(ResourceKind::Scrap, 40.0);
        }
        for &s in &sorters {
            app.world_mut()
                .entity_mut(s)
                .get_mut::<sim::types::Power>()
                .unwrap()
                .current = cfg.drones.harvester.max_power;
        }
        for _ in 0..110 {
            app.update();
        }
        let inv = app.world().entity(rp).get::<Inventory>().unwrap();
        assert!(
            inv.amount(ResourceKind::Scrap) < 0.01,
            "RecyclingPlant should consume all 40 scrap"
        );
        total_metal += inv.amount(ResourceKind::Metal);
        total_battery_packs += inv.amount(ResourceKind::BatteryPack);
        total_light_ammo += inv.amount(ResourceKind::LightAmmo);
    }
    for s in sorters {
        app.world_mut().entity_mut(s).despawn();
    }
    assert!(
        (total_metal - 320.0).abs() < 0.1,
        "RecyclingPlant should yield 100% Metal directly per scrap (expected 320, got {total_metal:.1})"
    );
    let expected_packs = 320.0 * cfg.buildings.recycling_plant.battery_pack_chance;
    let std_dev = (expected_packs * (1.0 - cfg.buildings.recycling_plant.battery_pack_chance))
        .sqrt()
        .max(2.0);
    let lo = (expected_packs - 5.0 * std_dev).max(1.0);
    let hi = expected_packs + 5.0 * std_dev;
    assert!(
        total_battery_packs >= lo && total_battery_packs <= hi,
        "RecyclingPlant should yield ~{:.0}% BatteryPacks per scrap over 320 trials (expected ~{expected_packs:.1}, got {total_battery_packs:.1})",
        cfg.buildings.recycling_plant.battery_pack_chance * 100.0
    );
    let expected_ammo = 320.0 * cfg.buildings.recycling_plant.light_ammo_chance;
    let ammo_std = (expected_ammo * (1.0 - cfg.buildings.recycling_plant.light_ammo_chance))
        .sqrt()
        .max(2.0);
    assert!(
        total_light_ammo >= (expected_ammo - 5.0 * ammo_std).max(1.0)
            && total_light_ammo <= expected_ammo + 5.0 * ammo_std,
        "RecyclingPlant should yield ~{:.0}% LightAmmo per scrap over 320 trials (expected ~{expected_ammo:.1}, got {total_light_ammo:.1})",
        cfg.buildings.recycling_plant.light_ammo_chance * 100.0
    );

    // 3. Test Smelter converting Ore -> Metal (still used for Ore)
    {
        let mut sm_e = app.world_mut().entity_mut(smelter);
        let mut inv = sm_e.get_mut::<Inventory>().unwrap();
        inv.take(ResourceKind::Ore, 999.0);
        inv.take(ResourceKind::Metal, 999.0);
        inv.add_unfiltered(ResourceKind::Ore, 30.0);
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
        "Smelter should smelt 30 Ore into 30 Metal (got {sm_metal:.1})"
    );

    // 4. Test LightCombat requires 1 BatteryPack + Metal in Factory (and carries Power, not Fuel)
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
        .query::<(&Faction, &Drone, &sim::types::Power)>()
        .iter(app.world())
        .filter(|(f, d, _)| **f == Faction::Blue && d.kind == DroneKind::LightCombat)
        .count();
    assert_eq!(
        lights_after_battery,
        lights_before + 1,
        "Factory should build exactly 1 LightCombat drone with Power component when supplied with 1 Battery Pack"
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
        app.world()
            .entity(scrap_heap)
            .get::<ScrapHeap>()
            .unwrap()
            .remaining
            < 1000.0
    );
}

#[test]
#[ignore = "Enemy AI temporarily disabled while iterating on logistics"]
fn enemy_ai_specializes_buildings_and_scales_without_caps() {
    use sim::types::{Building, Inventory, ResourceKind};

    let mut app = common::build_sim_app();
    app.world_mut().resource_mut::<GameConfig>().enemy_ai.mode =
        sim::config::EnemyAiMode::FullEconomy;
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    // Run 20 minutes of simulated game time (12000 steps @ 0.1s; accounts for 0-starting-CopperWire
    // drone-staffed RecyclingPlant bootstrap, WaterPump/Pipe/PowerPole/Wood & 0-LightAmmo startup)
    for _ in 0..12000 {
        app.update();
    }

    let world = app.world_mut();

    // 1. Red Warehouses exclude raw Ore/Scrap/ScrapMetal so storage never clogs
    let mut red_warehouses = 0usize;
    let mut red_depots = 0usize;
    let mut red_factories = 0usize;
    for (f, b, inv) in world
        .query::<(&Faction, &Building, &Inventory)>()
        .iter(world)
    {
        if *f != Faction::Red {
            continue;
        }
        match b.kind {
            BuildingKind::Warehouse => {
                red_warehouses += 1;
                assert!(
                    !inv.accepts(ResourceKind::Ore) && !inv.accepts(ResourceKind::Scrap),
                    "Red Warehouses must exclude raw Ore/Scrap"
                );
            }
            BuildingKind::AmmoDepot => {
                red_depots += 1;
                let accepted_ammo = ResourceKind::AMMO_TYPES
                    .iter()
                    .filter(|&&ak| inv.accepts(ak))
                    .count();
                assert_eq!(
                    accepted_ammo, 1,
                    "Each Red AmmoDepot should be specialized to exactly 1 ammo type (got {accepted_ammo})"
                );
            }
            BuildingKind::Factory => {
                red_factories += 1;
            }
            _ => {}
        }
    }

    let red_lights = world
        .query::<(&Faction, &Drone)>()
        .iter(world)
        .filter(|(f, d)| **f == Faction::Red && d.kind == DroneKind::LightCombat)
        .count();
    let red_workers = world
        .query::<(&Faction, &Drone)>()
        .iter(world)
        .filter(|(f, d)| **f == Faction::Red && d.kind.is_worker_class())
        .count();

    assert!(
        red_warehouses >= 2,
        "Red AI should build specialized Metal + Components Warehouses (got {red_warehouses})"
    );
    assert!(
        red_depots >= 2,
        "Red AI should build dedicated AmmoDepots per ammo type (got {red_depots})"
    );
    assert!(
        red_factories > 4,
        "Red AI should scale past the old 4-Factory cap (got {red_factories})"
    );
    assert!(
        red_workers > 6,
        "Red AI should scale its worker fleet past the old 6-unit cap (got {red_workers})"
    );
    assert!(
        red_lights >= 20,
        "Red AI should sustain strong LightCombat production without deadlocking (got {red_lights}); warehouses={:?}; recyclers={:?}; sites={:?}; factories: {:?}",
        world
            .query::<(&Faction, &Building, &Inventory)>()
            .iter(world)
            .filter(|(f, b, _)| **f == Faction::Red && b.kind == BuildingKind::Warehouse)
            .map(|(_, _, inv)| format!(
                "tot={:.0}/{:.0}(met={:.0},bat={:.0},wire={:.0},ap={:.0})",
                inv.total(),
                inv.capacity,
                inv.amount(ResourceKind::Metal),
                inv.amount(ResourceKind::BatteryPack),
                inv.amount(ResourceKind::CopperWire),
                inv.amount(ResourceKind::ArmorPlate)
            ))
            .collect::<Vec<_>>(),
        world
            .query::<(&Faction, &Building, &Inventory)>()
            .iter(world)
            .filter(|(f, b, _)| **f == Faction::Red && b.kind == BuildingKind::RecyclingPlant)
            .map(|(_, _, inv)| format!(
                "sc={:.0},m={:.0},bat={:.0},wire={:.0},la={:.0}",
                inv.amount(ResourceKind::Scrap),
                inv.amount(ResourceKind::Metal),
                inv.amount(ResourceKind::BatteryPack),
                inv.amount(ResourceKind::CopperWire),
                inv.amount(ResourceKind::LightAmmo)
            ))
            .collect::<Vec<_>>(),
        world
            .query::<(&Faction, &sim::types::ConstructionSite)>()
            .iter(world)
            .filter(|(f, _)| **f == Faction::Red)
            .map(|(_, s)| format!(
                "#{}:{:?}(m={:.0}/{:.0},w={:.0}/{:.0},wk={:.1}/{:.1})",
                s.queue_order,
                s.kind,
                s.metal_delivered,
                s.metal_required,
                s.copper_wire_delivered,
                s.copper_wire_required,
                s.work_done,
                s.work_required
            ))
            .collect::<Vec<_>>(),
        world
            .query::<(
                &Faction,
                &Building,
                &sim::types::PowerStatus,
                &Inventory,
                Option<&sim::types::FactoryState>,
                Option<&sim::types::ProductionPaused>,
            )>()
            .iter(world)
            .filter(|(f, b, _, _, _, _)| **f == Faction::Red && b.kind == BuildingKind::Factory)
            .map(|(_, _, ps, inv, fs, pp)| format!(
                "eff={:.2} met={:.0} bat={:.0} paused={:?} sel={:?} prog={:.1}",
                ps.efficiency,
                inv.amount(ResourceKind::Metal),
                inv.amount(ResourceKind::BatteryPack),
                pp.map(|p| p.0),
                fs.and_then(|s| s.selected),
                fs.map(|s| s.progress).unwrap_or(0.0),
            ))
            .collect::<Vec<_>>()
    );
}

#[test]
fn procedural_forest_patches_spawn_large_clusters_and_workers_and_harvesters_gather_wood() {
    use sim::map::{
        spawn_completed_building, spawn_drone, spawn_forest_tile, spawn_forest_tile_in_patch,
    };
    use sim::types::{
        ForestTile, Inventory, MinerAssignment, OreDeposit, ResourceKind, ScrapHeap, WorkerFocus,
    };
    use std::collections::HashMap;

    let mut app = common::build_sim_app();
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();

    // 1. Verify procedural map generation spawns large multi-tile forest patches
    let mut patch_sizes: HashMap<u32, usize> = HashMap::new();
    let mut forest_positions: Vec<Vec2> = Vec::new();
    for (tf, f) in app
        .world_mut()
        .query::<(&Transform, &ForestTile)>()
        .iter(app.world())
    {
        assert!(
            f.patch_id > 0,
            "Generated forest tiles should have patch_id > 0"
        );
        assert!(
            (f.remaining - cfg.map.forest_tile_wood).abs() < 0.01,
            "Each generated forest tile should start with configured wood pool"
        );
        *patch_sizes.entry(f.patch_id).or_insert(0) += 1;
        forest_positions.push(tf.translation.truncate());
    }
    assert!(
        patch_sizes.len() >= cfg.map.forest_patches,
        "Expected at least {} procedural forest patches, got {}",
        cfg.map.forest_patches,
        patch_sizes.len()
    );
    let max_patch_size = patch_sizes.values().copied().max().unwrap_or(0);
    assert!(
        max_patch_size >= cfg.map.forest_tiles_min,
        "Forest patches should be much larger than scrap/ore patches (max={max_patch_size}, min_cfg={})",
        cfg.map.forest_tiles_min
    );

    // Ensure no forest tile overlaps any OreDeposit or ScrapHeap
    let mut other_nodes: Vec<Vec2> = app
        .world_mut()
        .query::<(&Transform, &OreDeposit)>()
        .iter(app.world())
        .map(|(tf, _)| tf.translation.truncate())
        .collect();
    other_nodes.extend(
        app.world_mut()
            .query::<(&Transform, &ScrapHeap)>()
            .iter(app.world())
            .map(|(tf, _)| tf.translation.truncate()),
    );
    for fp in &forest_positions {
        for on in &other_nodes {
            assert!(
                fp.distance(*on) >= cfg.map.build_grid_size * 0.9,
                "Forest tile at {fp:?} should not overlap Ore/Scrap node at {on:?}"
            );
        }
    }

    // 2. Test Worker & Harvester gathering Wood into a Wood-whitelisted Warehouse,
    //    Harvester outpacing Worker, and Harvester auto-advancing across tiles in a Forest patch
    //    while depleted ForestTile despawns cleanly.
    let existing_blue: Vec<Entity> = app
        .world_mut()
        .query::<(Entity, &Faction, &Drone)>()
        .iter(app.world())
        .filter(|(_, f, d)| **f == Faction::Blue && d.kind != DroneKind::Hub)
        .map(|(e, _, _)| e)
        .collect();
    for e in existing_blue {
        app.world_mut().entity_mut(e).despawn();
    }
    app.world_mut()
        .resource_mut::<sim::fog::FogOfWar>()
        .debug_reveal_all = true;

    let base = Vec2::new(-1600.0, 1400.0);
    common::clear_procedural_terrain_near(&mut app, base, 500.0);
    app.update();
    let (wh, worker, harvester, f_worker, f_harv1, f_harv2) = {
        let mut commands = app.world_mut().commands();
        let wh = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            base,
        );
        let f_worker = spawn_forest_tile(&mut commands, &cfg, base + Vec2::new(100.0, 0.0), 400.0);
        let f_harv1 = spawn_forest_tile_in_patch(
            &mut commands,
            &cfg,
            base + Vec2::new(-100.0, 0.0),
            12.0,
            999,
        );
        let f_harv2 = spawn_forest_tile_in_patch(
            &mut commands,
            &cfg,
            base + Vec2::new(-140.0, 0.0),
            400.0,
            999,
        );
        let worker = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            base + Vec2::new(80.0, 0.0),
        );
        commands.entity(worker).insert(WorkerFocus {
            harvest: true,
            transport: false,
            construction: false,
        });
        let harvester = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Harvester,
            base + Vec2::new(-90.0, 0.0),
        );
        commands.entity(harvester).insert(MinerAssignment {
            ore_deposit: f_harv1,
        });
        (wh, worker, harvester, f_worker, f_harv1, f_harv2)
    };
    app.world_mut().flush();

    // Whitelist Warehouse strictly to Wood so Worker picks Wood autonomously
    app.world_mut()
        .get_mut::<Inventory>(wh)
        .unwrap()
        .set_allowed_slice(&[ResourceKind::Wood]);
    // Set worker directly to harvest f_worker to avoid picking a distant map forest
    app.world_mut()
        .get_mut::<sim::types::WorkerTask>(worker)
        .unwrap()
        .state = sim::types::WorkerBehavior::HarvestingWood(f_worker);

    // Run 12 seconds (120 ticks @ 100ms)
    for _ in 0..120 {
        app.update();
    }

    // f_harv1 (12 wood) must be depleted & despawned, and Harvester auto-advanced to f_harv2
    assert!(
        app.world().get_entity(f_harv1).is_err(),
        "Depleted ForestTile should despawn cleanly to open the tile"
    );
    let f2_rem = app
        .world()
        .entity(f_harv2)
        .get::<ForestTile>()
        .unwrap()
        .remaining;
    assert!(
        f2_rem < 395.0,
        "Harvester should auto-advance to the next ForestTile in the same patch (f2_rem={f2_rem:.1})"
    );
    assert_eq!(
        app.world()
            .entity(harvester)
            .get::<MinerAssignment>()
            .map(|a| a.ore_deposit),
        Some(f_harv2)
    );

    // Worker also harvested wood from f_worker
    let fw_rem = app
        .world()
        .entity(f_worker)
        .get::<ForestTile>()
        .unwrap()
        .remaining;
    assert!(
        fw_rem < 385.0,
        "Worker should harvest Wood from ForestTile (fw_rem={fw_rem:.1})"
    );

    // Warehouse received deposited Wood
    let wh_wood = app
        .world()
        .entity(wh)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Wood);
    assert!(
        wh_wood >= 20.0,
        "Wood harvested by Worker/Harvester should be deposited in Warehouse (wh_wood={wh_wood:.1})"
    );
}

#[test]
fn water_pump_shoreline_pipe_flow_wood_power_plant_and_power_pole_grid() {
    use sim::map::{
        build_grid_to_world, snap_building_to_grid, spawn_completed_building, spawn_completed_pipe,
        spawn_completed_power_pole, spawn_completed_water_pump, spawn_drone, spawn_forest_tile,
    };
    use sim::nav::NavGrid;
    use sim::types::{
        Inventory, PipeNetworkState, PowerPlantState, PowerPoleNode, PowerStatus, PowerWireGraph,
        ResourceKind, WaterBodies, WaterPumpState, WorkerFocus,
    };
    use sim::water::{resolve_water_pump_placement, spawn_water_body};
    use std::collections::HashMap;

    let mut app = common::build_sim_app();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;
    let base = Vec2::new(0.0, -1400.0);
    common::clear_procedural_terrain_near(&mut app, base, 900.0);
    app.update();

    // 1. Spawn a 3x3 lake at grid cells (-1..=1, -36..=-34) and verify WaterPump shoreline placement rules
    let cy = -35i32;
    let mut lake_cells = Vec::new();
    for gx in -1..=1 {
        for gy in (cy - 1)..=(cy + 1) {
            lake_cells.push((gx, gy));
        }
    }
    let lake_id = {
        let mut wb = app.world().resource::<WaterBodies>().clone();
        let mut commands = app.world_mut().commands();
        let id = spawn_water_body(&mut commands, &cfg, &mut wb, &lake_cells, 400.0);
        *app.world_mut().resource_mut::<WaterBodies>() = wb;
        id
    };
    app.world_mut().flush();
    app.update();

    let water_map: HashMap<(i32, i32), u32> = lake_cells.iter().map(|&c| (c, lake_id)).collect();
    // Deep water center (0, cy) has no adjacent dry land -> rejected
    assert!(
        resolve_water_pump_placement(
            build_grid_to_world(0, cy, &cfg),
            &water_map,
            |_| false,
            |_| false,
            &cfg
        )
        .is_none(),
        "WaterPump must NOT be placeable on interior water with no adjacent land"
    );
    // Pure land far from water (5, cy) -> rejected
    assert!(
        resolve_water_pump_placement(
            build_grid_to_world(5, cy, &cfg),
            &water_map,
            |_| false,
            |_| false,
            &cfg
        )
        .is_none(),
        "WaterPump must NOT be placeable on dry land away from a lake"
    );
    // East shoreline (2, cy) straddles land (2, cy) + water (1, cy) -> accepted!
    let resolved = resolve_water_pump_placement(
        build_grid_to_world(2, cy, &cfg),
        &water_map,
        |_| false,
        |_| false,
        &cfg,
    );
    assert_eq!(resolved, Some(((2, cy), (1, cy), lake_id)));

    // 2. Build WaterPump on east shore ((2, cy) land, (1, cy) water), PowerPlant at (6, cy) (not touching pump!),
    //    adjacent Factory right next to PowerPlant (NO pole covering it!), and distant Factory covered by a 2-pole chain.
    let plant_pos = snap_building_to_grid(
        build_grid_to_world(6, cy, &cfg),
        BuildingKind::PowerPlant,
        &cfg,
    );
    let near_fac_pos = snap_building_to_grid(
        plant_pos + Vec2::new(0.0, -3.0 * g),
        BuildingKind::Factory,
        &cfg,
    );
    let pole1_cell = (11, cy);
    let pole2_cell = (16, cy);
    let far_fac_pos = snap_building_to_grid(
        build_grid_to_world(17, cy + 2, &cfg),
        BuildingKind::Factory,
        &cfg,
    );

    let (pump_e, plant_e, near_fac_e, far_fac_e, pole1_e, pole2_e, worker_e) = {
        let mut commands = app.world_mut().commands();
        let wp = spawn_completed_water_pump(
            &mut commands,
            &cfg,
            Faction::Blue,
            WaterPumpState::new((2, cy), (1, cy), lake_id),
        );
        let pp = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::PowerPlant,
            plant_pos,
        );
        let nf = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            near_fac_pos,
        );
        let ff = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Factory,
            far_fac_pos,
        );
        let p1 = spawn_completed_power_pole(
            &mut commands,
            &cfg,
            Faction::Blue,
            PowerPoleNode::new(pole1_cell, vec![pole2_cell]),
        );
        let p2 = spawn_completed_power_pole(
            &mut commands,
            &cfg,
            Faction::Blue,
            PowerPoleNode::new(pole2_cell, vec![pole1_cell]),
        );
        spawn_forest_tile(
            &mut commands,
            &cfg,
            plant_pos + Vec2::new(0.0, 3.5 * g),
            400.0,
        );
        let w = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            plant_pos + Vec2::new(0.0, 2.5 * g),
        );
        commands.entity(w).insert(WorkerFocus {
            harvest: true,
            ..Default::default()
        });
        (wp, pp, nf, ff, p1, p2, w)
    };
    app.world_mut().flush();
    app.world_mut()
        .resource_mut::<sim::fog::FogOfWar>()
        .debug_reveal_all = true;
    app.update();

    // Without Pipes, PowerPlant has NO water and generates 0 power
    {
        let ps = app
            .world()
            .entity(plant_e)
            .get::<PowerPlantState>()
            .unwrap();
        assert!(!ps.water_connected && !ps.generating && ps.current_output == 0.0);
        assert_eq!(
            app.world()
                .entity(far_fac_e)
                .get::<PowerStatus>()
                .unwrap()
                .efficiency,
            0.0
        );
    }

    // 3. Connect Pipes along (3, cy) -> (4, cy) -> (5, cy) between WaterPump and PowerPlant
    let pipe_mid = {
        let mut commands = app.world_mut().commands();
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (3, cy));
        let mid = spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (4, cy));
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (5, cy));
        mid
    };
    app.world_mut().flush();
    app.update();

    // Pipes are pressurized and PowerPlant sees water, but still offline with 0 Wood!
    assert!(
        app.world()
            .resource::<PipeNetworkState>()
            .pressurized_cells
            .contains(&(4, cy))
    );
    {
        let ps = app
            .world()
            .entity(plant_e)
            .get::<PowerPlantState>()
            .unwrap();
        assert!(
            ps.water_connected,
            "PowerPlant should receive water via Pipes"
        );
        assert!(
            !ps.generating,
            "PowerPlant must NOT generate power without Wood fuel"
        );
    }

    // 4. Tick ~10s so the Worker harvests Wood and delivers it directly to the PowerPlant
    let lake_before = app
        .world()
        .resource::<WaterBodies>()
        .get(lake_id)
        .unwrap()
        .remaining;
    for _ in 0..100 {
        app.update();
    }

    // PowerPlant is now actively generating, consuming Wood & draining Water from the lake!
    let ps = *app
        .world()
        .entity(plant_e)
        .get::<PowerPlantState>()
        .unwrap();
    assert!(
        ps.water_connected && ps.generating && ps.current_output > 100.0,
        "Fueled & watered PowerPlant should generate power, got {ps:?}"
    );
    let lake_after = app
        .world()
        .resource::<WaterBodies>()
        .get(lake_id)
        .unwrap()
        .remaining;
    assert!(
        lake_after < lake_before - 1.0,
        "Running PowerPlant must drain water from the connected lake ({lake_before:.1} -> {lake_after:.1})"
    );
    assert!(
        app.world()
            .entity(pole1_e)
            .get::<PowerPoleNode>()
            .unwrap()
            .energized
    );
    assert!(
        app.world()
            .entity(pole2_e)
            .get::<PowerPoleNode>()
            .unwrap()
            .energized
    );
    assert!(
        !app.world().resource::<PowerWireGraph>().segments.is_empty(),
        "PowerWireGraph should publish active wire segments"
    );

    // PowerPlant does NOT emit power directly: near_fac (no pole in radius) has 0% power,
    // while far_fac (covered by pole2 via the 2-pole chain) has 100% power!
    assert_eq!(
        app.world()
            .entity(near_fac_e)
            .get::<PowerStatus>()
            .unwrap()
            .efficiency,
        0.0,
        "PowerPlant must NOT emit power directly to nearby buildings without a PowerPole"
    );
    assert!(
        app.world()
            .entity(far_fac_e)
            .get::<PowerStatus>()
            .unwrap()
            .efficiency
            >= 0.99,
        "Distant Factory covered by chained PowerPole must receive 100% power"
    );

    // Ground units have completely clear line-of-sight passing underneath overhead wires!
    let wire_mid = (build_grid_to_world(pole1_cell.0, pole1_cell.1, &cfg)
        + build_grid_to_world(pole2_cell.0, pole2_cell.1, &cfg))
        * 0.5;
    assert!(
        app.world().resource::<NavGrid>().line_of_sight_clear(
            wire_mid + Vec2::new(0.0, -60.0),
            wire_mid + Vec2::new(0.0, 60.0),
            cfg.drones.light_combat.body_radius,
        ),
        "Overhead power wires must not block ground unit movement"
    );

    // 5. Removing one Pipe segment immediately breaks water supply and cuts power!
    app.world_mut().entity_mut(pipe_mid).despawn();
    app.update();
    assert!(
        !app.world()
            .entity(plant_e)
            .get::<PowerPlantState>()
            .unwrap()
            .generating,
        "Breaking the Pipe must stop PowerPlant generation"
    );
    assert_eq!(
        app.world()
            .entity(far_fac_e)
            .get::<PowerStatus>()
            .unwrap()
            .efficiency,
        0.0,
        "Cutting water to PowerPlant must drop downstream PowerPole grid to 0%"
    );

    // 6. Restore Pipe, then drain lake until rim water_cell (1, cy) dries -> WaterPump goes dry & cuts power!
    {
        let mut commands = app.world_mut().commands();
        spawn_completed_pipe(&mut commands, &cfg, Faction::Blue, (4, cy));
    }
    app.world_mut().flush();
    app.world_mut()
        .entity_mut(plant_e)
        .get_mut::<Inventory>()
        .unwrap()
        .add_unfiltered(ResourceKind::Wood, 30.0);
    app.update();
    assert!(
        app.world()
            .entity(plant_e)
            .get::<PowerPlantState>()
            .unwrap()
            .generating
    );

    let rem_vol = app
        .world()
        .resource::<WaterBodies>()
        .get(lake_id)
        .unwrap()
        .remaining;
    // Drain 90% so outer rim (1, cy) recedes toward center (0, cy)
    app.world_mut()
        .resource_mut::<WaterBodies>()
        .drain(lake_id, rem_vol * 0.90);
    app.update();
    app.update();
    assert!(
        !app.world()
            .entity(pump_e)
            .get::<WaterPumpState>()
            .unwrap()
            .has_water,
        "WaterPump must lose water when the lake recedes past its water_cell"
    );
    assert!(
        !app.world()
            .entity(plant_e)
            .get::<PowerPlantState>()
            .unwrap()
            .generating,
        "PowerPlant must stop generating when its WaterPump's shoreline dries up"
    );
    let _ = worker_e;
}

#[test]
fn copper_wire_recovered_from_scrap_and_required_for_power_lines() {
    use sim::types::{
        BuildQueueCounter, Building, ConstructionSite, Inventory, PowerPoleNode, ResourceKind,
    };

    // 1. Recycling Plant recovers Copper Wire from Scrap at ~20% chance
    let mut app = common::build_sim_app();
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-1800.0, 1200.0);
    common::clear_procedural_terrain_near(&mut app, base, 550.0);
    // RecyclingPlant requires NO power grid! Station 2 Harvesters on its sorting tiles.
    let recycler_pos = base + Vec2::new(0.0, 0.0);
    let recycler_e = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::RecyclingPlant,
            recycler_pos,
        )
    };
    app.world_mut().flush();

    // Remove all non-Hub drones so nothing unloads or interferes during recycling measurement
    // (keep Hubs alive so check_victory does not end the match)
    let non_hub_drones: Vec<Entity> = app
        .world_mut()
        .query::<(Entity, &Drone)>()
        .iter(app.world())
        .filter(|(_, d)| d.kind != DroneKind::Hub)
        .map(|(e, _)| e)
        .collect();
    for d in non_hub_drones {
        app.world_mut().entity_mut(d).despawn();
    }
    let slots = BuildingKind::recycling_work_slots(recycler_pos, &cfg);
    let sorters: Vec<Entity> = {
        let mut commands = app.world_mut().commands();
        (0..2)
            .map(|i| {
                let h = sim::map::spawn_drone(
                    &mut commands,
                    &cfg,
                    Faction::Blue,
                    DroneKind::Harvester,
                    slots[i],
                );
                commands
                    .entity(h)
                    .insert(sim::types::RecyclingAssignment { plant: recycler_e });
                h
            })
            .collect()
    };
    app.world_mut().flush();

    // Feed 320 Scrap in 8 chunks of 40 so output buffer never fills (max ~40*1.45 < 80 output cap)
    let mut total_copper_wire = 0.0f32;
    let mut total_metal = 0.0f32;
    for _ in 0..8 {
        {
            let mut e = app.world_mut().entity_mut(recycler_e);
            let mut inv = e.get_mut::<Inventory>().unwrap();
            inv.add_unfiltered(ResourceKind::Scrap, 40.0);
        }
        for &s in &sorters {
            app.world_mut()
                .entity_mut(s)
                .get_mut::<sim::types::Power>()
                .unwrap()
                .current = cfg.drones.harvester.max_power;
        }
        for _ in 0..120 {
            app.update();
        }
        let mut e = app.world_mut().entity_mut(recycler_e);
        let mut inv = e.get_mut::<Inventory>().unwrap();
        total_copper_wire += inv.take(ResourceKind::CopperWire, 999.0);
        total_metal += inv.take(ResourceKind::Metal, 999.0);
        inv.take(ResourceKind::BatteryPack, 999.0);
        inv.take(ResourceKind::LightAmmo, 999.0);
        inv.take(ResourceKind::Lead, 999.0);
    }
    for s in sorters {
        app.world_mut().entity_mut(s).despawn();
    }

    assert!(
        total_metal >= 319.0,
        "All 320 Scrap should be processed directly into Metal, got {total_metal}"
    );
    assert!(
        (30.0..=105.0).contains(&total_copper_wire),
        "Expected ~20% Copper Wire yield from 320 Scrap (~64), got {total_copper_wire}"
    );

    // 2. PowerPole requires BOTH Metal and Copper Wire: full Metal alone cannot complete it,
    //    and a Worker fetches Copper Wire from a Warehouse to finish construction.
    // Despawn the idle RecyclingPlant from part 1 and drain starting CopperWire from Blue Hub
    // so there is genuinely zero CopperWire available until we stock the nearby Warehouse.
    app.world_mut().entity_mut(recycler_e).despawn();
    for (f, d, mut inv) in app
        .world_mut()
        .query::<(&Faction, &Drone, &mut Inventory)>()
        .iter_mut(app.world_mut())
    {
        if *f == Faction::Blue && d.kind == DroneKind::Hub {
            inv.take(ResourceKind::CopperWire, 999.0);
        }
    }
    let base_cell = sim::map::world_to_build_grid(base, &cfg);
    let wh_pos = sim::map::build_grid_to_world(base_cell.0 - 2, base_cell.1 - 2, &cfg);
    let pole_cell = (base_cell.0 + 1, base_cell.1 - 2);
    let pole_pos = sim::map::build_grid_to_world(pole_cell.0, pole_cell.1, &cfg);
    let (wh_e, worker_e, site_e) = {
        let mut counter = BuildQueueCounter::default();
        let mut commands = app.world_mut().commands();
        let wh = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            wh_pos,
        );
        let w = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            wh_pos + Vec2::new(36.0, 0.0),
        );
        // Focus this worker on logistics/construction so it doesn't wander off to harvest
        // random map scrap heaps during the 10-tick zero-Copper-Wire assertion below.
        commands.entity(w).insert(sim::types::WorkerFocus {
            harvest: false,
            transport: true,
            construction: true,
        });
        let site = sim::map::spawn_power_pole_site(
            &mut commands,
            &cfg,
            &mut counter,
            Faction::Blue,
            PowerPoleNode {
                cell: pole_cell,
                linked_cells: Vec::new(),
                energized: false,
            },
        );
        (wh, w, site)
    };
    app.world_mut().flush();
    let _ = worker_e;

    // Pre-fill Metal and work_done on the PowerPole site, leaving copper_wire_delivered = 0.
    // With NO Copper Wire available anywhere, the site must NOT complete!
    {
        let mut e = app.world_mut().entity_mut(site_e);
        let mut cs = e.get_mut::<ConstructionSite>().unwrap();
        assert!(cs.copper_wire_required > 0.0);
        cs.metal_delivered = cs.metal_required;
        cs.work_done = cs.work_required;
    }
    for _ in 0..10 {
        app.update();
    }
    assert!(
        app.world().get_entity(site_e).is_ok(),
        "PowerPole with full Metal but 0 Copper Wire must NOT complete"
    );

    // Put Copper Wire in the nearby Warehouse; Worker should fetch it and complete the PowerPole
    app.world_mut()
        .entity_mut(wh_e)
        .get_mut::<Inventory>()
        .unwrap()
        .add_unfiltered(ResourceKind::CopperWire, 20.0);

    let mut pole_completed = false;
    for _ in 0..250 {
        app.update();
        let has_pole = app
            .world_mut()
            .query::<(&Building, &Transform)>()
            .iter(app.world())
            .any(|(b, tf)| {
                b.kind == BuildingKind::PowerPole
                    && tf.translation.truncate().distance(pole_pos) < 5.0
            });
        if has_pole {
            pole_completed = true;
            break;
        }
    }
    assert!(
        pole_completed,
        "Worker should deliver Copper Wire from Warehouse and complete the PowerPole"
    );

    // 3. Cancelling a partially delivered PowerPole site with Copper Wire evacuates it to Warehouse
    let cancel_cell = (base_cell.0 + 1, base_cell.1 - 4);
    let cancel_site_e = {
        let mut counter = BuildQueueCounter { next_order: 10 };
        let mut commands = app.world_mut().commands();
        sim::map::spawn_power_pole_site(
            &mut commands,
            &cfg,
            &mut counter,
            Faction::Blue,
            PowerPoleNode {
                cell: cancel_cell,
                linked_cells: Vec::new(),
                energized: false,
            },
        )
    };
    app.world_mut().flush();
    let wire_before = app
        .world()
        .entity(wh_e)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::CopperWire);
    {
        let mut e = app.world_mut().entity_mut(cancel_site_e);
        let mut cs = e.get_mut::<ConstructionSite>().unwrap();
        cs.copper_wire_delivered = 5.0;
        cs.cancelled = true;
    }

    let mut evacuated_and_stored = false;
    for _ in 0..300 {
        app.update();
        let site_gone = app.world().get_entity(cancel_site_e).is_err();
        let wire_now = app
            .world()
            .entity(wh_e)
            .get::<Inventory>()
            .unwrap()
            .amount(ResourceKind::CopperWire);
        if site_gone && wire_now >= wire_before + 4.9 {
            evacuated_and_stored = true;
            break;
        }
    }
    let wire_after = app
        .world()
        .entity(wh_e)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::CopperWire);
    assert!(
        evacuated_and_stored,
        "Cancelled PowerPole site with Copper Wire should be evacuated and returned to Warehouse (site_exists={}, before={wire_before}, after={wire_after})",
        app.world().get_entity(cancel_site_e).is_ok()
    );
}

#[test]
fn recycling_plant_unpowered_drone_staffing_speed_and_partial_passability() {
    use sim::nav::NavGrid;
    use sim::types::{Inventory, RecyclingAssignment, RecyclingPlantState, ResourceKind};

    let mut app = common::build_sim_app();
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = sim::config::EnemyAiMode::Disabled;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.set_error_handler(bevy::ecs::error::panic);
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let base = Vec2::new(-1800.0, -1200.0);
    common::clear_procedural_terrain_near(&mut app, base, 550.0);

    // Despawn all non-Hub drones so only our test drones interact with the RecyclingPlant
    let non_hub: Vec<Entity> = app
        .world_mut()
        .query::<(Entity, &Drone)>()
        .iter(app.world())
        .filter(|(_, d)| d.kind != DroneKind::Hub)
        .map(|(e, _)| e)
        .collect();
    for e in non_hub {
        app.world_mut().entity_mut(e).despawn();
    }

    // Spawn an UNPOWERED RecyclingPlant (no PowerPlant or PowerPole anywhere near it)
    let rp_pos = sim::map::snap_building_to_grid(base, BuildingKind::RecyclingPlant, &cfg);
    let rp_e = {
        let mut commands = app.world_mut().commands();
        sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::RecyclingPlant,
            rp_pos,
        )
    };
    app.world_mut().flush();
    // Advance enough ticks for NavGrid to rebuild
    for _ in 0..5 {
        app.update();
    }

    // 1. Verify partial passability: left 2x2 solid structure is impassable, while all 4 right
    //    sorting-bay tile centers are passable for Worker/Harvester drones.
    let (solid_c, _) = BuildingKind::recycling_solid_box(rp_pos, &cfg);
    let slots = BuildingKind::recycling_work_slots(rp_pos, &cfg);
    {
        let nav = app.world().resource::<NavGrid>();
        assert!(
            nav.exact_clearance(solid_c) < 0.0,
            "RecyclingPlant solid section must be impassable in NavGrid"
        );
        for (i, &slot_pos) in slots.iter().enumerate() {
            let clr = nav.exact_clearance(slot_pos);
            assert!(
                clr >= cfg.drones.harvester.body_radius,
                "Sorting slot #{i} at {slot_pos:?} must be passable (clearance={clr:.1})"
            );
        }
    }

    // 2. With 0 drones staffing the RecyclingPlant, Scrap is NOT processed
    {
        let mut e = app.world_mut().entity_mut(rp_e);
        e.get_mut::<Inventory>()
            .unwrap()
            .add_unfiltered(ResourceKind::Scrap, 50.0);
    }
    for _ in 0..20 {
        app.update();
    }
    assert!(
        (app.world()
            .entity(rp_e)
            .get::<Inventory>()
            .unwrap()
            .amount(ResourceKind::Scrap)
            - 50.0)
            .abs()
            < 0.01,
        "Unstaffed RecyclingPlant must not process Scrap"
    );

    // Helper: measure how much Scrap is processed in 30 ticks (3.0s) by a given drone roster
    let mut measure_processed = |kinds: &[DroneKind], manual: bool| -> (f32, usize, f32) {
        {
            let mut e = app.world_mut().entity_mut(rp_e);
            let mut inv = e.get_mut::<Inventory>().unwrap();
            for &rk in &ResourceKind::ALL {
                inv.take(rk, 999.0);
            }
            inv.add_unfiltered(ResourceKind::Scrap, 60.0);
            e.get_mut::<RecyclingPlantState>().unwrap().progress = 0.0;
        }
        let spawned: Vec<Entity> = {
            let mut commands = app.world_mut().commands();
            kinds
                .iter()
                .enumerate()
                .map(|(i, &k)| {
                    let spawn_pos = slots[i % 4] + Vec2::new(30.0, 0.0);
                    let d = sim::map::spawn_drone(&mut commands, &cfg, Faction::Blue, k, spawn_pos);
                    if manual {
                        commands
                            .entity(d)
                            .insert(RecyclingAssignment { plant: rp_e });
                    }
                    d
                })
                .collect()
        };
        app.world_mut().flush();
        // Let drones walk onto their sorting tiles (15 ticks = 1.5s) then measure 25 ticks
        for _ in 0..15 {
            app.update();
        }
        let before_scrap = app
            .world()
            .entity(rp_e)
            .get::<Inventory>()
            .unwrap()
            .amount(ResourceKind::Scrap);
        for _ in 0..25 {
            app.update();
        }
        let after_scrap = app
            .world()
            .entity(rp_e)
            .get::<Inventory>()
            .unwrap()
            .amount(ResourceKind::Scrap);
        let st = app
            .world()
            .entity(rp_e)
            .get::<RecyclingPlantState>()
            .unwrap();
        let active_w = st.active_workers;
        let sort_mult = st.active_sort_mult;
        for d in spawned {
            app.world_mut().entity_mut(d).despawn();
        }
        app.update();
        ((before_scrap - after_scrap).max(0.0), active_w, sort_mult)
    };

    // 3. 1 Worker vs 2 Workers vs 1 Harvester vs 4 Workers (manual assignment)
    let (proc_1w, act_1w, mult_1w) = measure_processed(&[DroneKind::Worker], true);
    let (proc_2w, act_2w, mult_2w) =
        measure_processed(&[DroneKind::Worker, DroneKind::Worker], true);
    let (proc_1h, act_1h, mult_1h) = measure_processed(&[DroneKind::Harvester], true);
    let (proc_4w, act_4w, mult_4w) = measure_processed(
        &[
            DroneKind::Worker,
            DroneKind::Worker,
            DroneKind::Worker,
            DroneKind::Worker,
        ],
        true,
    );

    assert_eq!(act_1w, 1);
    assert_eq!(act_2w, 2);
    assert_eq!(act_1h, 1);
    assert_eq!(act_4w, 4);
    assert!(
        proc_1w > 2.0 && proc_2w > proc_1w * 1.5 && proc_4w > proc_2w * 1.5,
        "More sorting drones must process scrap faster (1w={proc_1w:.1}, 2w={proc_2w:.1}, 4w={proc_4w:.1})"
    );
    assert!(
        mult_1h > mult_1w && proc_1h > proc_1w * 1.3,
        "Harvester must sort scrap faster than Worker (1w={proc_1w:.1}/{mult_1w:.2}x, 1h={proc_1h:.1}/{mult_1h:.2}x)"
    );
    assert!(
        mult_4w > mult_2w && mult_2w > mult_1w,
        "Active sorting multiplier must scale linearly with active drones"
    );

    // 4. Unassigned Worker self-assigns to sort scrap at an unstaffed RecyclingPlant
    let (proc_auto, act_auto, _) = measure_processed(&[DroneKind::Worker], false);
    assert!(
        act_auto >= 1 && proc_auto > 1.0,
        "Unassigned Worker should self-assign to sort Scrap at the RecyclingPlant (active={act_auto}, proc={proc_auto:.1})"
    );
}

#[test]
fn spawner_enemy_ai_respects_grace_period_difficulty_presets_and_unlimited_supplies() {
    use sim::config::{EnemyAiDifficulty, EnemyAiMode};
    use sim::enemy_ai::EnemyAiState;
    use sim::types::{CombatUnit, Power, UnlimitedSupplies};

    // Helper: run a tiny accelerated spawner scenario and return (lights, heavies, artys, all_unlimited_and_full)
    let run_preset = |mode: EnemyAiMode,
                      difficulty: EnemyAiDifficulty,
                      ticks: usize|
     -> (usize, usize, usize, bool) {
        let mut app = common::build_sim_app_with_step(1000);
        {
            let mut cfg = app.world_mut().resource_mut::<GameConfig>();
            cfg.enemy_ai.mode = mode;
            cfg.enemy_ai.difficulty = difficulty;
            cfg.enemy_ai.spawner.unlimited_ammo_and_power = true;
            cfg.enemy_ai.spawner.ammo_consumption_enabled = false;
            // Compress grace & unlock timers proportionally so the test runs in milliseconds
            let spawner = &mut cfg.enemy_ai.spawner;
            for p in [&mut spawner.easy, &mut spawner.medium, &mut spawner.hard] {
                p.grace_period_secs = 10.0;
                p.heavy_unlock_secs = 25.0;
                p.artillery_unlock_secs = 40.0;
                p.light_interval_secs *= 0.25;
                p.heavy_interval_secs *= 0.25;
                p.artillery_interval_secs *= 0.25;
            }
        }
        app.update();
        for _ in 0..ticks {
            app.update();
        }
        let mut lights = 0usize;
        let mut heavies = 0usize;
        let mut artys = 0usize;
        let mut all_ok = true;
        for (f, d, p, fl, cu, unl) in app
            .world_mut()
            .query::<(
                &Faction,
                &Drone,
                Option<&Power>,
                Option<&sim::types::Fuel>,
                &CombatUnit,
                Option<&UnlimitedSupplies>,
            )>()
            .iter(app.world())
        {
            if *f != Faction::Red || !d.kind.is_combat() {
                continue;
            }
            match d.kind {
                DroneKind::LightCombat => lights += 1,
                DroneKind::HeavyCombat => heavies += 1,
                DroneKind::Artillery => artys += 1,
                _ => {}
            }
            let (e_cur, e_max) = sim::types::drone_energy(p, fl);
            if unl.is_none()
                || !cu.ready_to_deploy
                || (cu.ammo - cu.max_ammo).abs() > 0.01
                || (e_cur - e_max).abs() > 0.01
            {
                all_ok = false;
            }
        }
        let _ = app.world().resource::<EnemyAiState>().elapsed;
        (lights, heavies, artys, all_ok)
    };

    // 1. Disabled mode spawns zero combat drones
    let (dl, dh, da, _) = run_preset(EnemyAiMode::Disabled, EnemyAiDifficulty::Hard, 60);
    assert_eq!(dl + dh + da, 0, "Disabled AI must not spawn any drones");

    // 2. Grace period: 8s (< 10s grace) spawns zero drones even on Hard
    let (gl, gh, ga, _) = run_preset(EnemyAiMode::Spawner, EnemyAiDifficulty::Hard, 8);
    assert_eq!(
        gl + gh + ga,
        0,
        "Spawner AI must not spawn during grace_period_secs"
    );

    // 3. Before heavy_unlock_secs (20s): only LightCombat spawns, no Heavy or Artillery yet
    let (el, eh, ea, _) = run_preset(EnemyAiMode::Spawner, EnemyAiDifficulty::Hard, 20);
    assert!(el >= 2, "LightCombat should spawn after grace period");
    assert_eq!(eh, 0, "HeavyCombat must not spawn before heavy_unlock_secs");
    assert_eq!(
        ea, 0,
        "Artillery must not spawn before artillery_unlock_secs"
    );

    // 4. Difficulty ordering over 80s: Hard > Medium > Easy, and all units have UnlimitedSupplies
    let (easy_l, easy_h, easy_a, easy_ok) =
        run_preset(EnemyAiMode::Spawner, EnemyAiDifficulty::Easy, 80);
    let (med_l, med_h, med_a, med_ok) =
        run_preset(EnemyAiMode::Spawner, EnemyAiDifficulty::Medium, 80);
    let (hard_l, hard_h, hard_a, hard_ok) =
        run_preset(EnemyAiMode::Spawner, EnemyAiDifficulty::Hard, 80);

    let easy_tot = easy_l + easy_h + easy_a;
    let med_tot = med_l + med_h + med_a;
    let hard_tot = hard_l + hard_h + hard_a;
    assert!(
        easy_tot > 0 && med_tot > easy_tot && hard_tot > med_tot,
        "Spawner totals must scale Easy ({easy_tot}) < Medium ({med_tot}) < Hard ({hard_tot})"
    );
    assert!(
        hard_h >= 1 && hard_a >= 1,
        "Hard preset should unlock HeavyCombat ({hard_h}) and Artillery ({hard_a})"
    );
    assert!(
        easy_ok && med_ok && hard_ok,
        "All spawner combat drones with unlimited_ammo_and_power=true must have UnlimitedSupplies, full ammo, full power, and ready_to_deploy=true"
    );
}

#[test]
fn blue_spawner_flag_spawns_blue_combat_units_sharing_difficulty_presets() {
    use sim::config::{EnemyAiDifficulty, EnemyAiMode};
    use sim::types::{Health, MovementStance};

    let run_blue =
        |difficulty: EnemyAiDifficulty, ticks: usize| -> (usize, usize, usize, MovementStance) {
            let mut app = common::build_sim_app_with_step(1000);
            {
                let mut cfg = app.world_mut().resource_mut::<GameConfig>();
                cfg.enemy_ai.mode = EnemyAiMode::Disabled; // Red AI off — verify Blue spawner runs independently
                cfg.enemy_ai.difficulty = difficulty;
                cfg.enemy_ai.spawner.blue_spawner_enabled = true;
                let spawner = &mut cfg.enemy_ai.spawner;
                for p in [&mut spawner.easy, &mut spawner.medium, &mut spawner.hard] {
                    p.grace_period_secs = 10.0;
                    p.heavy_unlock_secs = 25.0;
                    p.artillery_unlock_secs = 40.0;
                    p.light_interval_secs *= 0.25;
                    p.heavy_interval_secs *= 0.25;
                    p.artillery_interval_secs *= 0.25;
                }
            }
            app.update();

            for _ in 0..ticks {
                app.update();
            }
            let world = app.world_mut();
            let mut l = 0;
            let mut h = 0;
            let mut a = 0;
            for (f, d, hp) in world.query::<(&Faction, &Drone, &Health)>().iter(world) {
                if *f != Faction::Blue || hp.is_destroyed() {
                    continue;
                }
                match d.kind {
                    DroneKind::LightCombat => l += 1,
                    DroneKind::HeavyCombat => h += 1,
                    DroneKind::Artillery => a += 1,
                    _ => {}
                }
            }
            let stance = world
                .resource::<sim::battle_groups::BattleGroupsState>()
                .group(Faction::Blue, 1)
                .map(|g| g.stance)
                .unwrap_or(MovementStance::Hold);
            (l, h, a, stance)
        };

    let (el, eh, ea, stance_e) = run_blue(EnemyAiDifficulty::Easy, 80);
    let (hl, hh, ha, stance_h) = run_blue(EnemyAiDifficulty::Hard, 80);
    let easy_tot = el + eh + ea;
    let hard_tot = hl + hh + ha;
    assert!(
        easy_tot > 0 && hard_tot > easy_tot,
        "Blue spawner must share Easy ({easy_tot}) < Hard ({hard_tot}) difficulty settings"
    );
    assert!(
        hh >= 1 && ha >= 1,
        "Blue spawner on Hard should unlock HeavyCombat ({hh}) and Artillery ({ha})"
    );
    assert_eq!(
        stance_e,
        MovementStance::Hold,
        "Blue spawner must not overwrite player's Blue battle group stance"
    );
    assert_eq!(stance_h, MovementStance::Hold);
}

#[test]
fn red_combat_ai_uses_battle_groups_holds_below_75_and_advances_in_concert() {
    use sim::battle_groups::{BattleGroupsState, sector_cell_center};
    use sim::config::{EnemyAiDifficulty, EnemyAiMode};
    use sim::enemy_ai::EnemyAiState;
    use sim::types::{CombatUnit, MovementStance, UnlimitedSupplies};

    let mut app = common::build_sim_app_with_step(200);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.map.cliffs_enabled = false;
        cfg.enemy_ai.mode = EnemyAiMode::Spawner;
        cfg.enemy_ai.difficulty = EnemyAiDifficulty::Hard;
        // Disable spawner waves during this controlled BG AI test by setting a huge grace period
        cfg.enemy_ai.spawner.hard.grace_period_secs = 9999.0;
        cfg.enemy_ai.spawner.hard.advance_cooldown_secs = 1.0;
    }
    for _ in 0..4 {
        app.update();
    }

    let cfg = app.world().resource::<GameConfig>().clone();
    let red_hub = app
        .world()
        .resource::<sim::territory::TerritoryState>()
        .red_front
        .hub_pos
        .expect("Red Hub should be deployed");

    let spawn_red_lights = |app: &mut App, count: usize, pos: Vec2| -> Vec<Entity> {
        let mut out = Vec::with_capacity(count);
        let mut commands = app.world_mut().commands();
        for i in 0..count {
            let offset = Vec2::new(0.0, (i as f32 - count as f32 * 0.5) * 14.0);
            let e = sim::map::spawn_drone(
                &mut commands,
                &cfg,
                Faction::Red,
                DroneKind::LightCombat,
                pos + offset,
            );
            let mut cu = CombatUnit::new(
                DroneKind::LightCombat,
                cfg.drones.light_combat.storage_capacity,
            );
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            commands.entity(e).try_insert((cu, UnlimitedSupplies));
            out.push(e);
        }
        out
    };

    let spawn_red_commanders = |app: &mut App, count: usize, pos: Vec2| -> Vec<Entity> {
        let mut out = Vec::with_capacity(count);
        let mut commands = app.world_mut().commands();
        for i in 0..count {
            let offset = Vec2::new(40.0, (i as f32) * 20.0);
            let e = sim::map::spawn_drone(
                &mut commands,
                &cfg,
                Faction::Red,
                DroneKind::Commander,
                pos + offset,
            );
            let mut cu =
                CombatUnit::new(DroneKind::Commander, cfg.drones.commander.storage_capacity);
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            commands.entity(e).try_insert((cu, UnlimitedSupplies));
            out.push(e);
        }
        out
    };

    // 1. Spawn 1 Red Commander + under-strength Red Lights (< 75% threshold) -> BG 1 created,
    //    assigned Hold sector, and MUST NOT advance `red_front_col` while under-strength!
    let max_l = cfg.battle_groups.max_light_combat;
    let ready_l = (max_l as f32 * cfg.battle_groups.spawn_new_group_threshold).ceil() as usize;
    let under_l = (ready_l / 2).max(4);
    let _bg1_cmdr = spawn_red_commanders(&mut app, 1, red_hub + Vec2::new(-140.0, 0.0));
    let _under_strength = spawn_red_lights(&mut app, under_l, red_hub + Vec2::new(-180.0, 0.0));
    for _ in 0..10 {
        app.update();
    }

    let initial_col = {
        let ai = app.world().resource::<EnemyAiState>();
        let bgs = app.world().resource::<BattleGroupsState>();
        let bg1 = bgs
            .group(Faction::Red, 1)
            .expect("Red BG 1 should be created");
        assert!(
            bg1.has_hold_sector_line(),
            "Red combat AI must assign BG 1 a Hold sector line"
        );
        assert_eq!(bg1.stance, MovementStance::Hold);
        ai.red_front_col
            .expect("Red AI should initialize front col")
    };

    // Move units into BG 1's Hold sector and wait well past advance cooldown: still < 75%, must NOT advance!
    let bg1_center = {
        let bgs = app.world().resource::<BattleGroupsState>();
        let c = bgs.group(Faction::Red, 1).unwrap().hold_sector_line[0];
        sector_cell_center(c, &cfg)
    };
    {
        let world = app.world_mut();
        let mut q = world.query::<(&Faction, &mut Transform, &mut CombatUnit)>();
        for (f, mut tf, mut cu) in q.iter_mut(world) {
            if *f == Faction::Red {
                tf.translation = bg1_center.extend(2.0);
                cu.on_frontline = true;
            }
        }
    }
    for _ in 0..30 {
        app.update();
    }
    assert_eq!(
        app.world().resource::<EnemyAiState>().red_front_col,
        Some(initial_col),
        "Red AI must NOT advance a battle group below the 75% combat-ready threshold"
    );

    // 2. Spawn 2nd Red Commander + reinforce to full BG 1 + ready BG 2 (`max_l + ready_l` total).
    //    Red AI must assign non-overlapping Hold lanes to both BGs and advance BOTH in concert!
    let _bg2_cmdr = spawn_red_commanders(&mut app, 1, bg1_center + Vec2::new(40.0, 0.0));
    let _reinforcements = spawn_red_lights(&mut app, max_l + ready_l - under_l, bg1_center);
    for _ in 0..6 {
        app.update();
    }
    // Snap every Red combat drone into its assigned Hold sector so both BGs are formed up
    {
        let hold_centers: std::collections::HashMap<u32, Vec2> = app
            .world()
            .resource::<BattleGroupsState>()
            .groups(Faction::Red)
            .iter()
            .filter_map(|g| {
                g.hold_sector_line
                    .first()
                    .map(|&c| (g.id, sector_cell_center(c, &cfg)))
            })
            .collect();
        assert!(
            hold_centers.contains_key(&1) && hold_centers.contains_key(&2),
            "Red AI should assign Hold sectors to both BG 1 and BG 2: {:?}",
            hold_centers
        );
        let world = app.world_mut();
        let mut q = world.query::<(
            &Faction,
            &mut Transform,
            &mut CombatUnit,
            Option<&sim::battle_groups::BattleGroupMember>,
        )>();
        for (f, mut tf, mut cu, mem) in q.iter_mut(world) {
            if *f == Faction::Red
                && let Some(m) = mem
                && let Some(&center) = hold_centers.get(&m.group_id)
            {
                tf.translation = center.extend(2.0);
                cu.on_frontline = true;
            }
        }
    }

    // Step past the advance cooldown so both ready BGs advance together to `initial_col - 1`
    for _ in 0..25 {
        app.update();
    }
    let bgs = app.world().resource::<BattleGroupsState>();
    let bg1 = bgs.group(Faction::Red, 1).unwrap();
    let bg2 = bgs.group(Faction::Red, 2).unwrap();
    let col1 = bg1.hold_sector_line[0].0;
    let col2 = bg2.hold_sector_line[0].0;
    assert!(
        col1 < initial_col,
        "Combat-ready Red BG 1 should advance forward from col {initial_col} (got {col1})"
    );
    assert_eq!(
        col1, col2,
        "Combat-ready Red BG 1 (col {col1}) and BG 2 (col {col2}) should advance in concert on the same frontline column"
    );
    assert!(
        bg1.hold_sector_line
            .iter()
            .all(|c| !bg2.hold_sector_line.contains(c)),
        "Red BG 1 and BG 2 must hold non-overlapping sectors"
    );

    // 3. Wipe out BG 1 on its forward contested sector (simulating Blue destroying all of BG 1
    //    and claiming its forward sector): Red AI MUST immediately relocate BG 1 to a safer rear
    //    sector closer to Red Hub to rebuild instead of trickling replacements to their deaths!
    let bg1_destroyed_col = col1;
    let bg1_destroyed_cells = bg1.hold_sector_line.clone();
    {
        let world = app.world_mut();
        let mut to_despawn = Vec::new();
        let mut q = world.query::<(
            Entity,
            &Faction,
            Option<&sim::battle_groups::BattleGroupMember>,
        )>();
        for (e, f, mem) in q.iter(world) {
            if *f == Faction::Red && mem.is_some_and(|m| m.group_id == 1) {
                to_despawn.push(e);
            }
        }
        for e in to_despawn {
            world.despawn(e);
        }
    }
    // Paint Blue territory across the sector where BG 1 was wiped out
    {
        let mut terr = app
            .world_mut()
            .resource_mut::<sim::territory::TerritoryState>();
        let hw = terr.map_width * 0.5;
        let hh = terr.map_height * 0.5;
        let cell_sz = terr.cell_size;
        let sec_sz = sim::battle_groups::sector_cell_size(&cfg);
        let cols_t = terr.cols;
        let rows_t = terr.rows;
        for &c in &bg1_destroyed_cells {
            let center = sector_cell_center(c, &cfg);
            for cy in 0..rows_t {
                let wy = (cy as f32 + 0.5) * cell_sz - hh;
                if (wy - center.y).abs() > sec_sz.y * 0.5 {
                    continue;
                }
                for cx in 0..cols_t {
                    let wx = (cx as f32 + 0.5) * cell_sz - hw;
                    if (wx - center.x).abs() <= sec_sz.x * 0.5 {
                        terr.owners[cy * cols_t + cx] = Some(Faction::Blue);
                    }
                }
            }
        }
        terr.sync_known_from_owners();
    }

    // Spawn 1 replacement Red Commander + 1 Light (auto-assigned to wiped-out BG 1) and tick AI:
    // BG 1 MUST relocate strictly behind `bg1_destroyed_col` into safe rear territory!
    let _replacement_cmdr = spawn_red_commanders(&mut app, 1, red_hub + Vec2::new(-100.0, 0.0));
    let _replacement = spawn_red_lights(&mut app, 1, red_hub + Vec2::new(-120.0, 0.0));
    for _ in 0..10 {
        app.update();
    }
    let bg1_rebuilt_group = app
        .world()
        .resource::<BattleGroupsState>()
        .group(Faction::Red, 1)
        .unwrap()
        .clone();
    let bg1_rebuilt_col = bg1_rebuilt_group.hold_sector_line[0].0;
    assert!(
        bg1_rebuilt_col > bg1_destroyed_col,
        "Wiped-out Red BG 1 must relocate to a safer rear sector (got col {bg1_rebuilt_col}, destroyed at col {bg1_destroyed_col})"
    );
    for &c in bg1_rebuilt_group
        .hold_sector_line
        .iter()
        .chain(bg1_rebuilt_group.retreat_sector_line.iter())
    {
        let cx = sector_cell_center(c, &cfg).x;
        assert!(
            cx < red_hub.x - 40.0,
            "Red regroup/retreat sector {c:?} (x={cx:.1}) must ALWAYS stay strictly in front of Red Hub (x={:.1}), never behind it",
            red_hub.x
        );
    }
    assert!(
        app.world()
            .resource::<EnemyAiState>()
            .rebuilding_groups
            .contains(&1),
        "Wiped-out Red BG 1 should remain marked for safe rear rebuilding until >= 75% strength"
    );
}

#[test]
fn red_ai_advanced_maneuvers_intel_elastic_retreat_l_corner_and_operations() {
    use sim::battle_groups::{
        BattleGroupsState, SectorLineOrientation, sector_cell_center, sector_grid_dims,
    };
    use sim::config::{EnemyAiDifficulty, EnemyAiMode};
    use sim::enemy_ai::EnemyAiState;
    use sim::enemy_ai::combat::operations::OperationKind;
    use sim::fog::FogOfWar;
    use sim::nav::NavGrid;
    use sim::types::{CombatUnit, MovementStance, UnlimitedSupplies};

    let build_ai_app = || -> (App, GameConfig, Vec2, Vec2) {
        let mut app = common::build_sim_app_with_step(200);
        {
            let mut cfg = app.world_mut().resource_mut::<GameConfig>();
            cfg.map.cliffs_enabled = false;
            cfg.enemy_ai.mode = EnemyAiMode::Spawner;
            cfg.enemy_ai.difficulty = EnemyAiDifficulty::Hard;
            cfg.enemy_ai.spawner.hard.grace_period_secs = 9999.0;
            cfg.enemy_ai.spawner.hard.advance_cooldown_secs = 1.0;
        }
        // Run Startup first so NavGrid and map entities exist, then clear water tiles
        app.update();
        {
            let world = app.world_mut();
            let water_es: Vec<Entity> = world
                .query_filtered::<Entity, With<sim::types::WaterTile>>()
                .iter(world)
                .collect();
            for e in water_es {
                world.despawn(e);
            }
            world.resource_mut::<NavGrid>().refresh_timer = 999.0;
        }
        for _ in 0..4 {
            app.update();
        }
        let cfg = app.world().resource::<GameConfig>().clone();
        let red_hub = app
            .world()
            .resource::<sim::territory::TerritoryState>()
            .red_front
            .hub_pos
            .expect("Red Hub deployed");
        let blue_hub = app
            .world()
            .resource::<sim::territory::TerritoryState>()
            .blue_front
            .hub_pos
            .expect("Blue Hub deployed");
        (app, cfg, red_hub, blue_hub)
    };

    let spawn_units = |app: &mut App,
                       cfg: &GameConfig,
                       faction: Faction,
                       kind: DroneKind,
                       count: usize,
                       pos: Vec2|
     -> Vec<Entity> {
        let mut out = Vec::with_capacity(count);
        let mut commands = app.world_mut().commands();
        for i in 0..count {
            let offset = Vec2::new(0.0, (i as f32 - count as f32 * 0.5) * 8.0);
            let e = sim::map::spawn_drone(&mut commands, cfg, faction, kind, pos + offset);
            let mut cu = CombatUnit::new(kind, kind.stats(cfg).storage_capacity);
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            commands.entity(e).try_insert((cu, UnlimitedSupplies));
            out.push(e);
        }
        out
    };

    // =========================================================================
    // Phase A: Fog-fair SectorIntelGrid, attrition_heat, automatic Retreat line,
    //          and pre-emptive Elastic Defense (`Retreat` before wipeout).
    // =========================================================================
    {
        let (mut app, cfg, red_hub, _) = build_ai_app();
        let (_, rows) = sector_grid_dims(&cfg);
        let mid_row = rows / 2;

        // Spawn 1 Red Commander + ready Red Lights (>= 75% threshold) so Red assigns Hold + automatic Retreat line
        let max_l = cfg.battle_groups.max_light_combat;
        let ready_l = (max_l as f32 * cfg.battle_groups.spawn_new_group_threshold).ceil() as usize;
        let phase_a_start = (ready_l + 1).min(max_l);
        let _red_cmdr = spawn_units(
            &mut app,
            &cfg,
            Faction::Red,
            DroneKind::Commander,
            1,
            red_hub + Vec2::new(-120.0, 0.0),
        );
        let red_es = spawn_units(
            &mut app,
            &cfg,
            Faction::Red,
            DroneKind::LightCombat,
            phase_a_start,
            red_hub + Vec2::new(-160.0, 0.0),
        );
        for _ in 0..6 {
            app.update();
        }
        {
            let bgs = app.world().resource::<BattleGroupsState>();
            let bg1 = bgs.group(Faction::Red, 1).unwrap();
            assert!(bg1.has_hold_sector_line(), "Red BG 1 must have a Hold line");
            assert!(
                bg1.has_retreat_sector_line(),
                "Phase A: Red AI must automatically attach a Retreat line behind frontline Hold line (red_hub={red_hub:?}, red_cell={:?}, c17={:?}, valid17={}, hold={:?}, ret={:?})",
                sim::battle_groups::sector_cell_for_pos(red_hub, &cfg),
                sector_cell_center((17, 5), &cfg),
                sim::battle_groups::is_valid_retreat_sector_line(
                    red_hub,
                    &bg1.hold_sector_line,
                    &[(17, 4), (17, 5)],
                    &cfg
                ),
                bg1.hold_sector_line,
                bg1.retreat_sector_line,
            );
        }

        // Hidden Blue units deep in the fog MUST NOT show up in Red's fog-fair SectorIntelGrid!
        let hidden_cell = (3usize, mid_row);
        let hidden_pos = sector_cell_center(hidden_cell, &cfg);
        let _hidden_blue = spawn_units(
            &mut app,
            &cfg,
            Faction::Blue,
            DroneKind::HeavyCombat,
            4,
            hidden_pos,
        );
        for _ in 0..4 {
            app.update();
        }
        assert!(
            app.world()
                .resource::<EnemyAiState>()
                .intel
                .lane_blue_power(&[hidden_cell], false)
                < 0.1,
            "Fog-fair SectorIntelGrid must NOT cheat by seeing Blue units hidden in Red's fog"
        );

        // Reveal battlefield & drop BG 1 from 16 Lights down to 6 Lights (30% strength, outnumbered
        // 3.0x by 6 Blue Heavies) right on BG 1's current Hold sector so even Hard AI triggers
        // pre-emptive Elastic Retreat! Pause BroadFront advance during setup tick so BG 1's Hold
        // line stays on `hold_center` while we stage the casualties.
        app.world_mut()
            .resource_mut::<EnemyAiState>()
            .red_advance_cooldown = 10.0;
        let bg1_hold = app
            .world()
            .resource::<BattleGroupsState>()
            .group(Faction::Red, 1)
            .unwrap()
            .hold_sector_line
            .clone();
        let hold_center = sector_cell_center(bg1_hold[0], &cfg);
        app.world_mut().resource_mut::<FogOfWar>().debug_reveal_all = true;
        // Move surviving Red BG 1 units onto hold_center, then despawn 10 of them to stamp attrition_heat
        for &e in &red_es {
            if let Some(mut tf) = app.world_mut().get_mut::<Transform>(e) {
                tf.translation = hold_center.extend(2.0);
            }
        }
        app.update();
        for &e in red_es.iter().take(phase_a_start.saturating_sub(6)) {
            app.world_mut().despawn(e);
        }
        // Spawn 6 visible Blue Heavies right on the western edge of BG 1's sector (with 0 ammo
        // so they exert visible heavy-armor threat without wiping all 8 Red Lights before the
        // Elastic Retreat check runs).
        {
            let mut commands = app.world_mut().commands();
            for i in 0..6 {
                let pos = hold_center + Vec2::new(-60.0, (i as f32 - 2.5) * 14.0);
                let e = sim::map::spawn_drone(
                    &mut commands,
                    &cfg,
                    Faction::Blue,
                    DroneKind::HeavyCombat,
                    pos,
                );
                let mut cu = CombatUnit::new(
                    DroneKind::HeavyCombat,
                    cfg.drones.heavy_combat.storage_capacity,
                );
                cu.ammo = 0.0;
                cu.ready_to_deploy = true;
                commands.entity(e).try_insert(cu);
            }
        }
        for _ in 0..4 {
            app.update();
        }

        let ai_state = app.world().resource::<EnemyAiState>();
        assert!(
            ai_state.intel.lane_attrition(&bg1_hold) > 2.0,
            "Phase A: Red casualties must stamp attrition_heat on their sector"
        );
        assert!(
            ai_state.intel.lane_blue_power(&bg1_hold, true) >= 12.0,
            "Phase A: Visible Blue Heavies must be recorded in SectorIntelGrid"
        );
        let bg1_stance = app
            .world()
            .resource::<BattleGroupsState>()
            .group(Faction::Red, 1)
            .unwrap()
            .stance;
        assert_eq!(
            bg1_stance,
            MovementStance::Retreat,
            "Phase A: Heavily depleted & outnumbered Red BG 1 must switch to Retreat BEFORE wipeout"
        );
    }

    // =========================================================================
    // Phase B: Reactive flank containment (`ContainThrust`) using N/S blocker +
    //          E/W L-corner sector against an eastern Blue salient.
    // =========================================================================
    {
        let (mut app, cfg, red_hub, _) = build_ai_app();
        app.world_mut().resource_mut::<FogOfWar>().debug_reveal_all = true;

        // Spawn 2 combat-ready Red BGs (2 Commanders + `max_l + ready_l` Lights)
        let max_l = cfg.battle_groups.max_light_combat;
        let ready_l = (max_l as f32 * cfg.battle_groups.spawn_new_group_threshold).ceil() as usize;
        let _red_cmdrs = spawn_units(
            &mut app,
            &cfg,
            Faction::Red,
            DroneKind::Commander,
            2,
            red_hub + Vec2::new(-140.0, 0.0),
        );
        let _reds = spawn_units(
            &mut app,
            &cfg,
            Faction::Red,
            DroneKind::LightCombat,
            max_l + ready_l,
            red_hub + Vec2::new(-180.0, 0.0),
        );
        for _ in 0..6 {
            app.update();
        }
        // Set Red's frontline at mid-map so Phase B tests mid-map flank containment (`ContainThrust`)
        // rather than emergency Hub defense (`DefendHub`).
        let (cols, rows) = sector_grid_dims(&cfg);
        let front_col = cols / 2;
        {
            app.world_mut().resource_mut::<EnemyAiState>().red_front_col = Some(front_col);
            let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
            let _ = bgs.set_group_hold_line(
                Faction::Red,
                1,
                vec![(front_col, rows / 2)],
                Some(red_hub),
                &cfg,
            );
            let _ = bgs.set_group_hold_line(
                Faction::Red,
                2,
                vec![(front_col, rows / 2 - 1)],
                Some(red_hub),
                &cfg,
            );
        }

        // Place a heavy Blue salient pushing eastward PAST Red's mid-map `front_col` in the north,
        // spotted by a Red Surveillance drone (genuine Red fog-of-war vision)!
        let thrust_cell = (front_col + 1, rows.saturating_sub(2));
        let thrust_pos = sector_cell_center(thrust_cell, &cfg);
        let _blue_thrust = spawn_units(
            &mut app,
            &cfg,
            Faction::Blue,
            DroneKind::HeavyCombat,
            6,
            thrust_pos,
        );
        {
            let mut commands = app.world_mut().commands();
            sim::map::spawn_drone(
                &mut commands,
                &cfg,
                Faction::Red,
                DroneKind::Surveillance,
                thrust_pos,
            );
        }
        for _ in 0..6 {
            app.update();
        }

        let op_kind = app
            .world()
            .resource::<EnemyAiState>()
            .operation
            .kind
            .clone();
        assert!(
            matches!(op_kind, OperationKind::ContainThrust { .. }),
            "Phase B: Blue eastern thrust must trigger ContainThrust, got {op_kind:?}"
        );
        let bgs = app.world().resource::<BattleGroupsState>();
        let bg1 = bgs.group(Faction::Red, 1).unwrap();
        let bg2 = bgs.group(Faction::Red, 2).unwrap();
        assert_eq!(
            bg1.hold_single_orientation,
            SectorLineOrientation::NorthSouth,
            "Phase B: Blocker BG 1 should hold N/S east of Blue thrust"
        );
        assert_eq!(
            bg2.hold_single_orientation,
            SectorLineOrientation::EastWest,
            "Phase B: Flank BG 2 should form an East-West L-corner sealing Blue's thrust"
        );
    }

    // =========================================================================
    // Phase C: Coordinated FlankingHook (Anvil + North Hook -> Turn Inward E/W)
    // =========================================================================
    {
        let (mut app, cfg, red_hub, blue_hub) = build_ai_app();
        app.world_mut().resource_mut::<FogOfWar>().debug_reveal_all = true;

        // Spawn 2 combat-ready Red BGs (2 Commanders + `max_l + ready_l` Lights)
        let max_l = cfg.battle_groups.max_light_combat;
        let ready_l = (max_l as f32 * cfg.battle_groups.spawn_new_group_threshold).ceil() as usize;
        let _red_cmdrs = spawn_units(
            &mut app,
            &cfg,
            Faction::Red,
            DroneKind::Commander,
            2,
            red_hub + Vec2::new(-140.0, 0.0),
        );
        let _reds = spawn_units(
            &mut app,
            &cfg,
            Faction::Red,
            DroneKind::LightCombat,
            max_l + ready_l,
            red_hub + Vec2::new(-180.0, 0.0),
        );
        for _ in 0..6 {
            app.update();
        }
        // Place Red's frontline at mid-map so Phase C tests offensive `FlankingHook` when Blue is
        // concentrated in the mid-map south (outside Red's Hub-defense radius).
        let (cols, _) = sector_grid_dims(&cfg);
        let front_col = cols / 2;
        {
            app.world_mut().resource_mut::<EnemyAiState>().red_front_col = Some(front_col);
            let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
            let _ =
                bgs.set_group_hold_line(Faction::Red, 1, vec![(front_col, 4)], Some(red_hub), &cfg);
            let _ =
                bgs.set_group_hold_line(Faction::Red, 2, vec![(front_col, 6)], Some(red_hub), &cfg);
        }

        // Concentrate Blue forces purely in the southern half (well west of front_col so it's
        // NOT an eastern salient, leaving the northern flank wide open for a FlankingHook!),
        // spotted by a Red Surveillance drone (genuine Red fog-of-war vision).
        let south_blue_cell = (front_col.saturating_sub(2).max(2), 1usize);
        let south_pos = sector_cell_center(south_blue_cell, &cfg);
        let _blue_south = spawn_units(
            &mut app,
            &cfg,
            Faction::Blue,
            DroneKind::HeavyCombat,
            5,
            south_pos,
        );
        {
            let mut commands = app.world_mut().commands();
            sim::map::spawn_drone(
                &mut commands,
                &cfg,
                Faction::Red,
                DroneKind::Surveillance,
                south_pos,
            );
        }
        for _ in 0..6 {
            app.update();
        }

        let op_kind = app
            .world()
            .resource::<EnemyAiState>()
            .operation
            .kind
            .clone();
        assert!(
            matches!(
                op_kind,
                OperationKind::FlankingHook {
                    hook_north: true,
                    ..
                }
            ),
            "Phase C: Southern Blue concentration with open north flank must trigger north FlankingHook, got {op_kind:?}"
        );

        // Snap Hook BG 2 units spread cleanly along the friendly (east) side of its assigned
        // northern hook sector -> must pivot to TurnInward E/W facing South!
        let hook_target_pos = {
            let bgs = app.world().resource::<BattleGroupsState>();
            let c = bgs.group(Faction::Red, 2).unwrap().hold_sector_line[0];
            sector_cell_center(c, &cfg)
        };
        {
            let world = app.world_mut();
            let mut q = world.query::<(
                &Faction,
                &sim::types::Drone,
                &mut Transform,
                &mut CombatUnit,
                Option<&sim::battle_groups::BattleGroupMember>,
            )>();
            let mut light_idx = 0usize;
            for (f, d, mut tf, mut cu, mem) in q.iter_mut(world) {
                if *f == Faction::Red && mem.is_some_and(|m| m.group_id == 2) {
                    let pos = if d.kind == DroneKind::Commander {
                        hook_target_pos + Vec2::new(140.0, 0.0)
                    } else {
                        let dy = (light_idx as f32 - 7.0) * 28.0;
                        light_idx += 1;
                        hook_target_pos + Vec2::new(18.0, dy)
                    };
                    tf.translation = pos.extend(2.0);
                    cu.on_frontline = true;
                }
            }
        }
        for _ in 0..6 {
            app.update();
        }
        let op_after = app
            .world()
            .resource::<EnemyAiState>()
            .operation
            .kind
            .clone();
        assert!(
            matches!(
                op_after,
                OperationKind::FlankingHook {
                    hook_north: true,
                    turn_inward: true,
                    ..
                }
            ),
            "Phase C: Arrived Hook BG must transition into turn_inward phase, got {op_after:?}"
        );
        let hook_res = app
            .world()
            .resource::<BattleGroupsState>()
            .resolve_group_line(Faction::Red, 2, false, Some(blue_hub), -Vec2::X, &cfg)
            .expect("Hook BG 2 Hold line should resolve");
        assert!(
            hook_res.has_horizontal && hook_res.ew_normal.y < -0.5,
            "Phase C: Northern FlankingHook turn_inward must form an E/W line facing South (-Y), got {:?}",
            hook_res.ew_normal
        );

        // =====================================================================
        // Phase D: End-to-end Hub Defense priority (`DefendHub::Critical`)
        //          When Blue troops appear right beside Red's Hub mid-FlankingHook,
        //          Red MUST abort the northern flank and rally ALL BGs to counterattack!
        // =====================================================================
        let (red_col, red_row) = sim::battle_groups::sector_cell_for_pos(red_hub, &cfg);
        let siege_cell = (red_col.saturating_sub(1), red_row);
        let siege_pos = sector_cell_center(siege_cell, &cfg);
        let _blue_siege = spawn_units(
            &mut app,
            &cfg,
            Faction::Blue,
            DroneKind::HeavyCombat,
            6,
            siege_pos,
        );
        {
            let mut commands = app.world_mut().commands();
            sim::map::spawn_drone(
                &mut commands,
                &cfg,
                Faction::Red,
                DroneKind::Surveillance,
                siege_pos,
            );
        }
        for _ in 0..6 {
            app.update();
        }
        let op_defend = app
            .world()
            .resource::<EnemyAiState>()
            .operation
            .kind
            .clone();
        assert!(
            matches!(
                op_defend,
                OperationKind::DefendHub {
                    level: sim::enemy_ai::combat::intel::HubThreatLevel::Critical,
                    ..
                }
            ),
            "Phase D: Blue force beside Red's Hub must override FlankingHook with DefendHub::Critical, got {op_defend:?}"
        );
        let bgs_def = app.world().resource::<BattleGroupsState>();
        for gid in [1u32, 2u32] {
            let cell = bgs_def.group(Faction::Red, gid).unwrap().hold_sector_line[0];
            assert!(
                cell.0 >= red_col.saturating_sub(2) && cell.1.abs_diff(red_row) <= 2,
                "Phase D: Red BG {gid} must rally near Red's Hub ({red_col}, {red_row}) instead of staying on northern lane, got {cell:?}"
            );
        }
    }
}

#[test]
fn red_ai_stays_committed_after_minor_losses_regroups_near_front_and_tasks_new_bgs() {
    use sim::battle_groups::{BattleGroupsState, sector_cell_center, sector_cell_size};
    use sim::config::{EnemyAiDifficulty, EnemyAiMode};
    use sim::enemy_ai::EnemyAiState;
    use sim::enemy_ai::combat::operations::OperationKind;
    use sim::fog::FogOfWar;
    use sim::nav::NavGrid;
    use sim::types::{CombatUnit, MovementStance, UnlimitedSupplies};

    let mut app = common::build_sim_app_with_step(200);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Spawner;
        cfg.enemy_ai.difficulty = EnemyAiDifficulty::Hard;
        cfg.enemy_ai.spawner.hard.grace_period_secs = 9999.0;
        cfg.enemy_ai.spawner.hard.advance_cooldown_secs = 1.0;
    }
    app.update();
    {
        let world = app.world_mut();
        let water_es: Vec<Entity> = world
            .query_filtered::<Entity, With<sim::types::WaterTile>>()
            .iter(world)
            .collect();
        for e in water_es {
            world.despawn(e);
        }
        world.resource_mut::<NavGrid>().refresh_timer = 999.0;
        world.resource_mut::<FogOfWar>().debug_reveal_all = true;
    }
    for _ in 0..4 {
        app.update();
    }
    let cfg = app.world().resource::<GameConfig>().clone();
    let red_hub = app
        .world()
        .resource::<sim::territory::TerritoryState>()
        .red_front
        .hub_pos
        .expect("Red Hub deployed");

    let spawn_lights = |app: &mut App, faction: Faction, count: usize, pos: Vec2| -> Vec<Entity> {
        let mut out = Vec::with_capacity(count);
        let mut commands = app.world_mut().commands();
        for i in 0..count {
            let offset = Vec2::new(0.0, (i as f32 - count as f32 * 0.5) * 10.0);
            let e = sim::map::spawn_drone(
                &mut commands,
                &cfg,
                faction,
                DroneKind::LightCombat,
                pos + offset,
            );
            let mut cu = CombatUnit::new(
                DroneKind::LightCombat,
                cfg.drones.light_combat.storage_capacity,
            );
            cu.ammo = if faction == Faction::Red {
                cu.max_ammo
            } else {
                0.0
            };
            cu.ready_to_deploy = true;
            commands.entity(e).try_insert((cu, UnlimitedSupplies));
            out.push(e);
        }
        out
    };

    let spawn_cmdrs = |app: &mut App, faction: Faction, count: usize, pos: Vec2| -> Vec<Entity> {
        let mut out = Vec::with_capacity(count);
        let mut commands = app.world_mut().commands();
        for i in 0..count {
            let offset = Vec2::new(40.0, (i as f32) * 20.0);
            let e = sim::map::spawn_drone(
                &mut commands,
                &cfg,
                faction,
                DroneKind::Commander,
                pos + offset,
            );
            let mut cu =
                CombatUnit::new(DroneKind::Commander, cfg.drones.commander.storage_capacity);
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            commands.entity(e).try_insert((cu, UnlimitedSupplies));
            out.push(e);
        }
        out
    };

    // 1. Deploy BG 1 at exact 75% threshold (15 Lights) on a forward Red corridor at col 6..=17
    {
        let mut terr = app
            .world_mut()
            .resource_mut::<sim::territory::TerritoryState>();
        let hw = terr.map_width * 0.5;
        let hh = terr.map_height * 0.5;
        let cell_sz = terr.cell_size;
        let sec_sz = sector_cell_size(&cfg);
        let cols_t = terr.cols;
        let rows_t = terr.rows;
        for c in 6usize..=17 {
            for r in 3usize..=6 {
                let center = sector_cell_center((c, r), &cfg);
                for cy in 0..rows_t {
                    let wy = (cy as f32 + 0.5) * cell_sz - hh;
                    if (wy - center.y).abs() > sec_sz.y * 0.5 {
                        continue;
                    }
                    for cx in 0..cols_t {
                        let wx = (cx as f32 + 0.5) * cell_sz - hw;
                        if (wx - center.x).abs() <= sec_sz.x * 0.5 {
                            terr.owners[cy * cols_t + cx] = Some(Faction::Red);
                        }
                    }
                }
            }
        }
        terr.sync_known_from_owners();
    }
    app.world_mut().resource_mut::<EnemyAiState>().red_front_col = Some(6);
    let max_l = cfg.battle_groups.max_light_combat;
    let ready_l = (max_l as f32 * cfg.battle_groups.spawn_new_group_threshold).ceil() as usize;
    let _red1_cmdr = spawn_cmdrs(&mut app, Faction::Red, 1, sector_cell_center((6, 4), &cfg));
    let red1 = spawn_lights(
        &mut app,
        Faction::Red,
        ready_l,
        sector_cell_center((6, 4), &cfg),
    );
    for _ in 0..6 {
        app.update();
    }
    let bg1_hold_col = app
        .world()
        .resource::<BattleGroupsState>()
        .group(Faction::Red, 1)
        .unwrap()
        .hold_sector_line[0]
        .0;
    assert!(
        bg1_hold_col <= 6,
        "BG 1 should hold forward col <= 6 (got {bg1_hold_col})"
    );
    assert!(
        app.world()
            .resource::<EnemyAiState>()
            .committed_groups
            .contains(&1),
        "BG 1 at 15 Lights must be committed"
    );

    // Put a small Blue force right in contact on BG 1's hold sector and inflict 2 casualties on
    // BG 1 (15 -> 13): BG 1 MUST stay committed and keep holding instead of fleeing!
    let bg1_contact_cell = app
        .world()
        .resource::<BattleGroupsState>()
        .group(Faction::Red, 1)
        .unwrap()
        .hold_sector_line[0];
    let _blue_contact = spawn_lights(
        &mut app,
        Faction::Blue,
        4,
        sector_cell_center(bg1_contact_cell, &cfg) + Vec2::new(-80.0, 0.0),
    );
    for &e in red1.iter().take(2) {
        app.world_mut().despawn(e);
    }
    for _ in 0..10 {
        app.update();
    }
    {
        let ai = app.world().resource::<EnemyAiState>();
        let bg1 = app
            .world()
            .resource::<BattleGroupsState>()
            .group(Faction::Red, 1)
            .unwrap();
        assert!(
            ai.committed_groups.contains(&1) && !ai.rebuilding_groups.contains(&1),
            "Committed BG 1 losing 2 Lights (15 -> 13) must stay committed and NOT flee to rebuild"
        );
        assert_eq!(bg1.stance, MovementStance::Hold);
        assert!(
            bg1.hold_sector_line[0].0 <= bg1_hold_col,
            "Committed BG 1 must stay on the frontline (got col {}, was {bg1_hold_col})",
            bg1.hold_sector_line[0].0
        );
    }

    // 2. Now shatter BG 1 (drop to 3 Lights <= SHATTERED_LIGHT_COUNT):
    //    BG 1 must regroup 2-3 sectors behind the frontline (around col 8-10), NOT all the way
    //    back at Red's Hub (col 16/17)!
    for &e in red1.iter().skip(2).take(ready_l.saturating_sub(5)) {
        app.world_mut().despawn(e);
    }
    for _ in 0..10 {
        app.update();
    }
    {
        let ai = app.world().resource::<EnemyAiState>();
        let bg1 = app
            .world()
            .resource::<BattleGroupsState>()
            .group(Faction::Red, 1)
            .unwrap();
        let rebuild_col = bg1.hold_sector_line[0].0;
        assert!(
            ai.rebuilding_groups.contains(&1),
            "Shattered BG 1 (3 Lights) must enter rebuilding_groups"
        );
        assert!(
            (7..=11).contains(&rebuild_col),
            "Shattered BG 1 should regroup safely near the frontline (cols 7..=11), not walk all the way back to Red's Hub (got col {rebuild_col})"
        );
    }

    // 3. During an active operation (FlankingHook with orders_applied == true), newly ready BG 3
    //    must immediately be tasked onto the operation's forward column instead of idling at home!
    {
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        bgs.red_groups.clear();
        bgs.next_red_id = 1;
        let world = app.world_mut();
        let to_despawn: Vec<Entity> = world
            .query_filtered::<Entity, With<CombatUnit>>()
            .iter(world)
            .collect();
        for e in to_despawn {
            world.despawn(e);
        }
        let mut ai = world.resource_mut::<EnemyAiState>();
        ai.rebuilding_groups.clear();
        ai.committed_groups.clear();
        ai.red_front_col = Some(10);
        ai.operation.switch_to(OperationKind::FlankingHook {
            hook_north: true,
            hook_col: 9,
            turn_inward: false,
        });
    }
    // Spawn 2 ready BGs (2 Commanders + `max_l + ready_l` Lights) so FlankingHook applies orders
    let _op_cmdrs = spawn_cmdrs(&mut app, Faction::Red, 2, red_hub + Vec2::new(-140.0, 0.0));
    let _op_bgs = spawn_lights(
        &mut app,
        Faction::Red,
        max_l + ready_l,
        red_hub + Vec2::new(-180.0, 0.0),
    );
    for _ in 0..6 {
        app.update();
    }
    assert!(
        app.world()
            .resource::<EnemyAiState>()
            .operation
            .orders_applied,
        "FlankingHook should have applied initial orders for BG 1 & BG 2"
    );
    // Now spawn 1 more Red Commander + `ready_l` Red Lights to form a newly ready BG 3 mid-operation
    let _bg3_cmdr = spawn_cmdrs(&mut app, Faction::Red, 1, red_hub + Vec2::new(-140.0, 0.0));
    let _bg3_lights = spawn_lights(
        &mut app,
        Faction::Red,
        ready_l,
        red_hub + Vec2::new(-180.0, 0.0),
    );
    for _ in 0..8 {
        app.update();
    }
    let bg3_col = app
        .world()
        .resource::<BattleGroupsState>()
        .group(Faction::Red, 3)
        .expect("BG 3 created")
        .hold_sector_line[0]
        .0;
    assert!(
        bg3_col <= 10,
        "Newly ready BG 3 must immediately be tasked into the active forward operation (col <= 10), not parked near Red Hub (got col {bg3_col})"
    );
}

#[test]
fn hard_ai_advances_cohesively_one_column_at_a_time_and_does_not_rush_hub_by_five_minutes() {
    use sim::battle_groups::{BattleGroupsState, sector_cell_for_pos};
    use sim::config::{EnemyAiDifficulty, EnemyAiMode};
    use sim::core::SimRng;
    use sim::enemy_ai::EnemyAiState;
    use sim::territory::TerritoryState;

    let mut app = common::build_sim_app_with_step(100);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Spawner;
        cfg.enemy_ai.difficulty = EnemyAiDifficulty::Hard;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
    }
    app.insert_resource(SimRng::from_seed(1654451892));
    app.update();

    let cfg = app.world().resource::<GameConfig>().clone();
    let blue_hub = app
        .world()
        .resource::<TerritoryState>()
        .blue_front
        .hub_pos
        .unwrap_or(Vec2::new(-cfg.map.start_x_offset, 0.0));
    let (blue_col, _) = sector_cell_for_pos(blue_hub, &cfg);

    // Run 5 full minutes (300s = 3000 ticks * 100ms) on Hard:
    // 1. Red must advance at most 1 column per step (never skipping 2 columns at a time).
    // 2. Under-strength forming BG 2 must stay staged calmly in Red's rear (col >= 14), not
    //    chasing `front_col` across the map.
    // 3. By 5:00, Red must NOT already be attacking Blue's Hub (`front_col > blue_col + 2`).
    let mut prev_front: Option<usize> = None;
    for _ in 0..3000 {
        app.update();
        let ai = app.world().resource::<EnemyAiState>();
        if let (Some(prev), Some(cur)) = (prev_front, ai.red_front_col)
            && cur < prev
        {
            assert!(
                prev - cur <= 1,
                "Red BroadFront should advance 1 column at a time instead of skipping columns ({prev} -> {cur})"
            );
        }
        prev_front = ai.red_front_col;

        let bgs = app.world().resource::<BattleGroupsState>();
        if let Some(bg2) = bgs.group(Faction::Red, 2)
            && !ai.committed_groups.contains(&2)
            && !ai.rebuilding_groups.contains(&2)
            && let Some(&(c2, _)) = bg2.hold_sector_line.first()
        {
            assert!(
                c2 >= 14,
                "Under-strength forming Red BG 2 should stay staged near Red's rear (got col {c2})"
            );
        }
    }

    let front_at_5m = app
        .world()
        .resource::<EnemyAiState>()
        .red_front_col
        .expect("Red front_col should be active by 5:00 on Hard");
    assert!(
        front_at_5m > blue_col + 2,
        "Hard AI should not already be launching an attack on Blue's Hub at 5:00 (front_col={front_at_5m}, blue_col={blue_col})"
    );
}

#[test]
fn spawner_grants_infinite_ammo_depots_and_diesel_tank_spawns_tankers_and_consumes_diesel() {
    use sim::config::{EnemyAiDifficulty, EnemyAiMode};
    use sim::types::{
        Building, CombatUnit, ExemptFromDroneCap, FluidKind, FluidStorage, Fuel, Health, Inventory,
        OverCapDisabled, Power, ResourceKind, UnlimitedPower, UnlimitedSupplies,
    };

    let mut app = common::build_sim_app_with_step(100);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.map.cliffs_enabled = false;
        cfg.enemy_ai.mode = EnemyAiMode::Spawner;
        cfg.enemy_ai.difficulty = EnemyAiDifficulty::Medium;
        cfg.enemy_ai.spawner.unlimited_ammo_and_power = true;
        cfg.enemy_ai.spawner.ammo_consumption_enabled = true;
        cfg.enemy_ai.spawner.blue_spawner_enabled = true;
        // Compress spawner timers so combat, supply, and tanker drones spawn quickly in headless test
        let med = &mut cfg.enemy_ai.spawner.medium;
        med.grace_period_secs = 1.0;
        med.light_interval_secs = 2.0;
        med.heavy_unlock_secs = 2.0;
        med.heavy_interval_secs = 4.0;
        med.artillery_unlock_secs = 2.0;
        med.artillery_interval_secs = 5.0;
        med.supply_interval_secs = 3.0;
        med.max_supply_drones = 2;
        med.tanker_interval_secs = 3.0;
        med.max_tanker_drones = 2;
    }

    // Step briefly so both factions receive their spawner base buildings
    // (Launch Station + 3 infinite Ammo Depots + 1 infinite Diesel Storage Tank)
    for _ in 0..5 {
        app.update();
    }

    let (depot_cap, tank_cap) = {
        let cfg = app.world().resource::<GameConfig>();
        (
            cfg.buildings.ammo_depot.storage_capacity,
            cfg.buildings.storage_tank.fluid_capacity,
        )
    };

    // 1. Both Red and Blue must have 3 infinite Ammo Depots + 1 infinite Diesel StorageTank
    let mut diesel_tanks: Vec<(Faction, Entity)> = Vec::new();
    for faction in [Faction::Blue, Faction::Red] {
        let mut found_kinds = Vec::new();
        let mut depot_entities = Vec::new();
        let mut found_diesel_tanks = Vec::new();
        for (e, f, b, inv, fluid_opt) in app
            .world_mut()
            .query::<(
                Entity,
                &Faction,
                &Building,
                &Inventory,
                Option<&FluidStorage>,
            )>()
            .iter(app.world())
        {
            if *f != faction {
                continue;
            }
            if b.kind == BuildingKind::AmmoDepot {
                assert!(
                    inv.infinite_supply,
                    "{faction:?} spawner AmmoDepot must have infinite_supply = true"
                );
                for ak in ResourceKind::ACTIVE_AMMO_TYPES {
                    if inv.accepts(ak) && (inv.amount(ak) - depot_cap).abs() < 0.01 {
                        found_kinds.push(ak);
                        depot_entities.push((e, ak));
                    }
                }
            } else if b.kind == BuildingKind::StorageTank
                && let Some(fs) = fluid_opt
            {
                assert!(
                    fs.infinite_supply,
                    "{faction:?} spawner Diesel StorageTank must have infinite_supply = true"
                );
                assert_eq!(fs.fluid, Some(FluidKind::Diesel));
                assert_eq!(fs.filter, Some(FluidKind::Diesel));
                assert!(
                    (fs.amount - tank_cap).abs() < 0.01,
                    "{faction:?} spawner Diesel StorageTank must start filled ({}/{tank_cap})",
                    fs.amount
                );
                found_diesel_tanks.push(e);
            }
        }
        assert_eq!(
            found_kinds.len(),
            3,
            "{faction:?} must receive exactly 3 specialized infinite AmmoDepots, got {found_kinds:?}"
        );
        assert_eq!(
            found_diesel_tanks.len(),
            1,
            "{faction:?} must receive exactly 1 infinite Diesel StorageTank, got {}",
            found_diesel_tanks.len()
        );
        diesel_tanks.push((faction, found_diesel_tanks[0]));
        for ak in ResourceKind::ACTIVE_AMMO_TYPES {
            assert!(
                found_kinds.contains(&ak),
                "{faction:?} missing infinite AmmoDepot for {ak:?}"
            );
        }

        // Pulling ammo directly from each depot must return the requested amount WITHOUT depleting it
        for (de, ak) in depot_entities {
            let mut inv = app.world_mut().get_mut::<Inventory>(de).unwrap();
            let before = inv.amount(ak);
            let taken = inv.take(ak, 75.0);
            assert!(
                (taken - 75.0).abs() < 0.01,
                "Expected to take 75.0 {ak:?} from infinite depot, got {taken}"
            );
            assert!(
                (inv.amount(ak) - before).abs() < 0.01,
                "Infinite {ak:?} depot inventory must NOT deplete on take() (before={before}, after={})",
                inv.amount(ak)
            );
        }

        // Pulling Diesel directly from the infinite StorageTank must NOT deplete it
        {
            let te = found_diesel_tanks[0];
            let mut fs = app.world_mut().get_mut::<FluidStorage>(te).unwrap();
            let before = fs.amount_of(FluidKind::Diesel);
            let taken = fs.take(FluidKind::Diesel, 120.0);
            assert!(
                (taken - 120.0).abs() < 0.01,
                "Expected to take 120.0 Diesel from infinite StorageTank, got {taken}"
            );
            assert!(
                (fs.amount_of(FluidKind::Diesel) - before).abs() < 0.01,
                "Infinite Diesel StorageTank must NOT deplete on take() (before={before}, after={})",
                fs.amount_of(FluidKind::Diesel)
            );
        }
    }

    // 2. Run 25 seconds (250 ticks * 100ms): combat units spawn, load ammo from infinite depots,
    //    Supply & Tanker drones spawn capped at 2, battery-powered LightCombat keeps UnlimitedPower,
    //    and Diesel-powered drones consume Diesel normally (without hitting drone caps).
    for _ in 0..250 {
        app.update();
    }

    for faction in [Faction::Blue, Faction::Red] {
        let mut combat_count = 0usize;
        let mut ready_count = 0usize;
        let mut supply_count = 0usize;
        let mut tanker_count = 0usize;
        let mut diesel_consumed_any = false;

        for (f, d, h, p, fl, cu, (unl_sup, unl_pwr, exempt, over_cap)) in app
            .world_mut()
            .query::<(
                &Faction,
                &Drone,
                &Health,
                Option<&Power>,
                Option<&Fuel>,
                Option<&CombatUnit>,
                (
                    Has<UnlimitedSupplies>,
                    Has<UnlimitedPower>,
                    Has<ExemptFromDroneCap>,
                    Has<OverCapDisabled>,
                ),
            )>()
            .iter(app.world())
        {
            if *f != faction || h.is_destroyed() {
                continue;
            }
            if d.kind.is_combat() {
                combat_count += 1;
                assert!(
                    !unl_sup,
                    "{faction:?} spawner combat drone must NOT have UnlimitedSupplies when ammo_consumption_enabled=true"
                );
                assert!(
                    exempt && !over_cap,
                    "{faction:?} spawner combat drone must be cap-exempt and not OverCapDisabled"
                );
                if d.kind.uses_diesel() {
                    assert!(
                        !unl_pwr,
                        "{faction:?} Diesel-powered spawner combat drone ({:?}) must NOT have UnlimitedPower",
                        d.kind
                    );
                    let fuel = fl.expect("Diesel combat drone must have Fuel component");
                    if fuel.current < fuel.max - 0.01 {
                        diesel_consumed_any = true;
                    }
                } else {
                    assert!(
                        unl_pwr,
                        "{faction:?} battery-powered LightCombat spawner drone must keep UnlimitedPower"
                    );
                    let (e_cur, e_max) = sim::types::drone_energy(p, fl);
                    assert!(
                        (e_cur - e_max).abs() < 0.01,
                        "{faction:?} LightCombat spawner drone must not drain battery ({e_cur}/{e_max})"
                    );
                }
                if let Some(c) = cu
                    && c.ready_to_deploy
                {
                    ready_count += 1;
                }
            } else if d.kind == DroneKind::Supply {
                supply_count += 1;
                assert!(
                    !unl_pwr && exempt && !over_cap,
                    "{faction:?} spawner Supply Drone must consume Diesel (no UnlimitedPower) and remain cap-exempt"
                );
                let fuel = fl.expect("Supply Drone must have Fuel component");
                if fuel.current < fuel.max - 0.01 {
                    diesel_consumed_any = true;
                }
            } else if d.kind == DroneKind::Tanker {
                tanker_count += 1;
                assert!(
                    !unl_pwr && exempt && !over_cap,
                    "{faction:?} spawner Tanker Drone must consume Diesel (no UnlimitedPower) and remain cap-exempt"
                );
                let fuel = fl.expect("Tanker Drone must have Fuel component");
                if fuel.current < fuel.max - 0.01 {
                    diesel_consumed_any = true;
                }
            }
        }

        assert!(
            combat_count >= 5,
            "{faction:?} should have spawned combat drones, got {combat_count}"
        );
        assert!(
            ready_count >= 1,
            "{faction:?} combat drones should load from infinite base Ammo Depots and become ready_to_deploy (ready={ready_count}/{combat_count})"
        );
        assert!(
            (1..=2).contains(&supply_count),
            "{faction:?} Supply Drones must spawn and stay capped at max_supply_drones=2, got {supply_count}"
        );
        assert!(
            (1..=2).contains(&tanker_count),
            "{faction:?} Tanker Drones must spawn and stay capped at max_tanker_drones=2, got {tanker_count}"
        );
        assert!(
            diesel_consumed_any,
            "{faction:?} Diesel-powered spawner drones must consume Diesel over time"
        );

        // Verify all 3 infinite Ammo Depots still remain at full capacity after loading combat & supply drones
        for (f, b, inv) in app
            .world_mut()
            .query::<(&Faction, &Building, &Inventory)>()
            .iter(app.world())
        {
            if *f == faction && b.kind == BuildingKind::AmmoDepot {
                for ak in ResourceKind::ACTIVE_AMMO_TYPES {
                    if inv.accepts(ak) {
                        assert!(
                            (inv.amount(ak) - depot_cap).abs() < 0.01,
                            "{faction:?} infinite {ak:?} depot depleted to {} (expected {depot_cap})",
                            inv.amount(ak)
                        );
                    }
                }
            }
        }
    }

    // 2b. Drain one Blue Diesel combat drone to low fuel -> a spawned Blue Tanker must load Diesel
    //     from the infinite StorageTank and refuel it in the field while the StorageTank stays 100% full!
    let target_unit = {
        let mut found = None;
        for (e, f, d, h, fl_opt) in app
            .world_mut()
            .query::<(Entity, &Faction, &Drone, &Health, Option<&mut Fuel>)>()
            .iter_mut(app.world_mut())
        {
            if *f == Faction::Blue
                && d.kind.is_combat()
                && d.kind.uses_diesel()
                && !h.is_destroyed()
                && let Some(mut fl) = fl_opt
            {
                fl.current = fl.max * 0.20;
                found = Some((e, fl.current, fl.max));
                break;
            }
        }
        found.expect("Blue should have at least one Diesel combat drone")
    };
    for _ in 0..250 {
        app.update();
        let cur = app.world().get::<Fuel>(target_unit.0).unwrap().current;
        if cur > target_unit.1 + 5.0 {
            break;
        }
    }
    let after_fuel = app.world().get::<Fuel>(target_unit.0).unwrap().current;
    assert!(
        after_fuel > target_unit.1 + 5.0,
        "Spawned Tanker must load from the infinite Diesel StorageTank and refuel low-fuel Diesel drone (before={:.1}, after={after_fuel:.1})",
        target_unit.1
    );
    for (faction, tank_e) in diesel_tanks {
        let fs = app.world().get::<FluidStorage>(tank_e).unwrap();
        assert!(
            (fs.amount_of(FluidKind::Diesel) - tank_cap).abs() < 0.01,
            "{faction:?} infinite Diesel StorageTank must remain 100% full after Tanker refueling ({}/{tank_cap})",
            fs.amount_of(FluidKind::Diesel)
        );
    }

    // 3. Verify a spawned combat drone actually consumes ammo when firing at a visible enemy
    let cfg = app.world().resource::<GameConfig>().clone();
    let duel_pos = Vec2::new(0.0, 0.0);
    let (shooter, target) = {
        let mut commands = app.world_mut().commands();
        let s = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            duel_pos,
        );
        let mut cu = CombatUnit::new(
            DroneKind::LightCombat,
            cfg.drones.light_combat.storage_capacity,
        );
        cu.ammo = cu.max_ammo;
        cu.ready_to_deploy = true;
        commands.entity(s).try_insert((cu, UnlimitedPower));

        let t = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Red,
            DroneKind::HeavyCombat,
            duel_pos + Vec2::new(120.0, 0.0),
        );
        (s, t)
    };
    app.world_mut().flush();
    // Freeze positions for a brief firing window so the Blue LightCombat fires several shots
    let max_ammo = cfg.drones.light_combat.storage_capacity;
    for _ in 0..25 {
        app.world_mut()
            .get_mut::<CombatUnit>(shooter)
            .unwrap()
            .move_target = None;
        app.world_mut()
            .get_mut::<Transform>(shooter)
            .unwrap()
            .translation = duel_pos.extend(3.5);
        app.world_mut()
            .get_mut::<Transform>(target)
            .unwrap()
            .translation = (duel_pos + Vec2::new(120.0, 0.0)).extend(3.5);
        app.update();
    }
    let remaining_ammo = app.world().get::<CombatUnit>(shooter).unwrap().ammo;
    let shooter_power = app.world().get::<Power>(shooter).unwrap();
    assert!(
        remaining_ammo < max_ammo - 1.5,
        "UnlimitedPower combat drone must consume ammo when firing (ammo={remaining_ammo}/{max_ammo})"
    );
    assert!(
        (shooter_power.current - shooter_power.max).abs() < 0.01,
        "UnlimitedPower combat drone must keep full power while consuming ammo ({}/{})",
        shooter_power.current,
        shooter_power.max
    );
}

#[test]
fn spawner_spawns_ifvs_and_capped_apcs_consuming_diesel_for_both_factions() {
    use sim::config::{EnemyAiDifficulty, EnemyAiMode};
    use sim::types::*;

    let mut app = common::build_sim_app_with_step(100);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Spawner;
        cfg.enemy_ai.difficulty = EnemyAiDifficulty::Hard;
        cfg.enemy_ai.spawner.blue_spawner_enabled = true;
        cfg.enemy_ai.spawner.unlimited_ammo_and_power = true;
        cfg.enemy_ai.spawner.ammo_consumption_enabled = true;
        cfg.enemy_ai.spawner.hard.grace_period_secs = 0.0;
        cfg.enemy_ai.spawner.hard.ifv_unlock_secs = 2.0;
        cfg.enemy_ai.spawner.hard.ifv_interval_secs = 3.0;
        cfg.enemy_ai.spawner.hard.apc_interval_secs = 2.0;
        cfg.enemy_ai.spawner.hard.max_apc_drones = 2;
        cfg.map.cliffs_enabled = false;
        cfg.map.rivers_enabled = false;
    }

    // Advance 12s of sim time -> enough for IFVs & capped APCs to spawn for both factions
    for _ in 0..120 {
        app.update();
    }

    for faction in [Faction::Red, Faction::Blue] {
        let mut ifv_count = 0usize;
        let mut apc_count = 0usize;
        for (f, d, h, fuel_opt, has_up, has_exempt) in app
            .world_mut()
            .query::<(
                &Faction,
                &Drone,
                &Health,
                Option<&Fuel>,
                Has<UnlimitedPower>,
                Has<ExemptFromDroneCap>,
            )>()
            .iter(app.world())
        {
            if *f != faction || h.is_destroyed() {
                continue;
            }
            if d.kind == DroneKind::Ifv {
                ifv_count += 1;
                assert!(fuel_opt.is_some(), "Spawned IFV must use Diesel Fuel");
                assert!(
                    !has_up && has_exempt,
                    "Spawner IFV must consume Diesel (no UnlimitedPower) and remain cap-exempt"
                );
            } else if d.kind == DroneKind::Apc {
                apc_count += 1;
                assert!(fuel_opt.is_some(), "Spawned APC must use Diesel Fuel");
                assert!(
                    !has_up && has_exempt,
                    "Spawner APC must consume Diesel (no UnlimitedPower) and remain cap-exempt"
                );
            }
        }
        assert!(
            ifv_count >= 2,
            "{faction:?} spawner must spawn IFV combat drones (got {ifv_count})"
        );
        assert_eq!(
            apc_count, 2,
            "{faction:?} spawner must spawn APC support drones capped at max_apc_drones=2 (got {apc_count})"
        );
    }
}

#[test]
fn medium_ai_commits_and_advances_forward_before_fifteen_minutes() {
    use sim::battle_groups::{BattleGroupsState, sector_cell_for_pos};
    use sim::config::{EnemyAiDifficulty, EnemyAiMode};
    use sim::core::SimRng;
    use sim::enemy_ai::EnemyAiState;
    use sim::territory::TerritoryState;

    let mut app = common::build_sim_app_with_step(200);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.enemy_ai.mode = EnemyAiMode::Spawner;
        cfg.enemy_ai.difficulty = EnemyAiDifficulty::Medium;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
        cfg.map.cliffs_enabled = false;
        cfg.map.rivers_enabled = false;
    }
    app.insert_resource(SimRng::from_seed(1332717750));
    for _ in 0..4 {
        app.update();
    }

    let cfg = app.world().resource::<GameConfig>().clone();
    let red_hub = app
        .world()
        .resource::<TerritoryState>()
        .red_front
        .hub_pos
        .expect("Red Hub should be deployed");
    let (red_hub_col, _) = sector_cell_for_pos(red_hub, &cfg);

    // Run 15 full minutes (900s = 4500 ticks * 200ms) on Medium:
    // Red must NOT dilute its Lights across 7-8 half-empty BGs and stall on its home column;
    // it must commit BG 1, spawn BG 2 once BG 1 is ready, and advance its frontline multiple
    // columns West well before 15 minutes!
    let mut initial_front_col: Option<usize> = None;
    for _ in 0..4500 {
        app.update();
        if initial_front_col.is_none() {
            initial_front_col = app.world().resource::<EnemyAiState>().red_front_col;
        }
    }

    let ai = app.world().resource::<EnemyAiState>();
    let bgs = app.world().resource::<BattleGroupsState>();
    let start_col = initial_front_col.unwrap_or(red_hub_col.saturating_sub(1));
    let end_col = ai
        .red_front_col
        .expect("Medium Red AI must have an active red_front_col");
    assert!(
        !ai.committed_groups.is_empty(),
        "Medium Red AI must commit at least one Battle Group well before 15:00 (groups={:?})",
        bgs.groups(Faction::Red)
            .iter()
            .map(|g| (g.id, g.light_count))
            .collect::<Vec<_>>()
    );
    assert!(
        bgs.groups(Faction::Red).len() >= 2,
        "Medium Red AI should form BG 2 after BG 1 reaches commit strength"
    );
    assert!(
        end_col + 2 <= start_col,
        "Medium Red AI must actively advance at least 2 columns West by 15:00 instead of stalling on its home column (start_col={start_col}, end_col={end_col})"
    );
}

#[test]
fn red_ai_forms_complete_row_coverage_across_front_and_during_operations() {
    use sim::battle_groups::{BattleGroupsState, sector_cell_center, sector_grid_dims};
    use sim::config::{EnemyAiDifficulty, EnemyAiMode};
    use sim::core::SimRng;
    use sim::enemy_ai::EnemyAiState;
    use sim::enemy_ai::combat::operations::OperationKind;
    use sim::types::{CombatUnit, UnlimitedSupplies};
    use std::collections::HashSet;

    let mut app = common::build_sim_app_with_step(200);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.map.cliffs_enabled = false;
        cfg.map.rivers_enabled = false;
        cfg.enemy_ai.mode = EnemyAiMode::Spawner;
        cfg.enemy_ai.difficulty = EnemyAiDifficulty::Hard;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
        cfg.enemy_ai.spawner.hard.grace_period_secs = 9999.0;
        cfg.enemy_ai.spawner.hard.advance_cooldown_secs = 10.0;
    }
    app.insert_resource(SimRng::from_seed(424242));
    for _ in 0..4 {
        app.update();
    }
    // Clear lakes near Red's initial frontline so every row is dry and testable
    let cfg = app.world().resource::<GameConfig>().clone();
    let red_hub = app
        .world()
        .resource::<sim::territory::TerritoryState>()
        .red_front
        .hub_pos
        .expect("Red Hub should be deployed");
    let (_, rows) = sector_grid_dims(&cfg);
    common::clear_procedural_terrain_near(&mut app, red_hub + Vec2::new(-900.0, 0.0), 7500.0);
    app.update();

    // Spawn 6 full-strength Red BGs (6 Commanders + 6 * 22 Lights)
    let lights_per_bg = 22usize;
    {
        let mut commands = app.world_mut().commands();
        for i in 0..6 {
            let base = red_hub + Vec2::new(-180.0, (i as f32 - 2.5) * 90.0);
            let ce = sim::map::spawn_drone(
                &mut commands,
                &cfg,
                Faction::Red,
                DroneKind::Commander,
                base,
            );
            let mut ccu =
                CombatUnit::new(DroneKind::Commander, cfg.drones.commander.storage_capacity);
            ccu.ammo = ccu.max_ammo;
            ccu.ready_to_deploy = true;
            commands.entity(ce).try_insert((ccu, UnlimitedSupplies));

            for j in 0..lights_per_bg {
                let le = sim::map::spawn_drone(
                    &mut commands,
                    &cfg,
                    Faction::Red,
                    DroneKind::LightCombat,
                    base + Vec2::new(-40.0, (j as f32 - 11.0) * 6.0),
                );
                let mut lcu = CombatUnit::new(
                    DroneKind::LightCombat,
                    cfg.drones.light_combat.storage_capacity,
                );
                lcu.ammo = lcu.max_ammo;
                lcu.ready_to_deploy = true;
                commands.entity(le).try_insert((lcu, UnlimitedSupplies));
            }
        }
    }
    for _ in 0..12 {
        app.update();
    }

    // 1. In BroadFront with 6 ready BGs on a 12-row map, EVERY single row 0..rows must be
    //    covered by a distinct BG with zero gaps and zero duplicate row stacking!
    let (covered_rows, row_hits) = {
        let bgs = app.world().resource::<BattleGroupsState>();
        let mut covered = HashSet::new();
        let mut hits = vec![0usize; rows];
        for g in bgs.groups(Faction::Red) {
            assert!(
                g.has_hold_sector_line(),
                "Ready Red BG {} must have a Hold line",
                g.id
            );
            let mut local_rows = HashSet::new();
            for &(_, r) in &g.hold_sector_line {
                covered.insert(r);
                if local_rows.insert(r) {
                    hits[r] += 1;
                }
            }
        }
        (covered, hits)
    };
    assert_eq!(
        covered_rows.len(),
        rows,
        "6 ready Red BGs must cover all {rows} sector rows with no gaps (covered={covered_rows:?})"
    );
    assert!(
        row_hits.iter().all(|&h| h == 1),
        "6 ready Red BGs on a {rows}-row front must not stack behind each other leaving gaps (row_hits={row_hits:?})"
    );

    // 2. Even during an active FlankingHook offensive operation with 6 ready BGs, the non-hook
    //    screen BGs must keep the rest of the front sealed instead of abandoning the interior!
    let front_col = app
        .world()
        .resource::<EnemyAiState>()
        .red_front_col
        .expect("red_front_col active");
    {
        let mut ai = app.world_mut().resource_mut::<EnemyAiState>();
        ai.operation.switch_to(OperationKind::FlankingHook {
            hook_north: true,
            hook_col: front_col.saturating_sub(1),
            turn_inward: false,
        });
    }
    // Snap a small Blue force in center so FlankingHook stays active
    let center_pos = sector_cell_center((front_col.saturating_sub(1), rows / 2), &cfg);
    {
        let mut commands = app.world_mut().commands();
        for i in 0..8 {
            let e = sim::map::spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::LightCombat,
                center_pos + Vec2::new(0.0, (i as f32 - 3.5) * 14.0),
            );
            let mut cu = CombatUnit::new(
                DroneKind::LightCombat,
                cfg.drones.light_combat.storage_capacity,
            );
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            commands.entity(e).try_insert((cu, UnlimitedSupplies));
        }
    }
    for _ in 0..6 {
        app.update();
    }
    let op_covered: HashSet<usize> = app
        .world()
        .resource::<BattleGroupsState>()
        .groups(Faction::Red)
        .iter()
        .flat_map(|g| g.hold_sector_line.iter().map(|&(_, r)| r))
        .collect();
    assert!(
        op_covered.len() >= rows.saturating_sub(1),
        "During a 6-BG FlankingHook, screen BGs must still cover the interior front instead of leaving giant gaps (covered {}/{rows}: {op_covered:?})",
        op_covered.len()
    );
}

#[test]
fn red_ai_brings_trailing_bgs_forward_into_neutral_territory_behind_a_push() {
    use sim::battle_groups::{BattleGroupsState, sector_cell_center, sector_grid_dims};
    use sim::config::{EnemyAiDifficulty, EnemyAiMode};
    use sim::core::SimRng;
    use sim::enemy_ai::EnemyAiState;
    use sim::types::{CombatUnit, UnlimitedSupplies};

    let mut app = common::build_sim_app_with_step(200);
    {
        let mut cfg = app.world_mut().resource_mut::<GameConfig>();
        cfg.map.cliffs_enabled = false;
        cfg.map.rivers_enabled = false;
        cfg.enemy_ai.mode = EnemyAiMode::Spawner;
        cfg.enemy_ai.difficulty = EnemyAiDifficulty::Hard;
        cfg.enemy_ai.spawner.blue_spawner_enabled = false;
        cfg.enemy_ai.spawner.hard.grace_period_secs = 9999.0;
        cfg.enemy_ai.spawner.hard.advance_cooldown_secs = 4.0;
    }
    app.insert_resource(SimRng::from_seed(9001));
    for _ in 0..4 {
        app.update();
    }

    let cfg = app.world().resource::<GameConfig>().clone();
    let red_hub = app
        .world()
        .resource::<sim::territory::TerritoryState>()
        .red_front
        .hub_pos
        .expect("Red Hub deployed");
    let (_, rows) = sector_grid_dims(&cfg);
    common::clear_procedural_terrain_near(&mut app, red_hub + Vec2::new(-1200.0, 0.0), 7500.0);
    app.update();

    // Spawn 4 ready Red BGs (covering all 12 rows at 3 rows each)
    {
        let mut commands = app.world_mut().commands();
        for i in 0..4 {
            let base = red_hub + Vec2::new(-180.0, (i as f32 - 1.5) * 100.0);
            let ce = sim::map::spawn_drone(
                &mut commands,
                &cfg,
                Faction::Red,
                DroneKind::Commander,
                base,
            );
            let mut ccu =
                CombatUnit::new(DroneKind::Commander, cfg.drones.commander.storage_capacity);
            ccu.ammo = ccu.max_ammo;
            ccu.ready_to_deploy = true;
            commands.entity(ce).try_insert((ccu, UnlimitedSupplies));

            for j in 0..22 {
                let le = sim::map::spawn_drone(
                    &mut commands,
                    &cfg,
                    Faction::Red,
                    DroneKind::LightCombat,
                    base + Vec2::new(-35.0, (j as f32 - 10.0) * 6.0),
                );
                let mut lcu = CombatUnit::new(
                    DroneKind::LightCombat,
                    cfg.drones.light_combat.storage_capacity,
                );
                lcu.ammo = lcu.max_ammo;
                lcu.ready_to_deploy = true;
                commands.entity(le).try_insert((lcu, UnlimitedSupplies));
            }
        }
    }
    for _ in 0..10 {
        app.update();
    }

    // Push BG 1 two columns West into neutral territory while leaving BGs 2..=4 back on `start_col`
    let start_col = app
        .world()
        .resource::<EnemyAiState>()
        .red_front_col
        .expect("red_front_col active");
    let lead_col = start_col.saturating_sub(2);
    {
        let mut bgs = app.world_mut().resource_mut::<BattleGroupsState>();
        let bg1_rows: Vec<usize> = bgs
            .group(Faction::Red, 1)
            .unwrap()
            .hold_sector_line
            .iter()
            .map(|&(_, r)| r)
            .collect();
        let pushed_cells: Vec<(usize, usize)> = bg1_rows.iter().map(|&r| (lead_col, r)).collect();
        bgs.set_group_hold_line(Faction::Red, 1, pushed_cells, Some(red_hub), &cfg);
    }

    // Snap trailing BGs 2..=4 spread cleanly along their Hold lines (with Commanders behind)
    // so they count as arrived on the next AI decision tick, while BG 1 stays en-route.
    {
        let hold_lines: std::collections::HashMap<u32, Vec<(usize, usize)>> = app
            .world()
            .resource::<BattleGroupsState>()
            .groups(Faction::Red)
            .iter()
            .filter(|g| g.id != 1)
            .map(|g| (g.id, g.hold_sector_line.clone()))
            .collect();
        let mut light_counts: std::collections::HashMap<u32, usize> =
            std::collections::HashMap::new();
        let world = app.world_mut();
        let mut q = world.query::<(
            &Faction,
            &sim::types::Drone,
            &mut Transform,
            &mut CombatUnit,
            Option<&sim::battle_groups::BattleGroupMember>,
        )>();
        for (f, d, mut tf, mut cu, mem) in q.iter_mut(world) {
            if *f == Faction::Red
                && let Some(m) = mem
                && let Some(cells) = hold_lines.get(&m.group_id)
                && !cells.is_empty()
            {
                let first_p = sector_cell_center(cells[0], &cfg);
                let last_p = sector_cell_center(*cells.last().unwrap(), &cfg);
                let pos = if d.kind == DroneKind::Commander {
                    (first_p + last_p) * 0.5 + Vec2::new(140.0, 0.0)
                } else {
                    let idx = light_counts.entry(m.group_id).or_insert(0);
                    let t = (*idx as f32 + 0.5) / 22.0;
                    *idx += 1;
                    first_p.lerp(last_p, t)
                };
                tf.translation = pos.extend(2.0);
                cu.on_frontline = true;
            }
        }
    }
    // Keep red_advance_cooldown high so neutral-territory catch-up (not just quorum) brings them up,
    // and trigger the AI decision tick immediately!
    {
        let mut ai = app.world_mut().resource_mut::<EnemyAiState>();
        ai.red_advance_cooldown = 30.0;
        ai.front_strategy.catchup_cooldown = 0.0;
        ai.combat_ai_timer = 1.0;
    }

    for _ in 0..4 {
        app.update();
    }

    let bg_summary: Vec<_> = app
        .world()
        .resource::<BattleGroupsState>()
        .groups(Faction::Red)
        .iter()
        .map(|g| {
            (
                g.id,
                g.hold_sector_line.clone(),
                g.retreat_sector_line.clone(),
            )
        })
        .collect();
    let trailing_advanced = app
        .world()
        .resource::<BattleGroupsState>()
        .groups(Faction::Red)
        .iter()
        .filter(|g| g.id != 1)
        .filter(|g| {
            g.hold_sector_line
                .first()
                .is_some_and(|&(c, _)| c < start_col)
        })
        .count();
    assert_eq!(
        trailing_advanced, 3,
        "All 3 trailing Red BGs behind a push into neutral territory must be brought forward (advanced={trailing_advanced}/3, start_col={start_col}, rows={rows}, bgs={bg_summary:?})"
    );
}

#[test]
fn red_ai_varies_front_strategy_and_early_row_priorities_across_matches() {
    use sim::battle_groups::sector_grid_dims;
    use sim::core::SimRng;
    use sim::enemy_ai::combat::frontline::{FrontAdvanceStyle, FrontStrategy};
    use std::collections::HashSet;

    let cfg = GameConfig::load_from_disk();
    let (_, rows) = sector_grid_dims(&cfg);
    let center_row = rows / 2;

    let mut seen_styles: HashSet<FrontAdvanceStyle> = HashSet::new();
    let mut seen_opening_priorities: HashSet<Vec<usize>> = HashSet::new();
    let mut seen_push_rows: HashSet<usize> = HashSet::new();

    for seed in 1..=48u64 {
        let mut rng = SimRng::from_seed(seed * 7919 + 13);
        let mut strat = FrontStrategy::default();
        strat.ensure_initialized(rows, center_row, &mut rng);
        seen_styles.insert(strat.style);
        seen_opening_priorities.insert(strat.row_priority.iter().take(4).copied().collect());
        seen_push_rows.insert(strat.active_push_row);
    }

    assert_eq!(
        seen_styles.len(),
        FrontAdvanceStyle::ALL.len(),
        "Match seeds must sample all {} FrontAdvanceStyle variants, got {seen_styles:?}",
        FrontAdvanceStyle::ALL.len()
    );
    assert!(
        seen_opening_priorities.len() >= 16,
        "Early-game row priorities must vary substantially across matches (got only {} distinct openings)",
        seen_opening_priorities.len()
    );
    assert!(
        seen_push_rows.len() >= (rows / 2).max(4),
        "Active push row focus must vary across the vertical front from match to match (got {seen_push_rows:?})"
    );
}
