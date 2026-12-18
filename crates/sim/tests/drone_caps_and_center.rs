mod common;

use bevy::prelude::*;
use sim::config::GameConfig;
use sim::fog::FogOfWar;
use sim::map::{
    build_grid_to_world, spawn_completed_building, spawn_completed_pipe,
    spawn_completed_power_pole, spawn_completed_water_pump, spawn_drone,
};
use sim::power::PowerSummary;
use sim::types::*;
use sim::water::spawn_water_body;

fn step(app: &mut App, ticks: usize) {
    for _ in 0..ticks {
        app.update();
    }
}

fn clear_non_hub_entities(app: &mut App) {
    let to_despawn: Vec<Entity> = app
        .world_mut()
        .query_filtered::<Entity, (
            Or<(
                With<Drone>,
                With<Building>,
                With<ConstructionSite>,
                With<ResourcePile>,
            )>,
            Without<HubState>,
        )>()
        .iter(app.world())
        .collect();
    for e in to_despawn {
        app.world_mut().entity_mut(e).despawn();
    }
    app.world_mut().resource_mut::<FogOfWar>().debug_reveal_all = true;
}

/// Spawns a self-sufficient Blue PowerPlant (with lake + WaterPump + Pipe + Wood) and PowerPole
/// covering `center` so powered buildings near `center` run at 100% efficiency.
fn spawn_power_grid_near(app: &mut App, cfg: &GameConfig, center: Vec2) -> (Entity, Entity) {
    let g = cfg.map.build_grid_size;
    let base_gx = (center.x / g).floor() as i32;
    let base_gy = (center.y / g).floor() as i32;

    // 4-tile lake just east of pump
    let lake_cells = vec![
        (base_gx + 5, base_gy),
        (base_gx + 6, base_gy),
        (base_gx + 5, base_gy + 1),
        (base_gx + 6, base_gy + 1),
    ];
    let (pp, pole) = app
        .world_mut()
        .resource_scope(|world, mut water_bodies: Mut<WaterBodies>| {
            let mut commands = world.commands();
            let body_id =
                spawn_water_body(&mut commands, cfg, &mut water_bodies, &lake_cells, 5000.0);
            // WaterPump straddles land (base_gx+4, base_gy) and water (base_gx+5, base_gy)
            let _wp = spawn_completed_water_pump(
                &mut commands,
                cfg,
                Faction::Blue,
                WaterPumpState::new((base_gx + 4, base_gy), (base_gx + 5, base_gy), body_id),
            );
            // Pipe connecting pump to PowerPlant (3x2) centered at (base_gx+1.5, base_gy+0.5)
            let _pipe =
                spawn_completed_pipe(&mut commands, cfg, Faction::Blue, (base_gx + 3, base_gy));
            let pp_pos = Vec2::new((base_gx as f32 + 1.5) * g, (base_gy as f32 + 0.5) * g);
            let pp = spawn_completed_building(
                &mut commands,
                cfg,
                Faction::Blue,
                BuildingKind::PowerPlant,
                pp_pos,
            );
            let pole = spawn_completed_power_pole(
                &mut commands,
                cfg,
                Faction::Blue,
                PowerPoleNode::new((base_gx - 1, base_gy), Vec::new()),
            );
            (pp, pole)
        });
    app.world_mut().flush();
    app.world_mut()
        .get_mut::<Inventory>(pp)
        .unwrap()
        .add_unfiltered(ResourceKind::Wood, 60.0);
    (pp, pole)
}

#[test]
fn hub_provides_base_caps_and_dynamic_modifiers_gate_production_and_overcap_disabling() {
    let mut app = common::build_sim_app();
    app.update();
    clear_non_hub_entities(&mut app);
    step(&mut app, 2);

    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;

    // 1. Verify base caps provided by Blue Hub match config.toml
    {
        let caps = app.world().resource::<DroneCapState>();
        assert_eq!(
            caps.cap(Faction::Blue, DroneCategory::Worker),
            cfg.drone_caps.hub_worker
        );
        assert_eq!(
            caps.cap(Faction::Blue, DroneCategory::Combat),
            cfg.drone_caps.hub_combat
        );
        assert_eq!(
            caps.cap(Faction::Blue, DroneCategory::Support),
            cfg.drone_caps.hub_support
        );
        assert_eq!(
            caps.cap(Faction::Blue, DroneCategory::Aerial),
            cfg.drone_caps.hub_aerial
        );
    }

    // Deploy Blue Hub and fill Worker cap to 10/10
    let blue_hub = app
        .world_mut()
        .query_filtered::<(Entity, &Faction), With<HubState>>()
        .iter(app.world())
        .find(|(_, f)| **f == Faction::Blue)
        .map(|(e, _)| e)
        .unwrap();
    app.world_mut().get_mut::<HubState>(blue_hub).unwrap().mode = HubMode::Building;
    let hub_pos = app
        .world()
        .entity(blue_hub)
        .get::<Transform>()
        .unwrap()
        .translation
        .truncate();

    let mut workers = Vec::new();
    {
        let mut commands = app.world_mut().commands();
        for i in 0..cfg.drone_caps.hub_worker {
            let w = spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::Worker,
                hub_pos + Vec2::new(g * 2.5 + (i as f32) * 18.0, -g * 2.0),
            );
            workers.push(w);
        }
    }
    app.world_mut().flush();
    step(&mut app, 2);

    assert_eq!(
        app.world()
            .resource::<DroneCapState>()
            .used(Faction::Blue, DroneCategory::Worker),
        10
    );
    assert!(
        !app.world()
            .resource::<DroneCapState>()
            .has_room(Faction::Blue, DroneCategory::Worker)
    );

    // 2. Queue an 11th Worker in Hub: Hub must NOT spawn it while Worker cap is full
    {
        let mut hstate = app.world_mut().get_mut::<HubState>(blue_hub).unwrap();
        hstate.build_queue.push_back(DroneKind::Worker);
    }
    step(&mut app, 220);
    let worker_count_at_cap = app
        .world_mut()
        .query::<(&Faction, &Drone, &Health)>()
        .iter(app.world())
        .filter(|(f, d, h)| {
            **f == Faction::Blue
                && d.kind.category() == Some(DroneCategory::Worker)
                && !h.is_destroyed()
        })
        .count();
    assert_eq!(
        worker_count_at_cap, 10,
        "Hub must not spawn a Worker above the 10-worker cap"
    );

    // 3. Dynamically subtract 3 from Worker cap (10 -> 7): exactly 3 workers become OverCapDisabled
    app.world_mut()
        .resource_mut::<DroneCapState>()
        .add_modifier(Faction::Blue, DroneCategory::Worker, -3);
    step(&mut app, 2);

    let disabled_count = workers
        .iter()
        .filter(|&&w| app.world().entity(w).get::<OverCapDisabled>().is_some())
        .count();
    assert_eq!(
        disabled_count, 3,
        "Reducing Worker cap from 10 to 7 must disable exactly 3 Workers"
    );
    // Other categories remain unaffected
    assert_eq!(
        app.world()
            .resource::<DroneCapState>()
            .cap(Faction::Blue, DroneCategory::Combat),
        20
    );

    // 4. Dynamically add +5 to Worker cap (7 -> 12): disabled workers come back online AND queued 11th Worker spawns!
    app.world_mut()
        .resource_mut::<DroneCapState>()
        .add_modifier(Faction::Blue, DroneCategory::Worker, 5);
    step(&mut app, 6);

    let disabled_after = workers
        .iter()
        .filter(|&&w| app.world().entity(w).get::<OverCapDisabled>().is_some())
        .count();
    assert_eq!(
        disabled_after, 0,
        "Raising Worker cap above used count must re-enable all previously over-cap disabled Workers"
    );
    let worker_count_after = app
        .world_mut()
        .query::<(&Faction, &Drone, &Health)>()
        .iter(app.world())
        .filter(|(f, d, h)| {
            **f == Faction::Blue
                && d.kind.category() == Some(DroneCategory::Worker)
                && !h.is_destroyed()
        })
        .count();
    assert_eq!(
        worker_count_after, 11,
        "Queued 11th Worker should spawn once cap is raised to 12"
    );
}

#[test]
fn drone_center_customizable_modules_auto_construct_stack_power_demolish_refund_and_loss_disables_units()
 {
    let mut app = common::build_sim_app();
    app.update();
    clear_non_hub_entities(&mut app);

    let cfg = app.world().resource::<GameConfig>().clone();
    let g = cfg.map.build_grid_size;
    let dcs = &cfg.buildings.drone_center;

    let grid_anchor = Vec2::new(-14.0 * g, -10.0 * g);
    let (pp, _pole) = spawn_power_grid_near(&mut app, &cfg, grid_anchor);

    let dc1_pos = build_grid_to_world(-16, -10, &cfg) + Vec2::splat(g * 0.5);
    let dc2_pos = build_grid_to_world(-16, -7, &cfg) + Vec2::splat(g * 0.5);
    let wh_pos = build_grid_to_world(-19, -10, &cfg) + Vec2::splat(g * 0.5);

    let (dc1, dc2, wh, _worker) = {
        let mut commands = app.world_mut().commands();
        let dc1 = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::DroneCenter,
            dc1_pos,
        );
        let dc2 = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::DroneCenter,
            dc2_pos,
        );
        let wh = spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::Warehouse,
            wh_pos,
        );
        let worker = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            wh_pos + Vec2::new(0.0, g * 2.0),
        );
        commands.entity(worker).insert(WorkerFocus {
            transport: true,
            ..Default::default()
        });
        (dc1, dc2, wh, worker)
    };
    app.world_mut().flush();

    // Stock Warehouse with Metal + CopperWire so Worker delivers module inputs to dc1 automatically
    {
        let mut wh_inv = app.world_mut().get_mut::<Inventory>(wh).unwrap();
        wh_inv.add_unfiltered(ResourceKind::Metal, 200.0);
        wh_inv.add_unfiltered(ResourceKind::CopperWire, 100.0);
    }

    step(&mut app, 10);
    let base_demand = app.world().resource::<PowerSummary>().blue_demand;
    assert!(
        (base_demand - dcs.power_draw * 2.0).abs() < 0.5,
        "2 empty Drone Centers should draw 2x base power ({:.1}, got {base_demand:.1})",
        dcs.power_draw * 2.0
    );

    // 1. Select 1 Support (+10) module on dc1 (slot 0) and verify Worker delivers Metal & CopperWire
    //    and dc1 automatically constructs it on a timer!
    assert!(
        app.world_mut()
            .get_mut::<DroneCenterState>(dc1)
            .unwrap()
            .request_module(0, DroneCategory::Support)
    );

    // Wait for Worker to haul Metal + CopperWire and for module_build_time to elapse
    let ticks_for_build = ((dcs.module_build_time * 20.0) as usize) + 260;
    for _ in 0..ticks_for_build {
        if let Some(mut pinv) = app.world_mut().get_mut::<Inventory>(pp)
            && pinv.amount(ResourceKind::Wood) < 20.0
        {
            pinv.add_unfiltered(ResourceKind::Wood, 40.0);
        }
        app.update();
    }

    assert_eq!(
        app.world()
            .entity(dc1)
            .get::<DroneCenterState>()
            .unwrap()
            .slots[0],
        DroneCenterModuleSlot::Active {
            category: DroneCategory::Support
        },
        "DroneCenter slot 0 should finish automatic construction once Worker delivers Metal + Copper Wire"
    );
    assert_eq!(
        app.world()
            .resource::<DroneCapState>()
            .cap(Faction::Blue, DroneCategory::Support),
        cfg.drone_caps.hub_support + cfg.drone_caps.module_support_bonus,
        "Built Support module must raise Support cap from 5 to 15"
    );

    // Verify power demand increased by exactly 1x module_power_draw
    let demand_1mod = app.world().resource::<PowerSummary>().blue_demand;
    assert!(
        (demand_1mod - (base_demand + dcs.module_power_draw)).abs() < 0.5,
        "Building 1 module must add module_power_draw ({:.1}) to power demand ({base_demand:.1} -> {demand_1mod:.1})",
        dcs.module_power_draw
    );

    // 2. Stack a second Support module on dc2 and a Combat (+20) module on dc1 (directly stocked)
    {
        let mut dc2_inv = app.world_mut().get_mut::<Inventory>(dc2).unwrap();
        dc2_inv.add_unfiltered(ResourceKind::Metal, dcs.module_metal_cost);
        dc2_inv.add_unfiltered(ResourceKind::CopperWire, dcs.module_copper_wire_cost);
        app.world_mut()
            .get_mut::<DroneCenterState>(dc2)
            .unwrap()
            .request_module(0, DroneCategory::Support);

        let mut dc1_inv = app.world_mut().get_mut::<Inventory>(dc1).unwrap();
        dc1_inv.add_unfiltered(ResourceKind::Metal, dcs.module_metal_cost);
        dc1_inv.add_unfiltered(ResourceKind::CopperWire, dcs.module_copper_wire_cost);
        app.world_mut()
            .get_mut::<DroneCenterState>(dc1)
            .unwrap()
            .request_module(1, DroneCategory::Combat);
    }
    step(&mut app, ((dcs.module_build_time * 20.0) as usize) + 20);

    {
        let caps = app.world().resource::<DroneCapState>();
        assert_eq!(
            caps.cap(Faction::Blue, DroneCategory::Support),
            cfg.drone_caps.hub_support + 2 * cfg.drone_caps.module_support_bonus,
            "Support modules across 2 Drone Centers must stack (5 + 10 + 10 = 25)"
        );
        assert_eq!(
            caps.cap(Faction::Blue, DroneCategory::Combat),
            cfg.drone_caps.hub_combat + cfg.drone_caps.module_combat_bonus,
            "Combat module must add +20 (20 + 20 = 40)"
        );
    }

    // 3. Spawn 18 Support drones (under 25 cap, over 15 cap); destroy dc2 -> cap drops to 15 -> 3 disabled!
    let mut supports = Vec::new();
    {
        let mut commands = app.world_mut().commands();
        for i in 0..18 {
            let s = spawn_drone(
                &mut commands,
                &cfg,
                Faction::Blue,
                DroneKind::Hauler,
                dc1_pos + Vec2::new(g * 3.0 + (i as f32) * 14.0, g * 4.0),
            );
            supports.push(s);
        }
    }
    app.world_mut().flush();
    step(&mut app, 3);
    assert_eq!(
        supports
            .iter()
            .filter(|&&s| app.world().entity(s).get::<OverCapDisabled>().is_some())
            .count(),
        0,
        "All 18 Support drones should be active under cap 25"
    );

    // Destroy dc2
    app.world_mut().get_mut::<Health>(dc2).unwrap().current = 0.0;
    step(&mut app, 3);

    assert_eq!(
        app.world()
            .resource::<DroneCapState>()
            .cap(Faction::Blue, DroneCategory::Support),
        15,
        "Destroying dc2 must reduce Support cap from 25 to 15"
    );
    assert_eq!(
        supports
            .iter()
            .filter(|&&s| app.world().entity(s).get::<OverCapDisabled>().is_some())
            .count(),
        3,
        "Losing dc2 must render the 3 over-cap Support drones disabled"
    );

    // 4. Demolish Combat module on dc1 (slot 1): triggers demolition timer and refunds Metal + CopperWire
    let dc1_metal_before = app
        .world()
        .entity(dc1)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::Metal);
    let dc1_wire_before = app
        .world()
        .entity(dc1)
        .get::<Inventory>()
        .unwrap()
        .amount(ResourceKind::CopperWire);
    assert!(
        app.world_mut()
            .get_mut::<DroneCenterState>(dc1)
            .unwrap()
            .start_demolish_module(1, &cfg)
    );
    step(&mut app, 2);
    assert!(
        matches!(
            app.world()
                .entity(dc1)
                .get::<DroneCenterState>()
                .unwrap()
                .slots[1],
            DroneCenterModuleSlot::Demolishing { .. }
        ),
        "Demolishing a module must enter a timed Demolishing state"
    );
    assert_eq!(
        app.world()
            .resource::<DroneCapState>()
            .cap(Faction::Blue, DroneCategory::Combat),
        cfg.drone_caps.hub_combat,
        "Combat cap must drop immediately when demolishing the Combat module"
    );

    step(&mut app, ((dcs.module_demolish_time * 20.0) as usize) + 15);
    assert_eq!(
        app.world()
            .entity(dc1)
            .get::<DroneCenterState>()
            .unwrap()
            .slots[1],
        DroneCenterModuleSlot::Empty,
        "Slot must become Empty once module demolition timer completes"
    );
    let dc1_inv_after = app.world().entity(dc1).get::<Inventory>().unwrap();
    let expected_m_ref = dcs.module_metal_cost * dcs.module_refund_fraction;
    let expected_w_ref = dcs.module_copper_wire_cost * dcs.module_refund_fraction;
    assert!(
        (dc1_inv_after.amount(ResourceKind::Metal) - (dc1_metal_before + expected_m_ref)).abs()
            < 0.1,
        "Demolishing module must refund {:.1} Metal into DroneCenter inventory (before={dc1_metal_before:.1}, after={:.1})",
        expected_m_ref,
        dc1_inv_after.amount(ResourceKind::Metal)
    );
    assert!(
        (dc1_inv_after.amount(ResourceKind::CopperWire) - (dc1_wire_before + expected_w_ref)).abs()
            < 0.1,
        "Demolishing module must refund {:.1} CopperWire into DroneCenter inventory (before={dc1_wire_before:.1}, after={:.1})",
        expected_w_ref,
        dc1_inv_after.amount(ResourceKind::CopperWire)
    );
}
