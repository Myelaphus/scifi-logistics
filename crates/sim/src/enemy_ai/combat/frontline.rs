use bevy::prelude::*;
use rand::RngExt;
use std::collections::{HashMap, HashSet};

use crate::battle_groups::{BattleGroupsState, SectorLineOrientation, is_sector_majority_lake};
use crate::config::GameConfig;
use crate::core::SimRng;
use crate::enemy_ai::combat::intel::SectorIntelGrid;
use crate::enemy_ai::combat::tactics::{
    assign_hold_with_retreat, is_hold_line_reachable, lane_dry_fraction, lane_territory_fractions,
    occupied_by_other_red_groups,
};
use crate::nav::NavGrid;
use crate::territory::TerritoryState;
use crate::types::Faction;

/// Match-specific front-shaping style rolled via `SimRng` so Red maintains a unified front
/// across matches while varying *how* it prioritizes rows and advances its line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FrontAdvanceStyle {
    /// Advances the entire line cohesively, keeping column stagger tight.
    #[default]
    UnifiedWave,
    /// Leads pushes with the Northern wing and echelons Center/South forward behind it.
    RollingEchelonNorth,
    /// Leads pushes with the Southern wing and echelons Center/North forward behind it.
    RollingEchelonSouth,
    /// Anchors and drives the central sector first, then brings both flanks forward.
    CenterWedge,
    /// Drives both outer wings forward, then brings the center forward to close the front.
    FlankPincer,
}

impl FrontAdvanceStyle {
    pub const ALL: [Self; 5] = [
        Self::UnifiedWave,
        Self::RollingEchelonNorth,
        Self::RollingEchelonSouth,
        Self::CenterWedge,
        Self::FlankPincer,
    ];

    /// Natural affinity bonus for pushing/prioritizing `row` on a `rows`-tall map.
    pub fn row_affinity(self, row: usize, rows: usize, center_row: usize) -> f32 {
        if rows <= 1 {
            return 0.0;
        }
        let norm = row as f32 / (rows - 1) as f32; // 0.0 = South, 1.0 = North
        let center_norm = center_row as f32 / (rows - 1) as f32;
        match self {
            Self::UnifiedWave => 4.0 - (norm - center_norm).abs() * 4.0,
            Self::RollingEchelonNorth => norm * 14.0,
            Self::RollingEchelonSouth => (1.0 - norm) * 14.0,
            Self::CenterWedge => (1.0 - (norm - center_norm).abs() * 2.0).max(0.0) * 14.0,
            Self::FlankPincer => ((norm - 0.5).abs() * 2.0) * 14.0,
        }
    }
}

/// Persistent per-match strategic personality and dynamic front-focus state for Red AI.
/// Driven strictly by `SimRng` so behavior varies substantially from match to match while
/// remaining replayable for a given match seed.
#[derive(Clone, Debug, Default)]
pub struct FrontStrategy {
    pub initialized: bool,
    pub style: FrontAdvanceStyle,
    /// Match-specific variable priority order of sector rows (`0..rows`) for early-game
    /// coverage before Red has enough BGs to cover every row.
    pub row_priority: Vec<usize>,
    /// Per-row random weight bias (`[-8.0..=8.0]`) rolled per match and gently drifted over time.
    pub row_bias: Vec<f32>,
    /// Current primary push-focus row (shifted periodically during the match via `SimRng`).
    pub active_push_row: usize,
    /// Countdown until Red next re-evaluates its dynamic push focus and echelon wing.
    pub focus_shift_timer: f32,
    /// Max columns a leading push/echelon BG may lead ahead of `front_col` into neutral ground
    /// before pausing for the rest of the front to catch up (`1..=3`).
    pub max_salient_lead: usize,
    /// Cooldown accumulator for staggered neutral-territory catch-up and echelon probes.
    pub catchup_cooldown: f32,
    /// Last ready BG roster count that underwent unified front reconciliation.
    pub last_reconciled_ready_count: usize,
}

impl FrontStrategy {
    /// Initializes match-specific strategy, randomized row priority order, and push focus.
    pub fn ensure_initialized(&mut self, rows: usize, center_row: usize, sim_rng: &mut SimRng) {
        if self.initialized && self.row_priority.len() == rows && self.row_bias.len() == rows {
            return;
        }
        self.initialized = true;
        let style_idx = sim_rng.rng.random_range(0..FrontAdvanceStyle::ALL.len());
        self.style = FrontAdvanceStyle::ALL[style_idx];

        self.row_bias = (0..rows)
            .map(|_| sim_rng.rng.random_range(-8.0_f32..=8.0_f32))
            .collect();

        // Build style-weighted row priority order with randomized jitter so no two matches
        // blindly pick the exact same early-game rows.
        let mut scored_rows: Vec<(f32, usize)> = (0..rows)
            .map(|r| {
                let s = self.style.row_affinity(r, rows, center_row)
                    + self.row_bias[r]
                    + sim_rng.rng.random_range(-6.0_f32..=6.0_f32);
                (s, r)
            })
            .collect();
        scored_rows.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        self.row_priority = scored_rows.into_iter().map(|(_, r)| r).collect();

        self.active_push_row = self.row_priority.first().copied().unwrap_or(center_row);
        self.focus_shift_timer = sim_rng.rng.random_range(20.0_f32..=40.0_f32);
        self.max_salient_lead = match self.style {
            FrontAdvanceStyle::UnifiedWave => sim_rng.rng.random_range(1..=2),
            _ => sim_rng.rng.random_range(2..=3),
        };
        self.catchup_cooldown = 0.0;
        self.last_reconciled_ready_count = 0;
    }

    /// Periodically shifts the AI's dynamic push focus toward open/weakly-held rows with
    /// stochastic variation via `SimRng`, keeping each match unpredictable.
    #[allow(clippy::too_many_arguments)]
    pub fn tick_dynamic_focus(
        &mut self,
        dt: f32,
        rows: usize,
        center_row: usize,
        front_col: usize,
        blue_col: usize,
        red_hub_pos: Vec2,
        intel: &SectorIntelGrid,
        nav: &NavGrid,
        territory: &TerritoryState,
        sim_rng: &mut SimRng,
        cfg: &GameConfig,
    ) {
        self.catchup_cooldown = (self.catchup_cooldown - dt).max(0.0);
        self.focus_shift_timer -= dt;
        if self.focus_shift_timer > 0.0 || rows == 0 {
            return;
        }
        self.focus_shift_timer = sim_rng.rng.random_range(22.0_f32..=44.0_f32);

        // Gently drift row biases so Red adapts its preferences organically mid-match
        for b in &mut self.row_bias {
            *b = (*b + sim_rng.rng.random_range(-3.0_f32..=3.0_f32)).clamp(-9.0, 9.0);
        }

        let probe_col = front_col.saturating_sub(1).max(blue_col);
        let mut best: Option<(f32, usize)> = None;
        for r in 0..rows {
            let cell = (probe_col, r);
            if is_sector_majority_lake(cell, nav, cfg) {
                continue;
            }
            let dry = lane_dry_fraction(&[cell], nav, cfg);
            if dry < 0.35
                || !is_hold_line_reachable(
                    red_hub_pos,
                    &[cell],
                    SectorLineOrientation::NorthSouth,
                    nav,
                    cfg,
                )
            {
                continue;
            }
            let blue_pwr = intel.lane_blue_power(&[cell], false);
            let (bf, _) = lane_territory_fractions(&[cell], territory, cfg);
            let heat = intel.lane_attrition(&[cell]);
            let affinity = self.style.row_affinity(r, rows, center_row);
            let bias = self.row_bias.get(r).copied().unwrap_or(0.0);
            let rand_roll = sim_rng.rng.random_range(0.0_f32..=18.0_f32);
            // Slightly prefer exploring a fresh axis instead of repeating the exact same row
            let novelty = if r.abs_diff(self.active_push_row) >= 2 {
                5.0
            } else {
                0.0
            };
            let score = dry * 25.0 + affinity + bias + rand_roll + novelty
                - blue_pwr * 2.5
                - bf * 15.0
                - heat * 1.5;
            if best.is_none_or(|(bs, _)| score > bs) {
                best = Some((score, r));
            }
        }
        if let Some((_, chosen_row)) = best {
            self.active_push_row = chosen_row;
        }
    }

    /// Priority weight for covering or pushing `row` (combines strategy style, randomized bias,
    /// live Blue threat/territory approaching Red, and active push focus).
    #[allow(clippy::too_many_arguments)]
    pub fn row_importance(
        &self,
        row: usize,
        rows: usize,
        center_row: usize,
        front_col: usize,
        intel: &SectorIntelGrid,
        territory: &TerritoryState,
        cfg: &GameConfig,
    ) -> f32 {
        let rank_bonus = self
            .row_priority
            .iter()
            .position(|&r| r == row)
            .map(|idx| (rows.saturating_sub(idx)) as f32 * 2.2)
            .unwrap_or(0.0);
        let bias = self.row_bias.get(row).copied().unwrap_or(0.0);
        let focus_bonus = if row.abs_diff(self.active_push_row) <= 1 {
            8.0 - row.abs_diff(self.active_push_row) as f32 * 3.0
        } else {
            0.0
        };
        let check_col = front_col.saturating_sub(1);
        let blue_pwr = intel.lane_blue_power(&[(front_col, row), (check_col, row)], true);
        let (bf, _) =
            lane_territory_fractions(&[(front_col, row), (check_col, row)], territory, cfg);
        let threat_bonus = blue_pwr * 4.5 + bf * 30.0;
        self.style.row_affinity(row, rows, center_row)
            + rank_bonus
            + bias
            + focus_bonus
            + threat_bonus
    }
}

/// Partitions a sorted list of `target_rows` into disjoint contiguous vertical bands for `num_groups`
/// battle groups (each band width in `min_w..=max_w`).
///
/// - When `num_groups * max_w >= target_rows.len()`, **every row in `target_rows` is covered**
///   with zero gaps, giving narrower (denser) bands to higher-importance rows and wider bands to
///   quieter flanks.
/// - When `num_groups * max_w < target_rows.len()` (early game), selects `num_groups` disjoint
///   contiguous bands covering the highest-importance rows (threatened rows + match strategy).
#[allow(clippy::too_many_arguments)]
pub(crate) fn partition_rows_for_groups(
    target_rows: &[usize],
    num_groups: usize,
    rows: usize,
    center_row: usize,
    front_col: usize,
    strategy: &FrontStrategy,
    intel: &SectorIntelGrid,
    territory: &TerritoryState,
    cfg: &GameConfig,
) -> Vec<Vec<usize>> {
    if target_rows.is_empty() || num_groups == 0 {
        return Vec::new();
    }
    let min_w = cfg.battle_groups.min_sectors_per_group.max(1);
    let max_w = cfg.battle_groups.max_sectors_per_group.max(min_w);

    let mut sorted_rows = target_rows.to_vec();
    sorted_rows.sort_unstable();
    sorted_rows.dedup();

    // Split `sorted_rows` into contiguous vertical runs (e.g. `[0..=4]` and `[7..=11]` when
    // an active operation task-force holds rows `[5, 6]`).
    let mut runs: Vec<Vec<usize>> = Vec::new();
    for r in sorted_rows {
        if let Some(last) = runs.last_mut()
            && *last.last().unwrap() + 1 == r
        {
            last.push(r);
        } else {
            runs.push(vec![r]);
        }
    }

    let row_imp = |r: usize| -> f32 {
        strategy.row_importance(r, rows, center_row, front_col, intel, territory, cfg)
    };

    let total_rows: usize = runs.iter().map(Vec::len).sum();
    let max_coverable = num_groups.saturating_mul(max_w);

    // Case 1: Enough BGs to cover ALL target rows -> allocate BGs proportionally across runs
    // and partition every run completely with zero uncovered gaps!
    if max_coverable >= total_rows {
        let mut run_groups: Vec<usize> = runs
            .iter()
            .map(|run| run.len().div_ceil(max_w).max(1))
            .collect();
        let mut assigned: usize = run_groups.iter().sum();

        // If minimum-per-run exceeds `num_groups` (many tiny fragmented runs), prioritize runs by
        // total importance and drop the lowest-priority run until `assigned <= num_groups`.
        if assigned > num_groups {
            let mut run_order: Vec<usize> = (0..runs.len()).collect();
            run_order.sort_by(|&a, &b| {
                let sa: f32 = runs[a].iter().map(|&r| row_imp(r)).sum();
                let sb: f32 = runs[b].iter().map(|&r| row_imp(r)).sum();
                sb.total_cmp(&sa)
            });
            run_groups.fill(0);
            let mut left = num_groups;
            for idx in run_order {
                if left == 0 {
                    break;
                }
                let want = runs[idx].len().div_ceil(max_w).max(1).min(left);
                run_groups[idx] = want;
                left -= want;
            }
            assigned = num_groups - left;
        }

        // Distribute remaining BGs to tighten bands (favoring runs with higher average importance
        // and more rows per currently-assigned BG, capped at `run.len() / min_w`).
        while assigned < num_groups {
            let best_run = (0..runs.len())
                .filter(|&i| {
                    let cap = (runs[i].len() / min_w).max(1);
                    run_groups[i] < cap
                })
                .max_by(|&a, &b| {
                    let cur_w_a = runs[a].len() as f32 / run_groups[a].max(1) as f32;
                    let cur_w_b = runs[b].len() as f32 / run_groups[b].max(1) as f32;
                    let imp_a = runs[a].iter().map(|&r| row_imp(r)).sum::<f32>()
                        / runs[a].len().max(1) as f32;
                    let imp_b = runs[b].iter().map(|&r| row_imp(r)).sum::<f32>()
                        / runs[b].len().max(1) as f32;
                    (cur_w_a * 20.0 + imp_a).total_cmp(&(cur_w_b * 20.0 + imp_b))
                });
            let Some(idx) = best_run else {
                break;
            };
            run_groups[idx] += 1;
            assigned += 1;
        }

        let mut bands: Vec<Vec<usize>> = Vec::new();
        for (run, &k) in runs.iter().zip(&run_groups) {
            if k == 0 || run.is_empty() {
                continue;
            }
            bands.extend(partition_single_run_completely(
                run, k, min_w, max_w, &row_imp,
            ));
        }
        bands.sort_by_key(|b| b[0]);
        return bands;
    }

    // Case 2: Early game (`num_groups * max_w < total_rows`) -> cannot cover every row yet!
    // Pick `num_groups` disjoint contiguous bands of width `desired_w` prioritizing live Blue
    // threats and the match's randomized `FrontStrategy` row order.
    let desired_w = if num_groups <= 2 {
        2usize.clamp(min_w, max_w)
    } else {
        // With 3+ BGs approaching full-front coverage, stretch to `max_w` (3) so gaps close fast
        max_w
    };

    let mut used_rows: HashSet<usize> = HashSet::new();
    let mut chosen: Vec<Vec<usize>> = Vec::with_capacity(num_groups);
    for _ in 0..num_groups {
        let mut best_band: Option<(f32, Vec<usize>)> = None;
        for run in &runs {
            // Find maximal unused sub-runs inside `run`
            let mut sub_start = 0usize;
            while sub_start < run.len() {
                while sub_start < run.len() && used_rows.contains(&run[sub_start]) {
                    sub_start += 1;
                }
                if sub_start >= run.len() {
                    break;
                }
                let mut sub_end = sub_start;
                while sub_end < run.len() && !used_rows.contains(&run[sub_end]) {
                    sub_end += 1;
                }
                let sub = &run[sub_start..sub_end];
                let w = desired_w.min(sub.len());
                if w >= min_w {
                    for start in 0..=(sub.len() - w) {
                        let cand = &sub[start..(start + w)];
                        let avg_imp = cand.iter().map(|&r| row_imp(r)).sum::<f32>() / w as f32;
                        // Prefer bands that align neatly on width boundaries so later BGs fit cleanly
                        let leftover_left = start;
                        let leftover_right = sub.len() - (start + w);
                        let orphan_penalty = if (leftover_left == 1 && min_w > 1)
                            || (leftover_right == 1 && min_w > 1)
                        {
                            6.0
                        } else {
                            0.0
                        };
                        let score = avg_imp + (w as f32) * 3.0 - orphan_penalty;
                        if best_band.as_ref().is_none_or(|(bs, _)| score > *bs) {
                            best_band = Some((score, cand.to_vec()));
                        }
                    }
                }
                sub_start = sub_end;
            }
        }
        let Some((_, band)) = best_band else {
            break;
        };
        for &r in &band {
            used_rows.insert(r);
        }
        chosen.push(band);
    }
    chosen.sort_by_key(|b| b[0]);
    chosen
}

/// Splits a single contiguous run of rows into `k` contiguous bands covering 100% of `run`,
/// placing narrower (higher-density) bands on the highest-importance rows and wider bands on
/// quieter rows.
fn partition_single_run_completely(
    run: &[usize],
    k: usize,
    min_w: usize,
    max_w: usize,
    row_imp: &dyn Fn(usize) -> f32,
) -> Vec<Vec<usize>> {
    let k = k.max(1).min(run.len().div_ceil(min_w).max(1));
    let base = (run.len() / k).clamp(min_w, max_w);
    let mut widths = vec![base; k];
    let mut total: usize = widths.iter().sum();

    // Estimate each slot's approximate importance so extra rows go to QUIETER slots (leaving
    // high-importance / push / contested slots narrower and denser!)
    let mut slot_order: Vec<usize> = (0..k).collect();
    slot_order.sort_by(|&a, &b| {
        let ra = run[(a * run.len() / k).min(run.len() - 1)];
        let rb = run[(b * run.len() / k).min(run.len() - 1)];
        row_imp(ra).total_cmp(&row_imp(rb))
    });

    let mut safety = 0usize;
    while total < run.len() && safety < 64 {
        safety += 1;
        let mut grew = false;
        for &slot in &slot_order {
            if total >= run.len() {
                break;
            }
            if widths[slot] < max_w {
                widths[slot] += 1;
                total += 1;
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    while total > run.len() && safety < 128 {
        safety += 1;
        let mut shrank = false;
        for &slot in slot_order.iter().rev() {
            if total <= run.len() {
                break;
            }
            if widths[slot] > min_w {
                widths[slot] -= 1;
                total -= 1;
                shrank = true;
            }
        }
        if !shrank {
            break;
        }
    }

    let mut out = Vec::with_capacity(k);
    let mut cursor = 0usize;
    for w in widths {
        if cursor >= run.len() {
            break;
        }
        let end = (cursor + w).min(run.len());
        out.push(run[cursor..end].to_vec());
        cursor = end;
    }
    out
}

/// Lake- and obstacle-resilient placement of a BG's assigned vertical `band` near `target_col`.
///
/// BGs do not have to share the exact same sector column: if a lake or obstacle blocks `band` at
/// `target_col`, this checks 1 column East, 1 column West (only if neutral/safe), further East,
/// and finally falls back to the largest dry contiguous sub-slice of `band` at `target_col` so
/// terrain obstacles never leave permanent wide holes in the front.
#[allow(clippy::too_many_arguments)]
pub(crate) fn pick_band_column_cells(
    bgs: &BattleGroupsState,
    gid: u32,
    band: &[usize],
    target_col: usize,
    hub_shield_col: usize,
    blue_col: usize,
    cols: usize,
    origin: Vec2,
    nav: &NavGrid,
    territory: &TerritoryState,
    intel: &SectorIntelGrid,
    cfg: &GameConfig,
) -> Option<Vec<(usize, usize)>> {
    if band.is_empty() {
        return None;
    }
    let occupied = occupied_by_other_red_groups(bgs, gid);
    let max_col = hub_shield_col.min(cols.saturating_sub(1));
    let desired_col = target_col.min(max_col);

    let is_valid_cells = |cells: &[(usize, usize)], min_dry: f32| -> bool {
        !cells.is_empty()
            && !cells.iter().any(|c| occupied.contains(c))
            && !cells.iter().any(|&c| is_sector_majority_lake(c, nav, cfg))
            && lane_dry_fraction(cells, nav, cfg) >= min_dry
            && is_hold_line_reachable(origin, cells, SectorLineOrientation::NorthSouth, nav, cfg)
    };

    // 1. Ideal: full band at `desired_col`
    let direct: Vec<(usize, usize)> = band.iter().map(|&r| (desired_col, r)).collect();
    if is_valid_cells(&direct, 0.35) {
        return Some(direct);
    }

    // 2. Step 1 column West around a lake if safe/neutral, or 1 column East behind the lake
    let mut alt_cols: Vec<usize> = Vec::new();
    if desired_col > blue_col {
        let west_col = desired_col - 1;
        let west_cells: Vec<(usize, usize)> = band.iter().map(|&r| (west_col, r)).collect();
        let (bf, _) = lane_territory_fractions(&west_cells, territory, cfg);
        let bp = intel.lane_blue_power(&west_cells, false);
        if bf < 0.25 && bp < 2.5 && is_valid_cells(&west_cells, 0.40) {
            return Some(west_cells);
        }
    }
    if desired_col < max_col {
        alt_cols.push(desired_col + 1);
    }
    for c in (desired_col + 2)..=max_col {
        alt_cols.push(c);
    }
    for &c in &alt_cols {
        let cand: Vec<(usize, usize)> = band.iter().map(|&r| (c, r)).collect();
        if is_valid_cells(&cand, 0.35) {
            return Some(cand);
        }
    }

    // 3. Fallback: largest contiguous dry sub-slice of `band` at `desired_col` or `desired_col + 1`
    let mut try_cols = vec![desired_col];
    if desired_col < max_col {
        try_cols.push(desired_col + 1);
    }
    let min_w = cfg.battle_groups.min_sectors_per_group.max(1);
    for &c in &try_cols {
        let mut best_sub: Option<(usize, f32, Vec<usize>)> = None;
        for start in 0..band.len() {
            for end in (start + min_w)..=band.len() {
                let sub: Vec<(usize, usize)> = band[start..end].iter().map(|&r| (c, r)).collect();
                if !is_valid_cells(&sub, 0.25) {
                    continue;
                }
                let dry = lane_dry_fraction(&sub, nav, cfg);
                let len = sub.len();
                if best_sub
                    .as_ref()
                    .is_none_or(|(bl, bd, _)| len > *bl || (len == *bl && dry > *bd))
                {
                    best_sub = Some((len, dry, band[start..end].to_vec()));
                }
            }
        }
        if let Some((_, _, sub_rows)) = best_sub {
            return Some(sub_rows.into_iter().map(|r| (c, r)).collect());
        }
    }

    None
}

/// Sorts `group_ids` monotonically South-to-North by their current average Hold row (falling back
/// to `red_row` if unassigned) so matching them 1-to-1 to South-to-North bands minimizes lateral
/// criss-crossing across the map.
pub(crate) fn sort_groups_south_to_north(
    bgs: &BattleGroupsState,
    group_ids: &[u32],
    red_row: usize,
) -> Vec<u32> {
    let mut keyed: Vec<(f32, u32)> = group_ids
        .iter()
        .map(|&gid| {
            let avg_r = bgs
                .group(Faction::Red, gid)
                .filter(|g| !g.hold_sector_line.is_empty())
                .map(|g| {
                    let sum: usize = g.hold_sector_line.iter().map(|&(_, r)| r).sum();
                    sum as f32 / g.hold_sector_line.len() as f32
                })
                .unwrap_or(red_row as f32);
            (avg_r, gid)
        })
        .collect();
    keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    keyed.into_iter().map(|(_, gid)| gid).collect()
}

/// Assigns non-task-force ("screen") ready BGs during an active offensive/defensive operation
/// (`FlankingHook`, `LocalBreakthrough`, `ContainThrust`, `FeintAndShift`, `DefendHub::High`)
/// to seal every remaining uncovered sector row across the map instead of piling onto one flank.
#[allow(clippy::too_many_arguments)]
pub(crate) fn assign_surplus_front_screen(
    bgs: &mut BattleGroupsState,
    surplus_group_ids: &[u32],
    task_force_ids: &HashSet<u32>,
    screen_col: usize,
    hub_shield_col: usize,
    blue_col: usize,
    cols: usize,
    rows: usize,
    red_row: usize,
    center_row: usize,
    red_hub_pos: Vec2,
    blue_hub_pos: Option<Vec2>,
    strategy: &FrontStrategy,
    intel: &SectorIntelGrid,
    nav: &NavGrid,
    territory: &TerritoryState,
    cfg: &GameConfig,
) {
    if surplus_group_ids.is_empty() {
        return;
    }
    let mut covered_by_task_force: HashSet<usize> = HashSet::new();
    for g in bgs.groups(Faction::Red) {
        if task_force_ids.contains(&g.id) {
            for &(_, r) in &g.hold_sector_line {
                covered_by_task_force.insert(r);
            }
        }
    }
    let mut uncovered_rows: Vec<usize> = (0..rows)
        .filter(|r| !covered_by_task_force.contains(r))
        .collect();
    if uncovered_rows.is_empty() {
        uncovered_rows = (0..rows).collect();
    }

    let bands = partition_rows_for_groups(
        &uncovered_rows,
        surplus_group_ids.len(),
        rows,
        center_row,
        screen_col,
        strategy,
        intel,
        territory,
        cfg,
    );
    let ordered_gids = sort_groups_south_to_north(bgs, surplus_group_ids, red_row);

    for (gid, band) in ordered_gids.into_iter().zip(bands) {
        // Keep a screen BG's current forward column if it's already west of `screen_col`
        let desired_col = bgs
            .group(Faction::Red, gid)
            .and_then(|g| g.hold_sector_line.first().map(|&(c, _)| c))
            .filter(|&c| c <= screen_col && c >= screen_col.saturating_sub(2))
            .unwrap_or(screen_col);
        if let Some(cells) = pick_band_column_cells(
            bgs,
            gid,
            &band,
            desired_col,
            hub_shield_col,
            blue_col,
            cols,
            red_hub_pos,
            nav,
            territory,
            intel,
            cfg,
        ) {
            assign_hold_with_retreat(
                bgs,
                gid,
                cells,
                SectorLineOrientation::NorthSouth,
                None,
                hub_shield_col,
                cols,
                red_hub_pos,
                blue_hub_pos,
                nav,
                cfg,
            );
        }
    }
}

/// Checks whether the current ready Red BGs have row-stacking collisions, missing hold orders,
/// or sealable row gaps across `0..rows`, and reconciles them onto a unified disjoint front
/// while preserving forward progress.
#[allow(clippy::too_many_arguments)]
pub(crate) fn reconcile_unified_front_coverage(
    bgs: &mut BattleGroupsState,
    ready_groups: &[(u32, usize)],
    front_col: usize,
    hub_shield_col: usize,
    blue_col: usize,
    cols: usize,
    rows: usize,
    red_row: usize,
    center_row: usize,
    red_hub_pos: Vec2,
    blue_hub_pos: Option<Vec2>,
    strategy: &mut FrontStrategy,
    intel: &SectorIntelGrid,
    nav: &NavGrid,
    territory: &TerritoryState,
    cfg: &GameConfig,
) -> bool {
    if ready_groups.is_empty() || rows == 0 {
        return false;
    }
    let ready_ids: Vec<u32> = ready_groups.iter().map(|&(id, _)| id).collect();
    let max_w = cfg.battle_groups.max_sectors_per_group.max(1);
    let min_probe_col = front_col
        .saturating_sub(strategy.max_salient_lead)
        .max(blue_col);

    // Audit current coverage across all ready BGs
    let mut row_hits = vec![0usize; rows];
    let mut any_missing_or_rear = false;
    let mut any_horizontal = false;
    for &gid in &ready_ids {
        let Some(g) = bgs.group(Faction::Red, gid) else {
            continue;
        };
        if g.hold_sector_line.is_empty() {
            any_missing_or_rear = true;
            continue;
        }
        let first_c = g.hold_sector_line[0].0;
        let is_ew = g.hold_sector_line.len() > 1
            && g.hold_sector_line
                .iter()
                .all(|&(_, r)| r == g.hold_sector_line[0].1)
            && !g.hold_sector_line.iter().all(|&(c, _)| c == first_c);
        if is_ew
            || (g.hold_sector_line.len() == 1
                && g.hold_single_orientation == SectorLineOrientation::EastWest)
        {
            any_horizontal = true;
        }
        if first_c > front_col.saturating_add(1).min(hub_shield_col) {
            any_missing_or_rear = true;
        }
        let mut seen = HashSet::new();
        for &(_, r) in &g.hold_sector_line {
            if r < rows && seen.insert(r) {
                row_hits[r] += 1;
            }
        }
    }

    let dry_uncovered_rows = (0..rows)
        .filter(|&r| {
            row_hits[r] == 0
                && !is_sector_majority_lake((front_col, r), nav, cfg)
                && lane_dry_fraction(&[(front_col, r)], nav, cfg) >= 0.35
        })
        .count();
    let has_duplicate_row_stacking = row_hits.iter().any(|&c| c > 1) && dry_uncovered_rows > 0;
    let can_cover_full_front = ready_ids.len().saturating_mul(max_w) >= rows;
    let needs_full_front_seal = can_cover_full_front && dry_uncovered_rows > 0;
    let ready_count_changed = strategy.last_reconciled_ready_count != ready_ids.len();

    if !any_missing_or_rear
        && !any_horizontal
        && !has_duplicate_row_stacking
        && !needs_full_front_seal
        && !ready_count_changed
    {
        return false;
    }

    let all_rows: Vec<usize> = (0..rows).collect();
    let bands = partition_rows_for_groups(
        &all_rows,
        ready_ids.len(),
        rows,
        center_row,
        front_col,
        strategy,
        intel,
        territory,
        cfg,
    );
    let ordered_gids = sort_groups_south_to_north(bgs, &ready_ids, red_row);

    let mut changed_any = false;
    for (gid, band) in ordered_gids.into_iter().zip(bands) {
        let existing = bgs.group(Faction::Red, gid).map(|g| {
            (
                g.hold_sector_line.clone(),
                g.hold_single_orientation,
                g.hold_sector_line.first().map(|&(c, _)| c),
            )
        });
        let cur_col = existing.as_ref().and_then(|(_, _, c)| *c);
        // Preserve a BG's forward column if it is already within the active front/salient band
        let desired_col = match cur_col {
            Some(c) if c >= min_probe_col && c <= front_col => c,
            Some(c) if c < min_probe_col => min_probe_col,
            _ => front_col,
        };

        // Skip re-issuing identical Hold orders to prevent unnecessary order churn
        if let Some((ref cur_cells, orient, Some(c))) = existing
            && c == desired_col
            && orient == SectorLineOrientation::NorthSouth
            && cur_cells.len() == band.len()
            && cur_cells.iter().map(|&(_, r)| r).eq(band.iter().copied())
        {
            continue;
        }

        if let Some(cells) = pick_band_column_cells(
            bgs,
            gid,
            &band,
            desired_col,
            hub_shield_col,
            blue_col,
            cols,
            red_hub_pos,
            nav,
            territory,
            intel,
            cfg,
        ) && assign_hold_with_retreat(
            bgs,
            gid,
            cells,
            SectorLineOrientation::NorthSouth,
            None,
            hub_shield_col,
            cols,
            red_hub_pos,
            blue_hub_pos,
            nav,
            cfg,
        ) {
            changed_any = true;
        }
    }
    strategy.last_reconciled_ready_count = ready_ids.len();
    changed_any
}

/// Brings trailing BGs forward into neutral/uncontested sectors when other BGs have pushed West
/// ahead of them, and allows style-driven variable echelon probes (capped by `max_salient_lead`)
/// so the entire front advances dynamically without leaving gaping pockets behind.
#[allow(clippy::too_many_arguments)]
pub(crate) fn advance_trailing_neutral_and_echelon_probes(
    bgs: &mut BattleGroupsState,
    ready_groups: &[(u32, usize)],
    group_arrived: &HashMap<u32, bool>,
    front_col: &mut usize,
    hub_shield_col: usize,
    blue_col: usize,
    cols: usize,
    rows: usize,
    center_row: usize,
    red_hub_pos: Vec2,
    blue_hub_pos: Option<Vec2>,
    advance_cooldown: f32,
    strategy: &mut FrontStrategy,
    intel: &SectorIntelGrid,
    nav: &NavGrid,
    territory: &TerritoryState,
    cfg: &GameConfig,
) -> bool {
    if ready_groups.is_empty() || strategy.catchup_cooldown > 0.0 {
        return false;
    }

    let bg_cols: Vec<(u32, usize, Vec<usize>)> = ready_groups
        .iter()
        .filter_map(|&(gid, _)| {
            let g = bgs.group(Faction::Red, gid)?;
            let col = g.hold_sector_line.first()?.0;
            let mut band: Vec<usize> = g.hold_sector_line.iter().map(|&(_, r)| r).collect();
            band.sort_unstable();
            band.dedup();
            Some((gid, col, band))
        })
        .collect();
    if bg_cols.is_empty() {
        return false;
    }

    let lead_col = bg_cols
        .iter()
        .map(|&(_, c, _)| c)
        .min()
        .unwrap_or(*front_col);
    let mut advanced_any = false;

    // 1. Neutral-territory catch-up: any arrived BG trailing East of `lead_col` steps 1 column
    //    West if the sector ahead of its band is dry and neutral/lightly-held, pulling the whole
    //    front forward behind an offensive push!
    for (gid, cur_col, band) in &bg_cols {
        if *cur_col <= lead_col || *cur_col <= blue_col {
            continue;
        }
        if !group_arrived.get(gid).copied().unwrap_or(false) {
            continue;
        }
        let next_col = *cur_col - 1;
        let probe_cells: Vec<(usize, usize)> = band.iter().map(|&r| (next_col, r)).collect();
        let (bf, _) = lane_territory_fractions(&probe_cells, territory, cfg);
        let bp = intel.lane_blue_power(&probe_cells, false);
        if bf < 0.25
            && bp < 2.5
            && let Some(cells) = pick_band_column_cells(
                bgs,
                *gid,
                band,
                next_col,
                hub_shield_col,
                blue_col,
                cols,
                red_hub_pos,
                nav,
                territory,
                intel,
                cfg,
            )
            && cells.first().is_some_and(|&(c, _)| c < *cur_col)
            && assign_hold_with_retreat(
                bgs,
                *gid,
                cells,
                SectorLineOrientation::NorthSouth,
                None,
                hub_shield_col,
                cols,
                red_hub_pos,
                blue_hub_pos,
                nav,
                cfg,
            )
        {
            advanced_any = true;
        }
    }

    // 2. Style-driven variable echelon probe (when >= 3 ready BGs and no catch-up just fired):
    //    pick the highest-affinity arrived BG within `max_salient_lead` facing open neutral ground
    //    and advance it 1 column West so different matches lead with different wings/wedges!
    if !advanced_any && bg_cols.len() >= 3 && strategy.style != FrontAdvanceStyle::UnifiedWave {
        let min_probe_col = (*front_col)
            .saturating_sub(strategy.max_salient_lead)
            .max(blue_col);
        let mut best_probe: Option<(f32, u32, usize, Vec<usize>)> = None;
        for (gid, cur_col, band) in &bg_cols {
            if *cur_col <= min_probe_col || *cur_col <= blue_col {
                continue;
            }
            if !group_arrived.get(gid).copied().unwrap_or(false) {
                continue;
            }
            let next_col = *cur_col - 1;
            let probe_cells: Vec<(usize, usize)> = band.iter().map(|&r| (next_col, r)).collect();
            let dry = lane_dry_fraction(&probe_cells, nav, cfg);
            let (bf, _) = lane_territory_fractions(&probe_cells, territory, cfg);
            let bp = intel.lane_blue_power(&probe_cells, false);
            if dry < 0.45 || bf >= 0.20 || bp >= 2.0 {
                continue;
            }
            let avg_imp = band
                .iter()
                .map(|&r| {
                    strategy.row_importance(r, rows, center_row, next_col, intel, territory, cfg)
                })
                .sum::<f32>()
                / band.len().max(1) as f32;
            if best_probe.as_ref().is_none_or(|(bs, ..)| avg_imp > *bs) {
                best_probe = Some((avg_imp, *gid, next_col, band.clone()));
            }
        }
        if let Some((_, gid, next_col, band)) = best_probe
            && let Some(cells) = pick_band_column_cells(
                bgs,
                gid,
                &band,
                next_col,
                hub_shield_col,
                blue_col,
                cols,
                red_hub_pos,
                nav,
                territory,
                intel,
                cfg,
            )
            && cells.first().is_some_and(|&(c, _)| c <= next_col)
            && assign_hold_with_retreat(
                bgs,
                gid,
                cells,
                SectorLineOrientation::NorthSouth,
                None,
                hub_shield_col,
                cols,
                red_hub_pos,
                blue_hub_pos,
                nav,
                cfg,
            )
        {
            advanced_any = true;
        }
    }

    if advanced_any {
        strategy.catchup_cooldown = (advance_cooldown * 0.65).max(3.5);
        // Smoothly pull `front_col` forward toward the median column of all ready BGs so the
        // front anchor follows the advancing army across neutral territory!
        let mut cur_cols: Vec<usize> = ready_groups
            .iter()
            .filter_map(|&(gid, _)| {
                bgs.group(Faction::Red, gid)
                    .and_then(|g| g.hold_sector_line.first().map(|&(c, _)| c))
            })
            .collect();
        if !cur_cols.is_empty() {
            cur_cols.sort_unstable();
            let median_col = cur_cols[cur_cols.len() / 2];
            if median_col < *front_col {
                *front_col = (*front_col).saturating_sub(1).max(median_col).max(blue_col);
            }
        }
    }

    advanced_any
}
