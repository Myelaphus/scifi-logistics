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
fn enemy_ai_bootstraps_economy_and_produces_light_combat_drones() {
    let mut app = common::build_sim_app();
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
                    "{:?}(m={:.0},sm={:.0},sc={:.0},bp={:.0},eff={:.2},rec={:?})",
                    b.kind,
                    inv.amount(sim::types::ResourceKind::Metal),
                    inv.amount(sim::types::ResourceKind::ScrapMetal),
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

    // Continue to 280s total game time (accounts for WaterPump + Pipes + Wood + PowerPole + LightAmmo bootstrap)
    for _ in 0..1600 {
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
    use sim::types::{
        FactoryRecipe, FactoryState, Inventory, MovementStance, PerimeterFormation, ResourceKind,
    };

    let mut app = common::build_sim_app();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(200),
    ));
    app.update();

    // 1. Both factions default to Arc formation and Hold stance
    {
        let terr = app.world().resource::<sim::territory::TerritoryState>();
        assert_eq!(terr.red_front.formation, PerimeterFormation::Arc);
        assert_eq!(terr.blue_front.formation, PerimeterFormation::Arc);
        assert_eq!(terr.blue_front.stance, MovementStance::Hold);
    }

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

    // Supply Armor Plates -> Heavy Combat drone builds and consumes both Metal and Armor Plates
    app.world_mut()
        .entity_mut(fac)
        .get_mut::<Inventory>()
        .unwrap()
        .add_unfiltered(
            ResourceKind::ArmorPlate,
            cfg.drones.heavy_combat.armor_plate_cost,
        );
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
fn destroyed_and_finished_construction_site_does_not_double_despawn() {
    let mut app = common::build_sim_app();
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
            sim::map::spawn_scrap_heap(&mut commands, &cfg, base + Vec2::new(-120.0, 0.0), 1000.0);
        let on =
            sim::map::spawn_ore_deposit(&mut commands, &cfg, base + Vec2::new(220.0, 0.0), 1000.0);
        let hs = sim::map::spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Harvester,
            base + Vec2::new(-100.0, 0.0),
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
            base + Vec2::new(-40.0, 0.0),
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

    // Despawn all non-Hub Blue gatherers/workers before measuring exact RecyclingPlant conversion counts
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

    // 2. Test RecyclingPlant probabilistic conversion: 100% ScrapMetal, 25% BatteryPack, 5% LightAmmo per scrap
    let mut total_scrap_metal = 0.0_f32;
    let mut total_battery_packs = 0.0_f32;
    let mut total_light_ammo = 0.0_f32;
    for _batch in 0..8 {
        // Feed 40 scrap each batch, drain outputs after processing (320 total scrap => 320 scrap metal, ~80 packs, ~16 light ammo)
        {
            let mut inv = app.world_mut().entity_mut(rp);
            let mut inv = inv.get_mut::<Inventory>().unwrap();
            inv.take(ResourceKind::Scrap, 999.0);
            inv.take(ResourceKind::ScrapMetal, 999.0);
            inv.take(ResourceKind::BatteryPack, 999.0);
            inv.take(ResourceKind::LightAmmo, 999.0);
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
        total_light_ammo += inv.amount(ResourceKind::LightAmmo);
    }
    assert!(
        (total_scrap_metal - 320.0).abs() < 0.1,
        "RecyclingPlant should yield 100% ScrapMetal per scrap (expected 320, got {total_scrap_metal:.1})"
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
        app.world()
            .entity(scrap_heap)
            .get::<ScrapHeap>()
            .unwrap()
            .remaining
            < 1000.0
    );
}

#[test]
fn enemy_ai_specializes_buildings_and_scales_without_caps() {
    use sim::types::{Building, Inventory, ResourceKind};

    let mut app = common::build_sim_app();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.update();

    // Run ~16.7 minutes of simulated game time (10000 steps @ 0.1s; accounts for WaterPump/Pipe/PowerPole/Wood & 0-LightAmmo bootstrap)
    for _ in 0..10000 {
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
                    !inv.accepts(ResourceKind::Ore)
                        && !inv.accepts(ResourceKind::Scrap)
                        && !inv.accepts(ResourceKind::ScrapMetal),
                    "Red Warehouses must exclude raw Ore/Scrap/ScrapMetal"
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
        "Red AI should sustain strong LightCombat production without deadlocking (got {red_lights}); factories: {:?}",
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
