use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use bevy::prelude::*;

use crate::config::GameConfig;
use crate::core::{MatchState, SimSet};

/// Exhaustive set of instrumented simulation and client modules/plugins.
/// Each variant maps to a dedicated lock-free atomic slot in `PerfCollector`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(usize)]
pub enum PerfScope {
    FrameTotal = 0,
    SimTotal,
    SimSpatial,
    SimWater,
    SimNavGrid,
    SimFog,
    SimBattleGroups,
    SimTerritory,
    SimCombatPositions,
    SimPower,
    SimBuildings,
    SimEnemyAi,
    SimEnemyCombatAi,
    SimLogistics,
    SimCombatMove,
    SimCombatFire,
    SimFlight,
    SimCollisions,
    SimCleanup,
    AppCamera,
    AppFogOverlay,
    AppVisuals,
    AppRenderOverlays,
    AppUiInput,
    AppUiPanels,
}

impl PerfScope {
    pub const COUNT: usize = 25;

    pub const ALL: [PerfScope; Self::COUNT] = [
        Self::FrameTotal,
        Self::SimTotal,
        Self::SimSpatial,
        Self::SimWater,
        Self::SimNavGrid,
        Self::SimFog,
        Self::SimBattleGroups,
        Self::SimTerritory,
        Self::SimCombatPositions,
        Self::SimPower,
        Self::SimBuildings,
        Self::SimEnemyAi,
        Self::SimEnemyCombatAi,
        Self::SimLogistics,
        Self::SimCombatMove,
        Self::SimCombatFire,
        Self::SimFlight,
        Self::SimCollisions,
        Self::SimCleanup,
        Self::AppCamera,
        Self::AppFogOverlay,
        Self::AppVisuals,
        Self::AppRenderOverlays,
        Self::AppUiInput,
        Self::AppUiPanels,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    #[inline]
    pub const fn is_aggregate(self) -> bool {
        matches!(self, Self::FrameTotal | Self::SimTotal)
    }

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::FrameTotal => "FrameTotal",
            Self::SimTotal => "SimTotal",
            Self::SimSpatial => "SimSpatial",
            Self::SimWater => "SimWater",
            Self::SimNavGrid => "SimNavGrid",
            Self::SimFog => "SimFog",
            Self::SimBattleGroups => "SimBattleGroups",
            Self::SimTerritory => "SimTerritory",
            Self::SimCombatPositions => "SimCombatPositions",
            Self::SimPower => "SimPower",
            Self::SimBuildings => "SimBuildings",
            Self::SimEnemyAi => "SimEnemyAi",
            Self::SimEnemyCombatAi => "SimEnemyCombatAi",
            Self::SimLogistics => "SimLogistics",
            Self::SimCombatMove => "SimCombatMove",
            Self::SimCombatFire => "SimCombatFire",
            Self::SimFlight => "SimFlight",
            Self::SimCollisions => "SimCollisions",
            Self::SimCleanup => "SimCleanup",
            Self::AppCamera => "AppCamera",
            Self::AppFogOverlay => "AppFogOverlay",
            Self::AppVisuals => "AppVisuals",
            Self::AppRenderOverlays => "AppRenderOverlays",
            Self::AppUiInput => "AppUiInput",
            Self::AppUiPanels => "AppUiPanels",
        }
    }
}

/// Per-frame drained snapshot of module timings in milliseconds.
#[derive(Clone, Debug)]
pub struct PerfFrameSample {
    pub scope_ms: [f32; PerfScope::COUNT],
    pub scope_max_ms: [f32; PerfScope::COUNT],
    pub scope_calls: [u32; PerfScope::COUNT],
    pub fixed_ticks: u32,
}

impl Default for PerfFrameSample {
    fn default() -> Self {
        Self {
            scope_ms: [0.0; PerfScope::COUNT],
            scope_max_ms: [0.0; PerfScope::COUNT],
            scope_calls: [0; PerfScope::COUNT],
            fixed_ticks: 0,
        }
    }
}

impl PerfFrameSample {
    #[inline]
    pub fn ms(&self, scope: PerfScope) -> f32 {
        self.scope_ms[scope.index()]
    }

    /// Returns the top non-aggregate modules exceeding `min_ms`, sorted descending by elapsed ms.
    pub fn top_scopes(&self, min_ms: f32, limit: usize) -> Vec<(PerfScope, f32, u32)> {
        let mut items: Vec<(PerfScope, f32, u32)> = PerfScope::ALL
            .iter()
            .copied()
            .filter(|s| !s.is_aggregate())
            .filter_map(|s| {
                let ms = self.scope_ms[s.index()];
                let calls = self.scope_calls[s.index()];
                if ms >= min_ms && calls > 0 {
                    Some((s, ms, calls))
                } else {
                    None
                }
            })
            .collect();
        items.sort_by(|a, b| b.1.total_cmp(&a.1));
        items.truncate(limit);
        items
    }
}

/// RAII scope timer returned by `PerfCollector::scope()`.
pub struct PerfScopeGuard<'a> {
    collector: &'a PerfCollector,
    scope: PerfScope,
    start: Instant,
}

impl Drop for PerfScopeGuard<'_> {
    fn drop(&mut self) {
        if self.collector.is_enabled() {
            let elapsed_ns = self.start.elapsed().as_nanos().min(u64::MAX as u128) as u64;
            self.collector.record_ns(self.scope, elapsed_ns);
        }
    }
}

/// Lock-free atomic timing accumulator shared across all `sim` and `app` plugins via read-only `Res`.
///
/// Using atomic slots per `PerfScope` avoids mutable borrow contention so Bevy's multi-threaded
/// scheduler continues running independent systems in parallel at full speed.
#[derive(Resource)]
pub struct PerfCollector {
    epoch: Instant,
    enabled: AtomicBool,
    scope_start_ns: [AtomicU64; PerfScope::COUNT],
    frame_total_ns: [AtomicU64; PerfScope::COUNT],
    frame_max_ns: [AtomicU64; PerfScope::COUNT],
    frame_calls: [AtomicU32; PerfScope::COUNT],
    fixed_ticks_this_frame: AtomicU32,
}

impl Default for PerfCollector {
    fn default() -> Self {
        Self::new(true)
    }
}

impl PerfCollector {
    pub fn new(enabled: bool) -> Self {
        Self {
            epoch: Instant::now(),
            enabled: AtomicBool::new(enabled),
            scope_start_ns: std::array::from_fn(|_| AtomicU64::new(0)),
            frame_total_ns: std::array::from_fn(|_| AtomicU64::new(0)),
            frame_max_ns: std::array::from_fn(|_| AtomicU64::new(0)),
            frame_calls: std::array::from_fn(|_| AtomicU32::new(0)),
            fixed_ticks_this_frame: AtomicU32::new(0),
        }
    }

    #[inline]
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    #[inline]
    fn now_ns(&self) -> u64 {
        // Reserve 0 as "not started" sentinel by offsetting monotonic nanos by 1.
        self.epoch.elapsed().as_nanos().min((u64::MAX - 1) as u128) as u64 + 1
    }

    /// Marks the beginning of `scope` (paired with `end(scope)` in a sequential chain).
    #[inline]
    pub fn begin(&self, scope: PerfScope) {
        if !self.is_enabled() {
            return;
        }
        self.scope_start_ns[scope.index()].store(self.now_ns(), Ordering::Relaxed);
    }

    /// Marks the end of `scope` and accumulates elapsed wall-clock nanoseconds.
    #[inline]
    pub fn end(&self, scope: PerfScope) {
        if !self.is_enabled() {
            return;
        }
        let start = self.scope_start_ns[scope.index()].swap(0, Ordering::Relaxed);
        if start == 0 {
            return;
        }
        let now = self.now_ns();
        let elapsed = now.saturating_sub(start);
        self.record_ns(scope, elapsed);
    }

    /// Directly records a measured duration (in nanoseconds) for `scope`.
    #[inline]
    pub fn record_ns(&self, scope: PerfScope, elapsed_ns: u64) {
        let idx = scope.index();
        self.frame_total_ns[idx].fetch_add(elapsed_ns, Ordering::Relaxed);
        self.frame_calls[idx].fetch_add(1, Ordering::Relaxed);
        self.frame_max_ns[idx].fetch_max(elapsed_ns, Ordering::Relaxed);
    }

    /// Starts an RAII guard that automatically records elapsed time for `scope` on drop.
    #[inline]
    pub fn scope(&self, scope: PerfScope) -> PerfScopeGuard<'_> {
        PerfScopeGuard {
            collector: self,
            scope,
            start: Instant::now(),
        }
    }

    #[inline]
    pub fn increment_fixed_ticks(&self) {
        if self.is_enabled() {
            self.fixed_ticks_this_frame.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Atomically drains and resets all counters for the completed frame (or headless run).
    pub fn drain_frame(&self) -> PerfFrameSample {
        let mut sample = PerfFrameSample::default();
        for scope in PerfScope::ALL {
            let idx = scope.index();
            let total_ns = self.frame_total_ns[idx].swap(0, Ordering::Relaxed);
            let max_ns = self.frame_max_ns[idx].swap(0, Ordering::Relaxed);
            let calls = self.frame_calls[idx].swap(0, Ordering::Relaxed);
            sample.scope_ms[idx] = total_ns as f32 / 1_000_000.0;
            sample.scope_max_ms[idx] = max_ns as f32 / 1_000_000.0;
            sample.scope_calls[idx] = calls;
        }
        sample.fixed_ticks = self.fixed_ticks_this_frame.swap(0, Ordering::Relaxed);
        sample
    }
}

/// Rolling frame-time history and drop summary maintained across frames.
#[derive(Resource, Debug)]
pub struct PerfRollingStats {
    window_cap: usize,
    samples: VecDeque<PerfFrameSample>,
    pub total_frames: u64,
    pub drop_events: u64,
    pub spike_events: u64,
    pub sustained_events: u64,
    pub worst_frame_ms: f32,
    pub lowest_fps: f32,
    pub last_sample: Option<PerfFrameSample>,
}

impl Default for PerfRollingStats {
    fn default() -> Self {
        Self::new(60)
    }
}

impl PerfRollingStats {
    pub fn new(window_cap: usize) -> Self {
        let cap = window_cap.max(5);
        Self {
            window_cap: cap,
            samples: VecDeque::with_capacity(cap),
            total_frames: 0,
            drop_events: 0,
            spike_events: 0,
            sustained_events: 0,
            worst_frame_ms: 0.0,
            lowest_fps: f32::INFINITY,
            last_sample: None,
        }
    }

    pub fn set_window_cap(&mut self, cap: usize) {
        self.window_cap = cap.max(5);
        while self.samples.len() > self.window_cap {
            self.samples.pop_front();
        }
    }

    #[inline]
    pub fn window_len(&self) -> usize {
        self.samples.len()
    }

    pub fn record(&mut self, sample: PerfFrameSample) {
        let f_ms = sample.ms(PerfScope::FrameTotal);
        if f_ms > 0.001 {
            self.worst_frame_ms = self.worst_frame_ms.max(f_ms);
            let fps = 1000.0 / f_ms;
            if fps < self.lowest_fps {
                self.lowest_fps = fps;
            }
        }
        self.total_frames += 1;
        if self.samples.len() >= self.window_cap {
            self.samples.pop_front();
        }
        self.samples.push_back(sample.clone());
        self.last_sample = Some(sample);
    }

    pub fn avg_scope_ms(&self, scope: PerfScope) -> f32 {
        if self.samples.is_empty() {
            return 0.0;
        }
        let idx = scope.index();
        let sum: f32 = self.samples.iter().map(|s| s.scope_ms[idx]).sum();
        sum / self.samples.len() as f32
    }

    pub fn avg_frame_ms(&self) -> f32 {
        self.avg_scope_ms(PerfScope::FrameTotal)
    }

    pub fn avg_fps(&self) -> f32 {
        let avg_ms = self.avg_frame_ms();
        if avg_ms > 0.001 { 1000.0 / avg_ms } else { 0.0 }
    }

    pub fn top_avg_scopes(&self, min_ms: f32, limit: usize) -> Vec<(PerfScope, f32)> {
        let mut items: Vec<(PerfScope, f32)> = PerfScope::ALL
            .iter()
            .copied()
            .filter(|s| !s.is_aggregate())
            .filter_map(|s| {
                let avg = self.avg_scope_ms(s);
                if avg >= min_ms { Some((s, avg)) } else { None }
            })
            .collect();
        items.sort_by(|a, b| b.1.total_cmp(&a.1));
        items.truncate(limit);
        items
    }
}

/// System constructor marking the start of `scope` in a Bevy system chain.
pub fn perf_begin(scope: PerfScope) -> impl Fn(Option<Res<PerfCollector>>) {
    move |perf: Option<Res<PerfCollector>>| {
        if let Some(p) = perf {
            p.begin(scope);
        }
    }
}

/// System constructor marking the end of `scope` in a Bevy system chain.
pub fn perf_end(scope: PerfScope) -> impl Fn(Option<Res<PerfCollector>>) {
    move |perf: Option<Res<PerfCollector>>| {
        if let Some(p) = perf {
            p.end(scope);
        }
    }
}

fn sync_perf_config_on_startup(
    cfg: Option<Res<GameConfig>>,
    collector: Res<PerfCollector>,
    mut stats: ResMut<PerfRollingStats>,
) {
    if let Some(cfg) = cfg {
        collector.set_enabled(cfg.perf.enabled);
        stats.set_window_cap(cfg.perf.rolling_window_frames);
    }
}

fn begin_sim_tick(perf: Option<Res<PerfCollector>>) {
    if let Some(p) = perf {
        p.increment_fixed_ticks();
        p.begin(PerfScope::SimTotal);
    }
}

fn end_sim_tick(perf: Option<Res<PerfCollector>>) {
    if let Some(p) = perf {
        p.end(PerfScope::SimTotal);
    }
}

/// Pure headless simulation performance plugin (added to `SimPlugins` by default).
/// Measures `FixedUpdate` tick totals and `SimSet::Cleanup` boundaries while providing
/// `PerfCollector` to all simulation and client plugins.
pub struct PerfPlugin;

impl Plugin for PerfPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PerfCollector>()
            .init_resource::<PerfRollingStats>()
            .add_systems(Startup, sync_perf_config_on_startup)
            .add_systems(
                FixedUpdate,
                (
                    begin_sim_tick
                        .before(SimSet::Spatial)
                        .run_if(in_state(MatchState::Playing)),
                    perf_begin(PerfScope::SimCleanup)
                        .after(SimSet::Physics)
                        .before(SimSet::Cleanup)
                        .run_if(in_state(MatchState::Playing)),
                    perf_end(PerfScope::SimCleanup)
                        .after(SimSet::Cleanup)
                        .before(end_sim_tick)
                        .run_if(in_state(MatchState::Playing)),
                    end_sim_tick
                        .after(SimSet::Cleanup)
                        .run_if(in_state(MatchState::Playing)),
                ),
            );
    }
}
