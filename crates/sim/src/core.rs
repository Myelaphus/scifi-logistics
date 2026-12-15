use std::time::Duration;

use bevy::prelude::*;
use bevy::state::app::StatesPlugin;
use rand::SeedableRng;
use rand::rngs::StdRng;

use crate::config::GameConfig;
use crate::map::MatchEntity;
use crate::perf::{PerfCollector, PerfScope};
use crate::types::{BuildQueueCounter, Faction, MatchOutcome, SimSpeed, TransportLineCounter};

/// Default fixed simulation tick rate (20 Hz = 50ms per tick).
pub const FIXED_SIM_HZ: f64 = 20.0;

/// Default deterministic RNG seed when no custom `SimRng` is inserted.
pub const DEFAULT_SIM_SEED: u64 = 0x5C1F_1001_2026_0001;

/// Explicit cross-plugin simulation schedule ordering in `FixedUpdate`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum SimSet {
    Spatial,
    Environment,
    PowerNetwork,
    Production,
    Ai,
    Logistics,
    Combat,
    Physics,
    Cleanup,
}

/// Top-level Bevy `States` machine for match lifecycle.
#[derive(States, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MatchState {
    #[default]
    Playing,
    Victory(Faction),
}

/// Deterministic seeded RNG resource for all simulation systems.
#[derive(Resource)]
pub struct SimRng {
    pub seed: u64,
    pub rng: StdRng,
}

impl SimRng {
    pub fn from_seed(seed: u64) -> Self {
        Self {
            seed,
            rng: StdRng::seed_from_u64(seed),
        }
    }

    pub fn reset(&mut self) {
        self.rng = StdRng::seed_from_u64(self.seed);
    }
}

impl Default for SimRng {
    fn default() -> Self {
        Self::from_seed(DEFAULT_SIM_SEED)
    }
}

/// Request resource (or trigger) to restart the match cleanly across all sim and app plugins.
#[derive(Resource, Default)]
pub struct MatchRestartRequest {
    pub requested: bool,
    /// When true, reloads `config.toml` from disk before rebuilding the match world.
    pub reload_config_from_disk: bool,
    /// Optional new RNG seed to apply on restart (`None` reuses the existing seed).
    pub next_seed: Option<u64>,
}

/// Event triggered after `GameConfig` is refreshed and old `MatchEntity` entities are despawned.
/// Every sim and app plugin observes this event to reset its own resources cleanly.
#[derive(Event, Clone, Copy, Debug)]
pub struct MatchResetWorld;

/// Core match clock tracking simulated match elapsed seconds.
#[derive(Resource, Default)]
pub struct MatchClock {
    pub elapsed_secs: f64,
}

impl MatchClock {
    pub fn formatted(&self) -> String {
        let total = self.elapsed_secs.max(0.0) as u64;
        let hours = total / 3600;
        let mins = (total % 3600) / 60;
        let secs = total % 60;
        if hours > 0 {
            format!("{hours}:{mins:02}:{secs:02}")
        } else {
            format!("{mins:02}:{secs:02}")
        }
    }
}

pub struct CoreSimPlugin;

impl Plugin for CoreSimPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<StatesPlugin>() {
            app.add_plugins(StatesPlugin);
        }

        app.init_state::<MatchState>()
            .init_resource::<SimRng>()
            .init_resource::<BuildQueueCounter>()
            .init_resource::<TransportLineCounter>()
            .init_resource::<MatchOutcome>()
            .init_resource::<SimSpeed>()
            .init_resource::<MatchRestartRequest>()
            .init_resource::<MatchClock>()
            .insert_resource(Time::<Fixed>::from_hz(FIXED_SIM_HZ))
            .configure_sets(
                FixedUpdate,
                (
                    SimSet::Spatial,
                    SimSet::Environment,
                    SimSet::PowerNetwork,
                    SimSet::Production,
                    SimSet::Ai,
                    SimSet::Logistics,
                    SimSet::Combat,
                    SimSet::Physics,
                    SimSet::Cleanup,
                )
                    .chain()
                    .run_if(in_state(MatchState::Playing)),
            )
            .add_systems(Startup, configure_virtual_time)
            .add_systems(
                First,
                sync_sim_speed_to_virtual_time.before(bevy::time::TimeSystems),
            )
            .add_systems(
                First,
                sync_match_outcome_to_state.after(bevy::time::TimeSystems),
            )
            .add_systems(FixedUpdate, advance_match_clock.in_set(SimSet::Cleanup))
            .add_systems(Update, process_match_restart_request);
    }
}

fn configure_virtual_time(mut virtual_time: ResMut<Time<Virtual>>) {
    // Allow high simulation speed multipliers (e.g. 4x) and coarse test timesteps without clamping.
    virtual_time.set_max_delta(Duration::from_secs(2));
}

fn sync_sim_speed_to_virtual_time(
    sim: Res<SimSpeed>,
    outcome: Res<MatchOutcome>,
    mut virtual_time: ResMut<Time<Virtual>>,
) {
    if sim.paused || *outcome != MatchOutcome::Playing {
        if !virtual_time.is_paused() {
            virtual_time.pause();
        }
    } else {
        if virtual_time.is_paused() {
            virtual_time.unpause();
        }
        let target_speed = sim.multiplier.max(0.0);
        if (virtual_time.relative_speed() - target_speed).abs() > 0.0001 {
            virtual_time.set_relative_speed(target_speed);
        }
    }
}

fn sync_match_outcome_to_state(
    outcome: Res<MatchOutcome>,
    state: Res<State<MatchState>>,
    mut next_state: ResMut<NextState<MatchState>>,
) {
    let desired = match *outcome {
        MatchOutcome::Playing => MatchState::Playing,
        MatchOutcome::Victory(f) => MatchState::Victory(f),
    };
    if *state.get() != desired {
        next_state.set(desired);
    }
}

fn advance_match_clock(
    time: Res<Time>,
    perf: Option<Res<PerfCollector>>,
    mut clock: ResMut<MatchClock>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimCleanup));
    clock.elapsed_secs += time.delta_secs_f64();
}

#[allow(clippy::too_many_arguments)]
fn process_match_restart_request(
    mut commands: Commands,
    mut req: ResMut<MatchRestartRequest>,
    mut cfg: ResMut<GameConfig>,
    mut queue_counter: ResMut<BuildQueueCounter>,
    mut line_counter: ResMut<TransportLineCounter>,
    mut outcome: ResMut<MatchOutcome>,
    mut next_state: ResMut<NextState<MatchState>>,
    mut sim: ResMut<SimSpeed>,
    mut clock: ResMut<MatchClock>,
    mut rng: ResMut<SimRng>,
    match_entities_q: Query<Entity, With<MatchEntity>>,
) {
    if !req.requested {
        return;
    }
    let reload_disk = req.reload_config_from_disk;
    let next_seed = req.next_seed.take();
    req.requested = false;
    req.reload_config_from_disk = false;

    if reload_disk {
        match GameConfig::try_load_from_disk() {
            Ok(reloaded) => {
                *cfg = reloaded;
            }
            Err(err) => {
                warn!("Failed to reload config.toml on restart (keeping current config): {err}");
            }
        }
    }

    for e in match_entities_q.iter() {
        commands.entity(e).try_despawn();
    }

    queue_counter.next_order = 0;
    line_counter.next_id = 0;
    *outcome = MatchOutcome::Playing;
    next_state.set(MatchState::Playing);
    sim.paused = false;
    clock.elapsed_secs = 0.0;
    if let Some(seed) = next_seed {
        rng.seed = seed;
    }
    rng.reset();

    commands.trigger(MatchResetWorld);
}
