mod common;

use bevy::prelude::*;
use std::time::Duration;

use sim::cliffs::TerrainElevation;
use sim::combat::CombatPlugin;
use sim::config::GameConfig;
use sim::core::CoreSimPlugin;
use sim::fog::FogOfWar;
use sim::map::spawn_drone;
use sim::nav::{NavGrid, NavPlugin, step_ground_kinematics, wrap_angle};
use sim::spatial::SpatialPlugin;
use sim::types::*;

fn build_kinematics_test_app(cfg: &GameConfig) -> App {
    let mut app = App::new();
    app.insert_resource(cfg.clone());
    app.add_plugins((
        MinimalPlugins,
        CoreSimPlugin,
        NavPlugin,
        SpatialPlugin,
        CombatPlugin,
    ));
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        Duration::from_millis(50),
    ));
    app.insert_resource(NavGrid::new(cfg));
    app.insert_resource(WaterBodies::default());
    app.insert_resource(TerrainElevation::empty_for_config(cfg));
    let mut fog = FogOfWar::new(cfg);
    fog.debug_reveal_all = true;
    fog.blue_explored_version = 1;
    fog.red_explored_version = 1;
    app.insert_resource(fog);
    // Keep MatchState::Playing by giving both factions an out-of-the-way Hub.
    {
        let mut commands = app.world_mut().commands();
        spawn_drone(
            &mut commands,
            cfg,
            Faction::Blue,
            DroneKind::Hub,
            Vec2::new(-4000.0, -4000.0),
        );
        spawn_drone(
            &mut commands,
            cfg,
            Faction::Red,
            DroneKind::Hub,
            Vec2::new(4000.0, 4000.0),
        );
    }
    app.world_mut().flush();
    app.world_mut().resource_mut::<NavGrid>().refresh_timer = 999.0;
    app.update();
    app.update();
    app
}

fn step(app: &mut App, ticks: usize) {
    for _ in 0..ticks {
        app.update();
    }
}

#[test]
fn mass_hierarchy_prevents_lighter_drones_from_pushing_heavier_drones() {
    let cfg = GameConfig::load_from_disk();
    let mut app = build_kinematics_test_app(&cfg);
    assert!(cfg.drones.light_combat.mass < cfg.drones.heavy_combat.mass);
    assert!(cfg.drones.worker.mass < cfg.drones.supply.mass);

    // 1. Overlapping healthy mobile LightCombat (mass 1.0) vs HeavyCombat (mass 9.0)
    let heavy_pos0 = Vec2::new(0.0, 0.0);
    let light_pos0 = Vec2::new(10.0, 0.0); // deeply overlapped
    // 2. Overlapping healthy mobile Worker (mass 1.2) vs Supply (mass 4.2)
    let supply_pos0 = Vec2::new(0.0, 180.0);
    let worker_pos0 = Vec2::new(10.0, 180.0);
    // 3. Equal-mass pair (two healthy mobile LightCombat drones)
    let eq_a0 = Vec2::new(0.0, -180.0);
    let eq_b0 = Vec2::new(8.0, -180.0);

    let (heavy, light, supply, worker, eq_a, eq_b) = {
        let mut commands = app.world_mut().commands();
        let h = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::HeavyCombat,
            heavy_pos0,
        );
        let l = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            light_pos0,
        );
        let s = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Supply,
            supply_pos0,
        );
        let w = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            worker_pos0,
        );
        let a = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            eq_a0,
        );
        let b = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            eq_b0,
        );
        (h, l, s, w, a, b)
    };
    app.world_mut().flush();

    step(&mut app, 6);

    let pos = |e: Entity| {
        app.world()
            .get::<Transform>(e)
            .unwrap()
            .translation
            .truncate()
    };

    let heavy_p = pos(heavy);
    let light_p = pos(light);
    assert!(
        heavy_p.distance(heavy_pos0) < 0.01,
        "Lighter drone MUST NOT push heavier HeavyCombat (delta={:.3})",
        heavy_p.distance(heavy_pos0)
    );
    assert!(
        heavy_p.distance(light_p)
            >= cfg.drones.heavy_combat.body_radius + cfg.drones.light_combat.body_radius - 0.5,
        "LightCombat must be pushed completely clear of HeavyCombat (dist={:.2})",
        heavy_p.distance(light_p)
    );

    let supply_p = pos(supply);
    let worker_p = pos(worker);
    assert!(
        supply_p.distance(supply_pos0) < 0.01,
        "Lighter Worker MUST NOT push heavier Supply drone (delta={:.3})",
        supply_p.distance(supply_pos0)
    );
    assert!(
        supply_p.distance(worker_p)
            >= cfg.drones.supply.body_radius + cfg.drones.worker.body_radius - 0.5,
        "Worker must absorb 100% of separation from heavier Supply drone (dist={:.2})",
        supply_p.distance(worker_p)
    );

    let eq_ap = pos(eq_a);
    let eq_bp = pos(eq_b);
    let da = eq_ap.distance(eq_a0);
    let db = eq_bp.distance(eq_b0);
    assert!(
        (da - db).abs() < 0.5 && da > 1.0,
        "Equal-mass drones must split separation symmetrically (da={da:.2}, db={db:.2})"
    );
}

#[test]
fn active_collision_avoidance_steers_moving_drones_clear_without_overlapping() {
    let cfg = GameConfig::load_from_disk();
    let mut app = build_kinematics_test_app(&cfg);

    // Scenario A: Moving LightCombat approaches a stationary heavier HeavyCombat sitting directly
    // on the straight line to its goal — LightCombat must actively recognize and steer around
    // HeavyCombat WITHOUT colliding or pushing it.
    let heavy_pos0 = Vec2::new(0.0, 0.0);
    let light_start = Vec2::new(-220.0, 0.0);
    let light_goal = Vec2::new(220.0, 0.0);

    // Scenario B: Two LightCombat drones on an exact head-on collision course on y = 260
    let pair_a_start = Vec2::new(-200.0, 260.0);
    let pair_b_start = Vec2::new(200.0, 260.0);

    let (heavy, runner, head_a, head_b) = {
        let mut commands = app.world_mut().commands();
        let h = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::HeavyCombat,
            heavy_pos0,
        );
        commands.entity(h).insert(Health {
            current: 1.0,
            max: 200.0,
        });

        let r = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            light_start,
        );
        commands
            .entity(r)
            .insert((UnlimitedSupplies, UnlimitedPower));

        let a = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            pair_a_start,
        );
        commands
            .entity(a)
            .insert((UnlimitedSupplies, UnlimitedPower));

        let b = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            pair_b_start,
        );
        commands
            .entity(b)
            .insert((UnlimitedSupplies, UnlimitedPower));
        (h, r, a, b)
    };
    app.world_mut().flush();
    app.world_mut()
        .get_mut::<CombatUnit>(runner)
        .unwrap()
        .move_target = Some(light_goal);
    app.world_mut()
        .get_mut::<CombatUnit>(head_a)
        .unwrap()
        .move_target = Some(pair_b_start);
    app.world_mut()
        .get_mut::<CombatUnit>(head_b)
        .unwrap()
        .move_target = Some(pair_a_start);

    let min_clear_hr = cfg.drones.heavy_combat.body_radius + cfg.drones.light_combat.body_radius;
    let min_clear_ll = cfg.drones.light_combat.body_radius * 2.0;
    let mut min_seen_hr = f32::INFINITY;
    let mut min_seen_ab = f32::INFINITY;
    let mut max_runner_y = 0.0_f32;

    for _ in 0..320 {
        app.update();

        let hp = app
            .world()
            .get::<Transform>(heavy)
            .unwrap()
            .translation
            .truncate();
        let rp = app
            .world()
            .get::<Transform>(runner)
            .unwrap()
            .translation
            .truncate();
        let ap = app
            .world()
            .get::<Transform>(head_a)
            .unwrap()
            .translation
            .truncate();
        let bp = app
            .world()
            .get::<Transform>(head_b)
            .unwrap()
            .translation
            .truncate();

        min_seen_hr = min_seen_hr.min(hp.distance(rp));
        min_seen_ab = min_seen_ab.min(ap.distance(bp));
        max_runner_y = max_runner_y.max(rp.y.abs());
    }

    let final_hp = app
        .world()
        .get::<Transform>(heavy)
        .unwrap()
        .translation
        .truncate();
    let final_rp = app
        .world()
        .get::<Transform>(runner)
        .unwrap()
        .translation
        .truncate();
    let final_ap = app
        .world()
        .get::<Transform>(head_a)
        .unwrap()
        .translation
        .truncate();
    let final_bp = app
        .world()
        .get::<Transform>(head_b)
        .unwrap()
        .translation
        .truncate();

    assert!(
        final_hp.distance(heavy_pos0) < 0.01,
        "Stationary HeavyCombat must never be displaced while LightCombat steers around it"
    );
    assert!(
        max_runner_y >= min_clear_hr * 0.85,
        "LightCombat must actively deflect laterally around HeavyCombat (max_y={max_runner_y:.1}, final_rp={final_rp:.1}, min_hr={min_seen_hr:.1}, final_ap={final_ap:.1}, final_bp={final_bp:.1})"
    );
    assert!(
        min_seen_hr >= min_clear_hr - 1.5,
        "Active avoidance must keep LightCombat clear of HeavyCombat (min_dist={min_seen_hr:.2}, sum_r={min_clear_hr:.2})"
    );
    assert!(
        final_rp.distance(light_goal) < 25.0,
        "LightCombat must pass HeavyCombat and reach its goal (dist={:.1})",
        final_rp.distance(light_goal)
    );
    assert!(
        min_seen_ab >= min_clear_ll - 1.5,
        "Opposing head-on drones must steer past each other without colliding (min_dist={min_seen_ab:.2}, sum_r={min_clear_ll:.2})"
    );
    assert!(
        final_ap.distance(pair_b_start) < 25.0 && final_bp.distance(pair_a_start) < 25.0,
        "Head-on drones must both cleanly reach their opposite goals (da={:.1}, db={:.1})",
        final_ap.distance(pair_b_start),
        final_bp.distance(pair_a_start)
    );
}

#[test]
fn wheeled_propulsion_turns_only_while_moving_drives_forward_and_reverse_only() {
    let cfg = GameConfig::load_from_disk();
    let nav = NavGrid::new(&cfg);
    let stats = DroneKind::Supply.stats(&cfg);
    let dt = 0.05_f32;
    let max_speed = stats.speed;
    let turn_r = stats.min_turn_radius;

    // 1. Turning strictly obeys Ackermann curvature |dtheta| <= (|v| / min_turn_radius) * dt,
    //    and velocity is strictly parallel to ±heading (no sideways strafing).
    let mut kin = UnitKinematics::facing_for_faction(Faction::Blue);
    let mut pos = Vec2::ZERO;
    let desired_dir = Vec2::Y; // 90 deg left of current heading
    for _ in 0..40 {
        let prev_facing = kin.facing;
        let (next, pivoting) = step_ground_kinematics(
            PropulsionKind::Wheeled,
            &mut kin,
            pos,
            desired_dir,
            max_speed,
            500.0,
            stats,
            dt,
            &nav,
            &|_| false,
            &cfg,
        );
        assert!(!pivoting, "Wheeled drones must never pivot in place");
        let dtheta = wrap_angle(kin.facing - prev_facing).abs();
        let max_allowed = (kin.forward_speed.abs() / turn_r).min(stats.turn_rate) * dt + 1e-4;
        assert!(
            dtheta <= max_allowed,
            "Wheeled turn rate exceeded |v|/R: dtheta={dtheta:.5}, allowed={max_allowed:.5}"
        );
        if kin.velocity.length() > 0.1 {
            let heading = kin.heading_vec();
            let lateral = kin.velocity.normalize().perp_dot(heading).abs();
            assert!(
                lateral < 1e-3,
                "Wheeled drone velocity must be purely forward/reverse along heading (lateral={lateral:.5})"
            );
        }
        pos = next;
    }

    // 2. Zero-speed cap guarantees zero angular change (cannot turn in place when stationary).
    let mut stationary_kin = UnitKinematics::facing_for_faction(Faction::Blue);
    let _ = step_ground_kinematics(
        PropulsionKind::Wheeled,
        &mut stationary_kin,
        Vec2::ZERO,
        Vec2::Y,
        0.0,
        500.0,
        stats,
        dt,
        &nav,
        &|_| false,
        &cfg,
    );
    assert!(
        stationary_kin.facing.abs() < 1e-6,
        "Stationary wheeled drone must not rotate in place (facing={})",
        stationary_kin.facing
    );

    // 3. Forward steady-state speed strictly exceeds reverse steady-state speed, and close rear
    //    target engages reverse smoothly.
    let mut fwd_kin = UnitKinematics::facing_for_faction(Faction::Blue);
    let mut fwd_pos = Vec2::ZERO;
    for _ in 0..40 {
        let (next, _) = step_ground_kinematics(
            PropulsionKind::Wheeled,
            &mut fwd_kin,
            fwd_pos,
            Vec2::X,
            max_speed,
            9999.0,
            stats,
            dt,
            &nav,
            &|_| false,
            &cfg,
        );
        fwd_pos = next;
    }

    let mut rev_kin = UnitKinematics::facing_for_faction(Faction::Blue);
    let mut rev_pos = Vec2::ZERO;
    for _ in 0..40 {
        let (next, _) = step_ground_kinematics(
            PropulsionKind::Wheeled,
            &mut rev_kin,
            rev_pos,
            -Vec2::X,
            max_speed,
            stats.min_turn_radius * 1.5, // close target directly behind
            stats,
            dt,
            &nav,
            &|_| false,
            &cfg,
        );
        rev_pos = next;
    }
    assert!(
        rev_kin.forward_speed < -10.0 && rev_pos.x < -10.0,
        "Wheeled drone should reverse cleanly toward a close rear target (v={:.1}, x={:.1})",
        rev_kin.forward_speed,
        rev_pos.x
    );
    assert!(
        fwd_kin.forward_speed > rev_kin.forward_speed.abs() * 1.25,
        "Wheeled drone must move fastest going forward (fwd={:.1}, rev={:.1})",
        fwd_kin.forward_speed,
        rev_kin.forward_speed.abs()
    );
}

#[test]
fn tracked_propulsion_pivots_in_place_and_moves_fastest_forward() {
    let cfg = GameConfig::load_from_disk();
    let nav = NavGrid::new(&cfg);
    let stats = DroneKind::HeavyCombat.stats(&cfg);
    let dt = 0.05_f32;
    let max_speed = stats.speed;

    // 1. Facing East (+X), commanded West (-X) far away -> must pivot in place first (v ~ 0, |dtheta| > 0)
    let mut kin = UnitKinematics::facing_for_faction(Faction::Blue);
    let mut pos = Vec2::ZERO;
    let mut saw_in_place_pivot = false;
    for tick in 0..50 {
        let prev_facing = kin.facing;
        let (next, is_pivoting) = step_ground_kinematics(
            PropulsionKind::Tracked,
            &mut kin,
            pos,
            -Vec2::X,
            max_speed,
            9999.0,
            stats,
            dt,
            &nav,
            &|_| false,
            &cfg,
        );
        let dtheta = wrap_angle(kin.facing - prev_facing).abs();
        if tick < 10 && is_pivoting {
            assert!(
                dtheta > 0.05 && next.distance(pos) < 0.05,
                "Tracked pivot-in-place must rotate without translating (dtheta={dtheta:.3}, move={:.3})",
                next.distance(pos)
            );
            saw_in_place_pivot = true;
        }
        if kin.velocity.length() > 0.1 {
            let lateral = kin.velocity.normalize().perp_dot(kin.heading_vec()).abs();
            assert!(
                lateral < 1e-3,
                "Tracked drone must only move along hull forward/reverse axis (lateral={lateral:.5})"
            );
        }
        pos = next;
    }
    assert!(
        saw_in_place_pivot,
        "Tracked drone must neutral-steer pivot in place for a 180-degree turnaround"
    );
    let fwd_speed = kin.forward_speed;
    assert!(
        fwd_speed > max_speed * 0.85 && pos.x < -30.0,
        "Tracked drone should drive forward briskly after pivoting (v={fwd_speed:.1}, x={:.1})",
        pos.x
    );

    // 2. Reverse speed for close rear target is strictly slower than forward top speed
    let mut rev_kin = UnitKinematics::facing_for_faction(Faction::Blue);
    let mut rev_pos = Vec2::ZERO;
    for _ in 0..40 {
        let (next, _) = step_ground_kinematics(
            PropulsionKind::Tracked,
            &mut rev_kin,
            rev_pos,
            -Vec2::X,
            max_speed,
            stats.body_radius * 4.0,
            stats,
            dt,
            &nav,
            &|_| false,
            &cfg,
        );
        rev_pos = next;
    }
    assert!(
        rev_kin.forward_speed < -5.0 && fwd_speed > rev_kin.forward_speed.abs() * 1.25,
        "Tracked forward speed ({fwd_speed:.1}) must exceed reverse speed ({:.1})",
        rev_kin.forward_speed.abs()
    );
}

#[test]
fn legged_propulsion_moves_omnidirectionally_and_moves_fastest_forward() {
    let cfg = GameConfig::load_from_disk();
    let nav = NavGrid::new(&cfg);
    let stats = DroneKind::LightCombat.stats(&cfg);
    let dt = 0.05_f32;
    let max_speed = stats.speed;

    // Facing East (+X), commanded North (+Y): moves IMMEDIATELY North on tick 1 while turning in place!
    let mut strafe_kin = UnitKinematics::facing_for_faction(Faction::Blue);
    let (next, pivoting) = step_ground_kinematics(
        PropulsionKind::Legged,
        &mut strafe_kin,
        Vec2::ZERO,
        Vec2::Y,
        max_speed,
        9999.0,
        stats,
        dt,
        &nav,
        &|_| false,
        &cfg,
    );
    assert!(!pivoting);
    assert!(
        next.y > 0.1 && strafe_kin.facing > 0.05,
        "Legged drone must move immediately sideways while turning in place (next={next:?}, facing={:.3})",
        strafe_kin.facing
    );

    // Compare steady-state instantaneous speed caps: forward > sideways > backward
    // (Reset facing to 0.0 each tick to sample pure directional speed ceilings.)
    let sample_dir_speed = |dir: Vec2| -> f32 {
        let mut kin = UnitKinematics::facing_for_faction(Faction::Blue);
        for _ in 0..30 {
            kin.facing = 0.0;
            let _ = step_ground_kinematics(
                PropulsionKind::Legged,
                &mut kin,
                Vec2::ZERO,
                dir,
                max_speed,
                9999.0,
                stats,
                dt,
                &nav,
                &|_| false,
                &cfg,
            );
        }
        kin.velocity.length()
    };
    let v_fwd = sample_dir_speed(Vec2::X);
    let v_strafe = sample_dir_speed(Vec2::Y);
    let v_back = sample_dir_speed(-Vec2::X);
    assert!(
        v_fwd > v_strafe + 5.0 && v_strafe > v_back + 5.0,
        "Legged speed must satisfy forward ({v_fwd:.1}) > strafe ({v_strafe:.1}) > reverse ({v_back:.1})"
    );
}

#[test]
fn variable_acceleration_time_ramps_speed_proportionally_across_ground_drones() {
    let cfg = GameConfig::load_from_disk();
    let nav = NavGrid::new(&cfg);
    let dt = 0.05_f32;

    let measure_ticks_to_90pct = |kind: DroneKind| -> (f32, usize, f32) {
        let stats = kind.stats(&cfg);
        let prop = kind.propulsion().expect("ground drone");
        let mut kin = UnitKinematics::facing_for_faction(Faction::Blue);
        let mut pos = Vec2::ZERO;
        let mut first_tick_frac = 0.0_f32;
        let mut ticks_to_90 = 0usize;
        for tick in 1..=80 {
            let (next, _) = step_ground_kinematics(
                prop,
                &mut kin,
                pos,
                Vec2::X,
                stats.speed,
                9999.0,
                stats,
                dt,
                &nav,
                &|_| false,
                &cfg,
            );
            pos = next;
            let frac = kin.velocity.length() / stats.speed;
            if tick == 1 {
                first_tick_frac = frac;
            }
            if ticks_to_90 == 0 && frac >= 0.90 {
                ticks_to_90 = tick;
            }
        }
        let final_frac = kin.velocity.length() / stats.speed;
        (first_tick_frac, ticks_to_90, final_frac)
    };

    let (lc_first, lc_t90, lc_end) = measure_ticks_to_90pct(DroneKind::LightCombat);
    let (wk_first, wk_t90, wk_end) = measure_ticks_to_90pct(DroneKind::Worker);
    let (hc_first, hc_t90, hc_end) = measure_ticks_to_90pct(DroneKind::HeavyCombat);
    let (ar_first, ar_t90, ar_end) = measure_ticks_to_90pct(DroneKind::Artillery);

    // None jump instantaneously to top speed on tick 1, and all reach top speed after accel_time
    for (name, first, t90, end) in [
        ("LightCombat", lc_first, lc_t90, lc_end),
        ("Worker", wk_first, wk_t90, wk_end),
        ("HeavyCombat", hc_first, hc_t90, hc_end),
        ("Artillery", ar_first, ar_t90, ar_end),
    ] {
        assert!(
            first < 0.30,
            "{name} must accelerate smoothly from standstill, not jump to top speed (tick1 frac={first:.2})"
        );
        assert!(
            t90 > 1,
            "{name} must take multiple ticks to reach 90% speed"
        );
        assert!(
            end >= 0.99,
            "{name} must reach full top speed after accel_time (end frac={end:.2})"
        );
    }

    // Variable accel_time ordering: LightCombat (0.35s) < Worker (0.50s) < HeavyCombat (1.35s) < Artillery (1.70s)
    assert!(
        lc_t90 < wk_t90 && wk_t90 < hc_t90 && hc_t90 < ar_t90,
        "Faster-accelerating units must reach 90% top speed sooner: LC={lc_t90}, W={wk_t90}, HC={hc_t90}, A={ar_t90}"
    );
}

#[test]
fn lcd_navigates_around_pair_of_stationary_apcs_without_oscillating() {
    let cfg = GameConfig::load_from_disk();
    let mut app = build_kinematics_test_app(&cfg);

    // Exact V-pocket geometry: two stationary APCs (body_radius = 16) positioned vertically with a
    // narrow ~10px gap between them (too narrow for a LightCombat drone of diameter 13px to pass).
    let apc_top_pos = Vec2::new(0.0, 21.0);
    let apc_bot_pos = Vec2::new(0.0, -21.0);
    let lcd_start = Vec2::new(-55.0, 0.0);
    let lcd_goal = Vec2::new(180.0, 0.0);

    let (apc_top, apc_bot, lcd) = {
        let mut commands = app.world_mut().commands();
        let t = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Apc,
            apc_top_pos,
        );
        let b = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Apc,
            apc_bot_pos,
        );
        // Keep both APCs stationary in place (no logistics plugin in kinematics test app).
        let l = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::LightCombat,
            lcd_start,
        );
        commands
            .entity(l)
            .insert((UnlimitedSupplies, UnlimitedPower));
        (t, b, l)
    };
    app.world_mut().flush();
    app.world_mut()
        .get_mut::<CombatUnit>(lcd)
        .unwrap()
        .move_target = Some(lcd_goal);

    let min_clear = cfg.drones.apc.body_radius + cfg.drones.light_combat.body_radius;
    let mut min_dist_apc = f32::INFINITY;
    let mut reached = false;
    for _ in 0..240 {
        app.update();
        let lp = app
            .world()
            .get::<Transform>(lcd)
            .unwrap()
            .translation
            .truncate();
        let tp = app
            .world()
            .get::<Transform>(apc_top)
            .unwrap()
            .translation
            .truncate();
        let bp = app
            .world()
            .get::<Transform>(apc_bot)
            .unwrap()
            .translation
            .truncate();
        min_dist_apc = min_dist_apc.min(lp.distance(tp)).min(lp.distance(bp));
        if lp.distance(lcd_goal) <= 15.0 {
            reached = true;
            break;
        }
    }

    let final_lp = app
        .world()
        .get::<Transform>(lcd)
        .unwrap()
        .translation
        .truncate();
    let final_tp = app
        .world()
        .get::<Transform>(apc_top)
        .unwrap()
        .translation
        .truncate();
    let final_bp = app
        .world()
        .get::<Transform>(apc_bot)
        .unwrap()
        .translation
        .truncate();

    assert!(
        reached,
        "LightCombat must navigate around the pair of stationary APCs instead of oscillating between them (final_pos={final_lp:.1}, goal={lcd_goal:.1})"
    );
    assert!(
        min_dist_apc >= min_clear - 1.5,
        "LightCombat must clear both APCs cleanly while passing around them (min_dist={min_dist_apc:.2}, sum_r={min_clear:.2})"
    );
    assert!(
        final_tp.distance(apc_top_pos) < 0.05 && final_bp.distance(apc_bot_pos) < 0.05,
        "Lighter LightCombat must not displace either heavier APC"
    );
}

#[test]
fn combat_units_actively_avoid_stationary_and_moving_worker_and_support_drones() {
    let cfg = GameConfig::load_from_disk();
    let mut app = build_kinematics_test_app(&cfg);
    app.insert_resource(sim::territory::TerritoryState::new(&cfg));
    app.insert_resource(sim::battle_groups::BattleGroupsState::default());
    app.add_plugins(sim::logistics::LogisticsPlugin);
    app.update();

    // Case A1: HeavyCombat (mass 10.0) driving East across a stationary Worker (mass 1.2)
    let worker_stat_pos = Vec2::new(0.0, 0.0);
    let heavy_a1_start = Vec2::new(-220.0, 0.0);
    let heavy_a1_goal = Vec2::new(220.0, 0.0);

    // Case A2: HeavyCombat (mass 10.0) driving East across a stationary Supply drone (mass 4.2)
    let supply_stat_pos = Vec2::new(0.0, 220.0);
    let heavy_a2_start = Vec2::new(-220.0, 220.0);
    let heavy_a2_goal = Vec2::new(220.0, 220.0);

    // Case B1: Moving HeavyCombat (mass 10.0) heading East vs Moving Supply drone (mass 4.2) heading West
    let heavy_b1_start = Vec2::new(-200.0, -240.0);
    let supply_b1_start = Vec2::new(200.0, -240.0);

    // Case B2: Moving IFV (mass 6.5) heading East vs Moving Worker (mass 1.2) heading West
    let ifv_b2_start = Vec2::new(-200.0, -480.0);
    let worker_b2_start = Vec2::new(200.0, -480.0);

    let (w_stat, h_a1, s_stat, h_a2, h_b1, s_b1, ifv_b2, w_b2) = {
        let mut commands = app.world_mut().commands();
        let ws = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            worker_stat_pos,
        );
        commands.entity(ws).insert(UnlimitedPower);

        let ha1 = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::HeavyCombat,
            heavy_a1_start,
        );
        commands
            .entity(ha1)
            .insert((UnlimitedSupplies, UnlimitedPower));

        let ss = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Supply,
            supply_stat_pos,
        );
        let mut s_inv = Inventory::new(cfg.drones.supply.storage_capacity);
        s_inv.set_domain_slice(&ResourceKind::SUPPLY_CACHE_TYPES);
        s_inv.add_unfiltered(ResourceKind::LightAmmo, cfg.drones.supply.storage_capacity);
        commands.entity(ss).insert((UnlimitedPower, s_inv));

        let ha2 = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::HeavyCombat,
            heavy_a2_start,
        );
        commands
            .entity(ha2)
            .insert((UnlimitedSupplies, UnlimitedPower));

        let hb1 = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::HeavyCombat,
            heavy_b1_start,
        );
        commands
            .entity(hb1)
            .insert((UnlimitedSupplies, UnlimitedPower));

        let sb1 = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Supply,
            supply_b1_start,
        );
        commands.entity(sb1).insert(UnlimitedPower);

        let ib2 = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Ifv,
            ifv_b2_start,
        );
        commands
            .entity(ib2)
            .insert((UnlimitedSupplies, UnlimitedPower));

        let wb2 = spawn_drone(
            &mut commands,
            &cfg,
            Faction::Blue,
            DroneKind::Worker,
            worker_b2_start,
        );
        commands.entity(wb2).insert(UnlimitedPower);

        (ws, ha1, ss, ha2, hb1, sb1, ib2, wb2)
    };
    app.world_mut().flush();

    app.world_mut()
        .get_mut::<CombatUnit>(h_a1)
        .unwrap()
        .move_target = Some(heavy_a1_goal);
    app.world_mut()
        .get_mut::<CombatUnit>(h_a2)
        .unwrap()
        .move_target = Some(heavy_a2_goal);
    app.world_mut()
        .get_mut::<CombatUnit>(h_b1)
        .unwrap()
        .move_target = Some(supply_b1_start);
    app.world_mut()
        .get_mut::<CombatUnit>(ifv_b2)
        .unwrap()
        .move_target = Some(worker_b2_start);

    // Give the moving Supply and Worker active movement targets heading West (exact head-on)
    let (west_depot, west_scrap) = {
        let mut commands = app.world_mut().commands();
        let dep = sim::map::spawn_completed_building(
            &mut commands,
            &cfg,
            Faction::Blue,
            BuildingKind::AmmoDepot,
            heavy_b1_start + Vec2::new(-80.0, 0.0),
        );
        let mut inv = Inventory::new(cfg.buildings.ammo_depot.storage_capacity);
        inv.set_domain_slice(&ResourceKind::AMMO_TYPES);
        inv.set_allowed_slice(&[ResourceKind::LightAmmo]);
        inv.add_unfiltered(ResourceKind::LightAmmo, 200.0);
        commands.entity(dep).try_insert(inv);
        let scr = sim::map::spawn_scrap_heap(
            &mut commands,
            &cfg,
            ifv_b2_start + Vec2::new(-80.0, 0.0),
            500.0,
        );
        (dep, scr)
    };
    app.world_mut().flush();
    app.world_mut().get_mut::<WorkerTask>(s_b1).unwrap().state =
        WorkerBehavior::RefillingSupply(west_depot);
    app.world_mut().get_mut::<WorkerTask>(w_b2).unwrap().state =
        WorkerBehavior::HarvestingScrap(west_scrap);

    let r_hw = cfg.drones.heavy_combat.body_radius + cfg.drones.worker.body_radius;
    let r_hs = cfg.drones.heavy_combat.body_radius + cfg.drones.supply.body_radius;
    let r_iw = cfg.drones.ifv.body_radius + cfg.drones.worker.body_radius;

    let mut min_a1 = f32::INFINITY;
    let mut min_a2 = f32::INFINITY;
    let mut min_b1 = f32::INFINITY;
    let mut min_b2 = f32::INFINITY;
    let mut max_a1_lat = 0.0_f32;
    let mut max_a2_lat = 0.0_f32;
    let mut max_b1_combat_lat = 0.0_f32;
    let mut max_b2_combat_lat = 0.0_f32;
    let mut max_w_stat_drift = 0.0_f32;
    let mut max_s_stat_drift = 0.0_f32;

    for _ in 0..260 {
        app.update();
        let pos = |e: Entity| {
            app.world()
                .get::<Transform>(e)
                .unwrap()
                .translation
                .truncate()
        };
        let pa1 = pos(h_a1);
        let pws = pos(w_stat);
        let pa2 = pos(h_a2);
        let pss = pos(s_stat);
        let pb1 = pos(h_b1);
        let psb1 = pos(s_b1);
        let pib2 = pos(ifv_b2);
        let pwb2 = pos(w_b2);

        min_a1 = min_a1.min(pa1.distance(pws));
        min_a2 = min_a2.min(pa2.distance(pss));
        min_b1 = min_b1.min(pb1.distance(psb1));
        min_b2 = min_b2.min(pib2.distance(pwb2));

        max_a1_lat = max_a1_lat.max(pa1.y.abs());
        max_a2_lat = max_a2_lat.max((pa2.y - 220.0).abs());
        max_b1_combat_lat = max_b1_combat_lat.max((pb1.y - (-240.0)).abs());
        max_b2_combat_lat = max_b2_combat_lat.max((pib2.y - (-480.0)).abs());

        max_w_stat_drift = max_w_stat_drift.max(pws.distance(worker_stat_pos));
        max_s_stat_drift = max_s_stat_drift.max(pss.distance(supply_stat_pos));
    }

    let pos = |e: Entity| {
        app.world()
            .get::<Transform>(e)
            .unwrap()
            .translation
            .truncate()
    };

    assert!(
        pos(h_a1).distance(heavy_a1_goal) < 20.0,
        "HeavyCombat must reach its goal past stationary Worker (pos={:?})",
        pos(h_a1)
    );
    assert!(
        max_a1_lat >= 24.0 && max_w_stat_drift < 1.0 && min_a1 >= r_hw - 1.0,
        "HeavyCombat must actively steer around stationary Worker without bumping or pushing it (max_lat={max_a1_lat:.1}, worker_drift={max_w_stat_drift:.2}, min_dist={min_a1:.2}, sum_r={r_hw:.2})"
    );

    assert!(
        pos(h_a2).distance(heavy_a2_goal) < 20.0,
        "HeavyCombat must reach its goal past stationary Supply drone (pos={:?})",
        pos(h_a2)
    );
    assert!(
        max_a2_lat >= 26.0 && max_s_stat_drift < 1.0 && min_a2 >= r_hs - 1.0,
        "HeavyCombat must actively steer around stationary Supply drone without bumping or pushing it (max_lat={max_a2_lat:.1}, supply_drift={max_s_stat_drift:.2}, min_dist={min_a2:.2}, sum_r={r_hs:.2})"
    );

    assert!(
        pos(h_b1).distance(supply_b1_start) < 25.0
            && max_b1_combat_lat >= 14.0
            && min_b1 >= r_hs - 1.5,
        "Moving HeavyCombat must actively steer around oncoming Supply drone without colliding (pos={:?}, combat_lat={max_b1_combat_lat:.1}, min_dist={min_b1:.2}, sum_r={r_hs:.2})",
        pos(h_b1)
    );
    assert!(
        pos(ifv_b2).distance(worker_b2_start) < 25.0
            && max_b2_combat_lat >= 14.0
            && min_b2 >= r_iw - 1.5,
        "Moving IFV must actively steer around oncoming Worker drone without colliding (pos={:?}, combat_lat={max_b2_combat_lat:.1}, min_dist={min_b2:.2}, sum_r={r_iw:.2})",
        pos(ifv_b2)
    );
}
