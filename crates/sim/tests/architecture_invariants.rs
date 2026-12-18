mod common;

use bevy::prelude::*;
use sim::buildings::recipes::{ProductionRecipe, RecipeInput, RecipeOutput};
use sim::config::GameConfig;
use sim::core::SimRng;
use sim::map::PlacementObstacles;
use sim::spatial::{SpatialBuilding, SpatialDrone, SpatialIndex};
use sim::types::*;

#[test]
fn carried_by_relationship_auto_maintains_carrying_target() {
    let mut world = World::new();
    let hauler = world.spawn_empty().id();
    let unit = world.spawn(CarriedBy(hauler)).id();

    // Bevy 0.20 relationship automatically populates `Carrying` on the hauler
    let carrying = world
        .get::<Carrying>(hauler)
        .expect("Hauler should automatically receive Carrying component");
    assert_eq!(carrying.entities(), &[unit]);

    // Despawning the carried unit automatically cleans up `Carrying` on the hauler
    world.despawn(unit);
    assert!(
        world
            .get::<Carrying>(hauler)
            .is_none_or(|c| c.entities().is_empty()),
        "Despawning carried unit should automatically clear Carrying relationship"
    );
}

#[test]
fn spatial_index_queries_nearby_drones_and_buildings() {
    let mut index = SpatialIndex::new(96.0);
    let e_near = Entity::from_raw_u32(1).unwrap();
    let e_far = Entity::from_raw_u32(2).unwrap();
    let b_near = Entity::from_raw_u32(3).unwrap();

    index.insert_drone(SpatialDrone {
        entity: e_near,
        faction: Faction::Red,
        pos: Vec2::new(10.0, 20.0),
        velocity: Vec2::ZERO,
        radius: 12.0,
        mass: 2.0,
        is_immovable: false,
        is_hub_building: false,
        is_trenched: false,
        is_aerial: false,
        bg_group_id: None,
    });
    index.insert_drone(SpatialDrone {
        entity: e_far,
        faction: Faction::Red,
        pos: Vec2::new(900.0, 900.0),
        velocity: Vec2::ZERO,
        radius: 12.0,
        mass: 2.0,
        is_immovable: false,
        is_hub_building: false,
        is_trenched: false,
        is_aerial: false,
        bg_group_id: None,
    });
    index.insert_building(SpatialBuilding {
        entity: b_near,
        faction: Faction::Red,
        kind: BuildingKind::Factory,
        pos: Vec2::new(40.0, 10.0),
        radius: 40.0,
        half_extents: Vec2::new(40.0, 40.0),
    });

    let mut found_drones = Vec::new();
    index.for_each_drone_near(Vec2::ZERO, 50.0, |d| found_drones.push(d.entity));
    assert_eq!(found_drones, vec![e_near]);

    let mut found_bldgs = Vec::new();
    index.for_each_building_near(Vec2::ZERO, 50.0, |b| found_bldgs.push(b.entity));
    assert_eq!(found_bldgs, vec![b_near]);
}

#[test]
fn data_driven_recipe_engine_handles_deterministic_and_probabilistic_batches() {
    let mut rng = SimRng::from_seed(12345);
    let inputs = [RecipeInput::Exact(ResourceKind::Scrap, 2.0)];
    let outputs = [
        RecipeOutput::per_unit_chance(ResourceKind::Metal, 2, 1.0),
        RecipeOutput::per_unit_chance(ResourceKind::BatteryPack, 2, 0.5),
    ];
    let recipe = ProductionRecipe {
        inputs: &inputs,
        outputs: &outputs,
        duration: 1.0,
    };

    let mut inv = Inventory::new_producer(ResourceKind::Scrap, 20.0, 40.0);
    inv.add_unfiltered(ResourceKind::Scrap, 10.0);
    let mut progress = 0.0;
    let batches = recipe.tick(&mut progress, &mut inv, 3.0, 1.0, &mut rng);

    assert_eq!(batches, 3);
    assert!((inv.amount(ResourceKind::Scrap) - 4.0).abs() < 0.01);
    assert!((inv.amount(ResourceKind::Metal) - 6.0).abs() < 0.01);
}

#[test]
fn placement_obstacles_validator_checks_buildings_and_trenches() {
    let cfg = GameConfig::load_from_disk();
    let mut obs = PlacementObstacles::default();
    obs.circles
        .push((Vec2::new(0.0, 0.0), cfg.map.ore_deposit_radius));
    obs.boxes.push((
        Vec2::new(200.0, 0.0),
        BuildingKind::Warehouse.half_extents(&cfg),
    ));

    assert!(!obs.can_place_building(Vec2::new(0.0, 0.0), BuildingKind::Smelter, &cfg));
    assert!(!obs.can_place_building(Vec2::new(200.0, 0.0), BuildingKind::Smelter, &cfg));
    assert!(obs.can_place_building(Vec2::new(500.0, 500.0), BuildingKind::Smelter, &cfg));
    assert!(!obs.can_place_trench(Vec2::new(0.0, 0.0), &cfg));
    assert!(obs.can_place_trench(Vec2::new(500.0, 500.0), &cfg));
}

#[test]
fn seeded_sim_is_deterministic_across_independent_runs() {
    let run_with_seed = |seed: u64| -> (usize, usize, f32) {
        let mut app = common::build_sim_app();
        app.insert_resource(SimRng::from_seed(seed));
        app.update();
        for _ in 0..200 {
            app.update();
        }
        let world = app.world_mut();
        let drones = world.query::<&Drone>().iter(world).count();
        let bldgs = world.query::<&Building>().iter(world).count();
        let total_metal: f32 = world
            .query::<&Inventory>()
            .iter(world)
            .map(|i| i.amount(ResourceKind::Metal))
            .sum();
        (drones, bldgs, total_metal)
    };

    let run_a = run_with_seed(999_001);
    let run_b = run_with_seed(999_001);
    assert_eq!(
        run_a.0, run_b.0,
        "Drone count must be identical for same seed"
    );
    assert_eq!(
        run_a.1, run_b.1,
        "Building count must be identical for same seed"
    );
    assert!(
        (run_a.2 - run_b.2).abs() < 0.001,
        "Total Metal must be identical for same seed: {} vs {}",
        run_a.2,
        run_b.2
    );
}
