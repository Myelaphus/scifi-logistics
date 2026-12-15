use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use bevy::prelude::*;
use serde::Serialize;

use sim::SimPlugins;
use sim::config::GameConfig;
use sim::core::{DEFAULT_SIM_SEED, SimRng};
use sim::perf::{PerfCollector, PerfScope};
use sim::power::PowerSummary;
use sim::types::*;

#[derive(Serialize)]
struct FactionMetrics {
    drones: BTreeMap<String, usize>,
    buildings: BTreeMap<String, usize>,
    construction_sites: usize,
    resources: BTreeMap<String, f32>,
    power_supply: f32,
    power_demand: f32,
    starved_buildings: usize,
    offline_drones: usize,
    disabled_drones: usize,
}

#[derive(Serialize)]
struct SimReport {
    seed: u64,
    simulated_seconds: f64,
    ticks: usize,
    wall_ms: u128,
    outcome: String,
    perf_avg_ms_per_tick: BTreeMap<String, f32>,
    blue: FactionMetrics,
    red: FactionMetrics,
}

fn parse_args() -> (u64, f64, u64, bool) {
    let mut seed = DEFAULT_SIM_SEED;
    let mut seconds = 120.0_f64;
    let mut dt_ms = 50u64;
    let mut json = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--seed" => {
                if let Some(v) = args.next() {
                    seed = v.parse().expect("invalid --seed integer");
                }
            }
            "--seconds" => {
                if let Some(v) = args.next() {
                    seconds = v.parse().expect("invalid --seconds float");
                }
            }
            "--dt-ms" => {
                if let Some(v) = args.next() {
                    dt_ms = v.parse().expect("invalid --dt-ms integer");
                }
            }
            "--json" => {
                json = true;
            }
            "--help" | "-h" => {
                eprintln!(
                    "Usage: sim_runner [--seed <u64>] [--seconds <f64>] [--dt-ms <u64>] [--json]"
                );
                std::process::exit(0);
            }
            other => {
                eprintln!("Unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }

    (seed, seconds, dt_ms.max(10), json)
}

fn collect_faction_metrics(world: &mut World, faction: Faction) -> FactionMetrics {
    let mut drones = BTreeMap::new();
    let mut offline_drones = 0usize;
    let mut disabled_drones = 0usize;
    let health_cfg = world.resource::<GameConfig>().health.clone();

    for (f, d, h, p, fl) in world
        .query::<(&Faction, &Drone, &Health, Option<&Power>, Option<&Fuel>)>()
        .iter(world)
    {
        if *f == faction && !h.is_destroyed() {
            *drones.entry(format!("{:?}", d.kind)).or_insert(0) += 1;
            if drone_is_offline(p, fl) {
                offline_drones += 1;
            }
            if h.is_disabled(&health_cfg) {
                disabled_drones += 1;
            }
        }
    }

    let mut buildings = BTreeMap::new();
    let mut starved_buildings = 0usize;
    for (f, b, ps) in world
        .query::<(&Faction, &Building, &PowerStatus)>()
        .iter(world)
    {
        if *f == faction {
            *buildings.entry(format!("{:?}", b.kind)).or_insert(0) += 1;
            if b.kind.requires_power() && ps.efficiency < 0.85 {
                starved_buildings += 1;
            }
        }
    }

    let construction_sites = world
        .query::<(&Faction, &ConstructionSite)>()
        .iter(world)
        .filter(|(f, _)| **f == faction)
        .count();

    let mut resources = BTreeMap::new();
    for (f, inv) in world.query::<(&Faction, &Inventory)>().iter(world) {
        if *f == faction {
            for &rk in &ResourceKind::ALL {
                let amt = inv.amount(rk);
                if amt > 0.01 {
                    *resources.entry(format!("{rk:?}")).or_insert(0.0) += amt;
                }
            }
        }
    }
    for v in resources.values_mut() {
        *v = (*v * 10.0).round() / 10.0;
    }

    let power = world.resource::<PowerSummary>();
    let (power_supply, power_demand) = match faction {
        Faction::Blue => (power.blue_supply, power.blue_demand),
        Faction::Red => (power.red_supply, power.red_demand),
    };

    FactionMetrics {
        drones,
        buildings,
        construction_sites,
        resources,
        power_supply,
        power_demand,
        starved_buildings,
        offline_drones,
        disabled_drones,
    }
}

fn main() {
    let (seed, seconds, dt_ms, json) = parse_args();
    let cfg = GameConfig::load_from_disk();

    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            Duration::from_millis(dt_ms),
        ))
        .insert_resource(cfg)
        .insert_resource(SimRng::from_seed(seed))
        .add_plugins(SimPlugins);

    // Startup + initial tick (drain startup tick before timing steady-state run)
    app.update();
    let _ = app.world().resource::<PerfCollector>().drain_frame();

    let ticks = ((seconds * 1000.0) / dt_ms as f64).ceil() as usize;
    let start = Instant::now();
    for _ in 0..ticks {
        app.update();
    }
    let wall_ms = start.elapsed().as_millis();

    let perf_sample = app.world().resource::<PerfCollector>().drain_frame();
    let denom = perf_sample.fixed_ticks.max(1) as f32;
    let mut perf_avg_ms_per_tick = BTreeMap::new();
    for scope in PerfScope::ALL {
        let total_ms = perf_sample.ms(scope);
        if total_ms > 0.0001 {
            let avg = (total_ms / denom * 1000.0).round() / 1000.0;
            perf_avg_ms_per_tick.insert(scope.label().to_string(), avg);
        }
    }

    let outcome = format!("{:?}", *app.world().resource::<MatchOutcome>());
    let blue = collect_faction_metrics(app.world_mut(), Faction::Blue);
    let red = collect_faction_metrics(app.world_mut(), Faction::Red);

    let report = SimReport {
        seed,
        simulated_seconds: seconds,
        ticks,
        wall_ms,
        outcome,
        perf_avg_ms_per_tick,
        blue,
        red,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("serialize SimReport")
        );
    } else {
        println!(
            "SimRunner: seed={} sim={:.1}s ticks={} wall={}ms outcome={}",
            report.seed, report.simulated_seconds, report.ticks, report.wall_ms, report.outcome
        );
        println!(
            "  RED : drones={:?} buildings={:?} sites={} power={:.0}/{:.0} starved={}",
            report.red.drones,
            report.red.buildings,
            report.red.construction_sites,
            report.red.power_supply,
            report.red.power_demand,
            report.red.starved_buildings
        );
        println!(
            "  BLUE: drones={:?} buildings={:?} sites={} power={:.0}/{:.0} starved={}",
            report.blue.drones,
            report.blue.buildings,
            report.blue.construction_sites,
            report.blue.power_supply,
            report.blue.power_demand,
            report.blue.starved_buildings
        );
        let mut top_perf: Vec<(&String, &f32)> = report
            .perf_avg_ms_per_tick
            .iter()
            .filter(|(k, _)| k.as_str() != "SimTotal" && k.as_str() != "FrameTotal")
            .collect();
        top_perf.sort_by(|a, b| b.1.total_cmp(a.1));
        top_perf.truncate(6);
        let perf_summary: Vec<String> = top_perf
            .into_iter()
            .map(|(k, v)| format!("{k}:{v:.3}ms"))
            .collect();
        let sim_total = report
            .perf_avg_ms_per_tick
            .get("SimTotal")
            .copied()
            .unwrap_or(0.0);
        println!(
            "  PERF: avg_sim={sim_total:.3}ms/tick top=[{}]",
            perf_summary.join(", ")
        );
    }
}
