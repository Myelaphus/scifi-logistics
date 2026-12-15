use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use sim::config::GameConfig;
use sim::core::{MatchClock, MatchResetWorld, SimRng};
use sim::perf::{
    PerfCollector, PerfFrameSample, PerfRollingStats, PerfScope, perf_begin, perf_end,
};
use sim::types::{Building, ConstructionSite, Drone, Projectile, ResourcePile, SimSpeed};

/// Number of consecutive frames below `fps_drop_threshold` required before logging `SUSTAINED`.
const SUSTAINED_CONSECUTIVE_FRAMES: u32 = 5;

/// Runtime state for the client performance monitor, FPS drop detector, and log writer.
#[derive(Resource)]
pub struct PerfMonitorState {
    pub uptime_secs: f64,
    pub warmup_until_secs: f64,
    pub last_log_uptime: f64,
    pub was_unfocused: bool,
    pub consecutive_low_frames: u32,
    pub logged_sustained_drop: bool,
    pub suppressed_drops: u32,
    pub worst_suppressed_ms: f32,
    pub log_path: Option<PathBuf>,
    log_writer: Option<BufWriter<File>>,
}

impl Default for PerfMonitorState {
    fn default() -> Self {
        Self {
            uptime_secs: 0.0,
            warmup_until_secs: 3.0,
            last_log_uptime: -1e9,
            was_unfocused: false,
            consecutive_low_frames: 0,
            logged_sustained_drop: false,
            suppressed_drops: 0,
            worst_suppressed_ms: 0.0,
            log_path: None,
            log_writer: None,
        }
    }
}

impl PerfMonitorState {
    fn open_log(&mut self, path_str: &str) {
        let path = PathBuf::from(path_str);
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && let Err(err) = fs::create_dir_all(parent)
        {
            warn!(
                "Perf logger failed to create directory {}: {err}",
                parent.display()
            );
            return;
        }
        match OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)
        {
            Ok(file) => {
                self.log_path = Some(path);
                self.log_writer = Some(BufWriter::new(file));
            }
            Err(err) => {
                warn!("Perf logger failed to open {}: {err}", path.display());
            }
        }
    }

    fn write_line(&mut self, line: &str) {
        if let Some(writer) = self.log_writer.as_mut() {
            if let Err(err) = writeln!(writer, "{line}") {
                warn!("Perf logger write failed: {err}");
            } else if let Err(err) = writer.flush() {
                warn!("Perf logger flush failed: {err}");
            }
        }
    }

    pub fn log_file_path(&self) -> Option<&Path> {
        self.log_path.as_deref()
    }
}

#[derive(SystemParam)]
struct PerfEntityCounts<'w, 's> {
    drones_q: Query<'w, 's, (), With<Drone>>,
    buildings_q: Query<'w, 's, (), With<Building>>,
    sites_q: Query<'w, 's, (), With<ConstructionSite>>,
    piles_q: Query<'w, 's, (), With<ResourcePile>>,
    projectiles_q: Query<'w, 's, (), With<Projectile>>,
}

impl PerfEntityCounts<'_, '_> {
    fn summary(&self) -> String {
        format!(
            "ent(drones={} bldgs={} sites={} piles={} proj={})",
            self.drones_q.iter().len(),
            self.buildings_q.iter().len(),
            self.sites_q.iter().len(),
            self.piles_q.iter().len(),
            self.projectiles_q.iter().len(),
        )
    }
}

fn format_scope_list(items: &[(PerfScope, f32, u32)]) -> String {
    if items.is_empty() {
        return "none".to_string();
    }
    items
        .iter()
        .map(|(s, ms, calls)| {
            if *calls > 1 {
                format!("{}:{ms:.2}ms(x{calls})", s.label())
            } else {
                format!("{}:{ms:.2}ms", s.label())
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_avg_list(items: &[(PerfScope, f32)]) -> String {
    if items.is_empty() {
        return "none".to_string();
    }
    items
        .iter()
        .map(|(s, ms)| format!("{}:{ms:.2}ms", s.label()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn init_app_perf_logger(
    cfg: Res<GameConfig>,
    rng: Res<SimRng>,
    collector: Res<PerfCollector>,
    mut stats: ResMut<PerfRollingStats>,
    mut monitor: ResMut<PerfMonitorState>,
) {
    collector.set_enabled(cfg.perf.enabled);
    stats.set_window_cap(cfg.perf.rolling_window_frames);
    monitor.warmup_until_secs = cfg.perf.warmup_secs.max(0.0) as f64;

    if !cfg.perf.enabled || !cfg.perf.write_log_file {
        return;
    }

    monitor.open_log(&cfg.perf.log_file);
    let header = format!(
        "=== PERF SESSION START | seed={} | map={:.0}x{:.0} | drop<{:.1}fps spike>={:.1}ms(cpu>={:.1}ms) warmup={:.1}s cooldown={:.1}s ===",
        rng.seed,
        cfg.map.width,
        cfg.map.height,
        cfg.perf.fps_drop_threshold,
        cfg.perf.spike_frame_ms,
        cfg.perf.min_cpu_ms_for_spike,
        cfg.perf.warmup_secs,
        cfg.perf.log_cooldown_secs,
    );
    monitor.write_line(&header);
}

fn on_match_reset_perf(
    _trigger: On<MatchResetWorld>,
    rng: Res<SimRng>,
    stats: Res<PerfRollingStats>,
    mut monitor: ResMut<PerfMonitorState>,
) {
    let lowest = if stats.lowest_fps.is_finite() {
        format!("{:.1}", stats.lowest_fps)
    } else {
        "n/a".to_string()
    };
    let line = format!(
        "--- MATCH RESTART | new_seed={} | frames={} drops={} (spikes={} sustained={}) worst_frame={:.1}ms lowest_fps={} ---",
        rng.seed,
        stats.total_frames,
        stats.drop_events,
        stats.spike_events,
        stats.sustained_events,
        stats.worst_frame_ms,
        lowest,
    );
    monitor.write_line(&line);
    monitor.warmup_until_secs = monitor.uptime_secs + 1.0;
    monitor.consecutive_low_frames = 0;
    monitor.logged_sustained_drop = false;
    monitor.suppressed_drops = 0;
    monitor.worst_suppressed_ms = 0.0;
}

fn app_cpu_ms(sample: &PerfFrameSample) -> f32 {
    sample.ms(PerfScope::AppCamera)
        + sample.ms(PerfScope::AppFogOverlay)
        + sample.ms(PerfScope::AppVisuals)
        + sample.ms(PerfScope::AppRenderOverlays)
        + sample.ms(PerfScope::AppUiInput)
        + sample.ms(PerfScope::AppUiPanels)
}

#[allow(clippy::too_many_arguments)]
fn evaluate_frame_perf_and_log(
    cfg: Res<GameConfig>,
    real_time: Res<Time<Real>>,
    clock: Res<MatchClock>,
    sim_speed: Res<SimSpeed>,
    primary_window_q: Query<&Window, With<PrimaryWindow>>,
    collector: Res<PerfCollector>,
    mut stats: ResMut<PerfRollingStats>,
    mut monitor: ResMut<PerfMonitorState>,
    entities: PerfEntityCounts,
) {
    if !cfg.perf.enabled {
        return;
    }

    let mut sample: PerfFrameSample = collector.drain_frame();

    // Ignore frames while the game window is unfocused/occluded (OS/macOS throttles swapchain
    // presentation when unfocused, causing false 20-30fps "drops" while CPU work is <1ms).
    if primary_window_q.iter().next().is_some_and(|w| !w.focused) {
        monitor.was_unfocused = true;
        monitor.consecutive_low_frames = 0;
        monitor.logged_sustained_drop = false;
        monitor.suppressed_drops = 0;
        monitor.worst_suppressed_ms = 0.0;
        return;
    }
    if monitor.was_unfocused {
        monitor.was_unfocused = false;
        monitor.warmup_until_secs = monitor.uptime_secs + 0.5;
        return;
    }

    let real_dt_ms = real_time.delta_secs() * 1000.0;
    let measured_ms = sample.ms(PerfScope::FrameTotal);
    let frame_ms = real_dt_ms.max(measured_ms);
    if frame_ms <= 0.001 {
        return;
    }
    sample.scope_ms[PerfScope::FrameTotal.index()] = frame_ms;
    monitor.uptime_secs += (frame_ms / 1000.0) as f64;

    stats.record(sample.clone());

    if monitor.uptime_secs < monitor.warmup_until_secs {
        return;
    }

    let instant_fps = 1000.0 / frame_ms.max(0.1);
    let rolling_fps = stats.avg_fps();

    if instant_fps < cfg.perf.fps_drop_threshold {
        monitor.consecutive_low_frames = monitor.consecutive_low_frames.saturating_add(1);
    } else {
        monitor.consecutive_low_frames = 0;
    }

    let sim_ms = sample.ms(PerfScope::SimTotal);
    let cpu_ms = sim_ms + app_cpu_ms(&sample);
    let is_spike = frame_ms >= cfg.perf.spike_frame_ms && cpu_ms >= cfg.perf.min_cpu_ms_for_spike;
    let is_sustained = stats.window_len() >= 10
        && monitor.consecutive_low_frames >= SUSTAINED_CONSECUTIVE_FRAMES
        && rolling_fps > 0.0
        && rolling_fps < cfg.perf.fps_drop_threshold;

    if is_spike || is_sustained {
        stats.drop_events += 1;
        if is_spike {
            stats.spike_events += 1;
        }
        if is_sustained {
            stats.sustained_events += 1;
        }

        let cooldown_ok =
            monitor.uptime_secs - monitor.last_log_uptime >= cfg.perf.log_cooldown_secs as f64;
        if !cooldown_ok {
            monitor.suppressed_drops += 1;
            monitor.worst_suppressed_ms = monitor.worst_suppressed_ms.max(frame_ms);
            return;
        }

        let tag = match (is_spike, is_sustained) {
            (true, true) => "SPIKE+LOW",
            (true, false) => "SPIKE    ",
            (false, true) => "SUSTAINED",
            (false, false) => unreachable!(),
        };
        let speed_tag = if sim_speed.paused {
            "PAUSED".to_string()
        } else {
            format!("{:.0}x", sim_speed.multiplier)
        };
        let frame_top = format_scope_list(&sample.top_scopes(0.05, 6));
        let avg_top = format_avg_list(&stats.top_avg_scopes(0.05, 5));
        let ent_str = entities.summary();
        let suppressed_str = if monitor.suppressed_drops > 0 {
            format!(
                " | suppressed={} worst_suppressed={:.1}ms",
                monitor.suppressed_drops, monitor.worst_suppressed_ms
            )
        } else {
            String::new()
        };

        let line = format!(
            "[t=+{:.1}s match={} {}] {} | fps={:.1} (avg={:.1}) frame={:.1}ms cpu={:.2}ms (sim={:.2}ms ticks={}) | {} | frame_top=[{}] | avg_top=[{}]{}",
            monitor.uptime_secs,
            clock.formatted(),
            speed_tag,
            tag,
            instant_fps,
            rolling_fps,
            frame_ms,
            cpu_ms,
            sim_ms,
            sample.fixed_ticks,
            ent_str,
            frame_top,
            avg_top,
            suppressed_str,
        );
        monitor.write_line(&line);

        monitor.last_log_uptime = monitor.uptime_secs;
        if is_sustained {
            monitor.logged_sustained_drop = true;
        }
        monitor.suppressed_drops = 0;
        monitor.worst_suppressed_ms = 0.0;
    } else if monitor.logged_sustained_drop && rolling_fps >= cfg.perf.fps_drop_threshold + 5.0 {
        let suppressed_str = if monitor.suppressed_drops > 0 {
            format!(
                " (suppressed={} worst={:.1}ms)",
                monitor.suppressed_drops, monitor.worst_suppressed_ms
            )
        } else {
            String::new()
        };
        let line = format!(
            "[t=+{:.1}s match={}] RECOVERED | fps={:.1} (avg={:.1}) frame={:.1}ms{}",
            monitor.uptime_secs,
            clock.formatted(),
            instant_fps,
            rolling_fps,
            frame_ms,
            suppressed_str,
        );
        monitor.write_line(&line);
        monitor.logged_sustained_drop = false;
        monitor.suppressed_drops = 0;
        monitor.worst_suppressed_ms = 0.0;
    }
}

/// Client performance monitoring plugin (included in `AppPlugins` and enabled by default at game start).
/// Measures full-frame timing (`First` -> `Last`), detects FPS drops & frame spikes across all
/// `sim` and `app` modules, and writes structured diagnostics to `config.toml`'s `[perf].log_file`.
pub struct AppPerfPlugin;

impl Plugin for AppPerfPlugin {
    fn build(&self, app: &mut App) {
        if !app.world().contains_resource::<PerfCollector>() {
            app.init_resource::<PerfCollector>();
        }
        if !app.world().contains_resource::<PerfRollingStats>() {
            app.init_resource::<PerfRollingStats>();
        }
        app.init_resource::<PerfMonitorState>()
            .add_systems(Startup, init_app_perf_logger)
            .add_observer(on_match_reset_perf)
            .add_systems(First, perf_begin(PerfScope::FrameTotal))
            .add_systems(
                Last,
                (perf_end(PerfScope::FrameTotal), evaluate_frame_perf_and_log).chain(),
            );
    }
}
