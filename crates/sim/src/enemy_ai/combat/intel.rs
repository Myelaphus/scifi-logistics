use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

use crate::battle_groups::{sector_cell_center, sector_cell_for_pos, sector_grid_dims};
use crate::config::GameConfig;
use crate::fog::FogOfWar;
use crate::territory::TerritoryState;
use crate::types::*;

/// Per-sector fog-fair tactical intelligence tracked by Red's combat AI.
#[derive(Clone, Debug, Default)]
pub struct SectorIntelCell {
    /// Decaying estimate of Blue combat power observed in this sector (strictly via Red's fog).
    pub observed_blue_power: f32,
    /// Snapshot of `observed_blue_power` from a few seconds ago (detects Blue shifting/massing).
    pub prev_blue_power: f32,
    /// Decaying heat of recent Red combat drone casualties in this sector (flags hidden killzones).
    pub attrition_heat: f32,
    /// Seconds elapsed since Red last directly saw enemy units in this sector.
    pub staleness_secs: f32,
}

/// Detected Blue offensive thrust / salient pushing eastward past Red's frontline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlueThrust {
    pub col: usize,
    pub row: usize,
    pub power: f32,
    pub is_northern_half: bool,
}

/// Severity of known Blue forces threatening Red's Hub, scaling steeply with Hub proximity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum HubThreatLevel {
    /// No imminent threat near Red's Hub; offensive operations may proceed normally.
    #[default]
    None,
    /// Blue force has pushed deep into Red's half of the map (approaching Red's Hub):
    /// majority of ready BGs prioritize blocking & counterattacking over distant flanks.
    High,
    /// Blue force is on Red's doorstep (within ~3 sectors of Red's Hub, or on/behind `red_col`):
    /// ALL ready BGs rally immediately to defend the Hub and counterattack besiegers.
    Critical,
}

/// Fog-fair assessment of Blue forces threatening Red's Hub, ordered by urgency (closest &
/// strongest threats first).
#[derive(Clone, Debug, Default)]
pub struct HubThreat {
    pub level: HubThreatLevel,
    pub primary_col: usize,
    pub primary_row: usize,
    pub primary_power: f32,
    pub total_threat_power: f32,
    pub min_hub_dist: f32,
    /// Threatening sectors `((col, row), effective_power)` sorted from most urgent to least.
    pub threat_sectors: Vec<((usize, usize), f32)>,
}

/// Fog-fair battlefield intelligence grid maintained by Red's combat AI.
/// Updated exclusively from Red's `FogOfWar`, visible Blue units/trenches, territory borders,
/// and Red's own casualty positions.
#[derive(Clone, Debug, Default)]
pub struct SectorIntelGrid {
    pub cols: usize,
    pub rows: usize,
    pub cells: Vec<SectorIntelCell>,
    /// Last-seen live positions of Red combat entities so deaths stamp `attrition_heat`.
    tracked_red_units: HashMap<Entity, Vec2>,
    /// Accumulator for periodic `prev_blue_power` delta snapshots (~4.0s).
    delta_snapshot_timer: f32,
    /// Seconds of sustained high frontline attrition without advancing (triggers Feint & Shift).
    pub stalemate_secs: f32,
    /// Last recorded `red_front_col` to detect frontline stagnation.
    last_front_col: Option<usize>,
}

impl SectorIntelGrid {
    pub fn ensure_dims(&mut self, cfg: &GameConfig) {
        let (cols, rows) = sector_grid_dims(cfg);
        if self.cols != cols || self.rows != rows || self.cells.len() != cols * rows {
            self.cols = cols;
            self.rows = rows;
            self.cells = vec![SectorIntelCell::default(); cols * rows];
        }
    }

    #[inline]
    pub fn cell(&self, c: (usize, usize)) -> Option<&SectorIntelCell> {
        if c.0 < self.cols && c.1 < self.rows {
            self.cells.get(c.1 * self.cols + c.0)
        } else {
            None
        }
    }

    #[inline]
    fn cell_mut(&mut self, c: (usize, usize)) -> Option<&mut SectorIntelCell> {
        if c.0 < self.cols && c.1 < self.rows {
            self.cells.get_mut(c.1 * self.cols + c.0)
        } else {
            None
        }
    }

    /// Combat power weight of a single drone kind for threat estimation.
    #[inline]
    pub fn drone_power_weight(kind: DroneKind) -> f32 {
        match kind {
            DroneKind::LightCombat => 1.0,
            DroneKind::Commander => 1.5,
            DroneKind::Ifv => 2.2,
            DroneKind::HeavyCombat => 3.0,
            DroneKind::Artillery => 3.5,
            DroneKind::Apc => 0.8,
            _ => 0.0,
        }
    }

    /// Updates fog-fair enemy observations, decay, Red casualty `attrition_heat`, and stalemate timer.
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        dt: f32,
        cfg: &GameConfig,
        fog: &FogOfWar,
        front_col: usize,
        visible_blue_units: &[(Vec2, f32)],
        visible_blue_trenches: &[Vec2],
        live_red_combat: &[(Entity, Vec2)],
    ) {
        self.ensure_dims(cfg);
        if self.cells.is_empty() {
            return;
        }

        // 1. Decay existing observations & attrition heat smoothly
        let blue_decay = (-dt / 40.0).exp();
        let heat_decay = (-dt / 60.0).exp();
        for cell in &mut self.cells {
            cell.observed_blue_power *= blue_decay;
            if cell.observed_blue_power < 0.05 {
                cell.observed_blue_power = 0.0;
            }
            cell.attrition_heat *= heat_decay;
            if cell.attrition_heat < 0.05 {
                cell.attrition_heat = 0.0;
            }
            cell.staleness_secs = (cell.staleness_secs + dt).min(120.0);
        }

        // 2. Tally instantaneous observed Blue power per sector (strictly from Red-visible units)
        let mut instant_blue = vec![0.0_f32; self.cols * self.rows];
        for &(pos, weight) in visible_blue_units {
            let c = sector_cell_for_pos(pos, cfg);
            if c.0 < self.cols && c.1 < self.rows {
                instant_blue[c.1 * self.cols + c.0] += weight;
            }
        }
        for &pos in visible_blue_trenches {
            let c = sector_cell_for_pos(pos, cfg);
            if c.0 < self.cols && c.1 < self.rows {
                instant_blue[c.1 * self.cols + c.0] += 1.5;
            }
        }

        for r in 0..self.rows {
            for c in 0..self.cols {
                let idx = r * self.cols + c;
                let obs = instant_blue[idx];
                let center = sector_cell_center((c, r), cfg);
                if obs > 0.0 {
                    // Immediate update when enemies are spotted (fast rise, smooth persistence)
                    self.cells[idx].observed_blue_power =
                        self.cells[idx].observed_blue_power.max(obs);
                    self.cells[idx].staleness_secs = 0.0;
                } else if fog.is_visible(Faction::Red, center) {
                    // Red actively sees the sector center is clear -> decay old memory faster
                    self.cells[idx].observed_blue_power *= (-dt / 6.0).exp();
                    self.cells[idx].staleness_secs = 0.0;
                }
            }
        }

        // 3. Detect Red combat casualties since last tick and stamp `attrition_heat` at loss sector
        let mut alive_now: HashSet<Entity> = HashSet::with_capacity(live_red_combat.len());
        for &(e, _) in live_red_combat {
            alive_now.insert(e);
        }
        let mut lost_positions: Vec<Vec2> = Vec::new();
        self.tracked_red_units.retain(|&e, &mut last_pos| {
            if alive_now.contains(&e) {
                true
            } else {
                lost_positions.push(last_pos);
                false
            }
        });
        for &(e, pos) in live_red_combat {
            self.tracked_red_units.insert(e, pos);
        }
        let mut total_recent_heat = 0.0_f32;
        for pos in lost_positions {
            let c = sector_cell_for_pos(pos, cfg);
            if let Some(cell) = self.cell_mut(c) {
                cell.attrition_heat = (cell.attrition_heat + 2.5).min(30.0);
                // Taking fire/losses also reveals that enemy firepower covers this sector
                cell.observed_blue_power = cell.observed_blue_power.max(2.0);
            }
        }
        for cell in &self.cells {
            total_recent_heat += cell.attrition_heat;
        }

        // 4. Periodically snapshot `prev_blue_power` (~4s) to measure Blue troop movements/shifts
        self.delta_snapshot_timer += dt;
        if self.delta_snapshot_timer >= 4.0 {
            self.delta_snapshot_timer = 0.0;
            for cell in &mut self.cells {
                cell.prev_blue_power = cell.observed_blue_power;
            }
        }

        // 5. Track frontline stalemate duration (for triggering Feint & Shift)
        if self.last_front_col == Some(front_col) {
            if total_recent_heat >= 5.0 {
                self.stalemate_secs += dt;
            } else {
                self.stalemate_secs = (self.stalemate_secs - dt * 0.5).max(0.0);
            }
        } else {
            self.last_front_col = Some(front_col);
            self.stalemate_secs = 0.0;
        }
    }

    /// Manually injects attrition heat at `cell` (also handy for deterministic tests).
    #[allow(dead_code)]
    pub fn record_attrition(&mut self, cell: (usize, usize), amount: f32) {
        if let Some(c) = self.cell_mut(cell) {
            c.attrition_heat = (c.attrition_heat + amount).min(30.0);
        }
    }

    /// Sums observed Blue combat power across `cells` (plus optional adjacent west/east neighbors
    /// so flanking enemy forces right behind or in front of a Hold line are counted).
    pub fn lane_blue_power(&self, cells: &[(usize, usize)], include_adjacent: bool) -> f32 {
        let mut sum = 0.0_f32;
        for &(col, row) in cells {
            if let Some(c) = self.cell((col, row)) {
                sum += c.observed_blue_power;
            }
            if include_adjacent {
                if col > 0
                    && let Some(c) = self.cell((col - 1, row))
                {
                    sum += c.observed_blue_power * 0.65;
                }
                if col + 1 < self.cols
                    && let Some(c) = self.cell((col + 1, row))
                {
                    sum += c.observed_blue_power * 0.50;
                }
            }
        }
        sum
    }

    /// Sums recent Red attrition heat across `cells`.
    pub fn lane_attrition(&self, cells: &[(usize, usize)]) -> f32 {
        cells
            .iter()
            .filter_map(|&c| self.cell(c))
            .map(|c| c.attrition_heat)
            .sum()
    }

    /// Net change in observed Blue power across `cells` since the last snapshot (positive = Blue
    /// reinforcing/shifting into this area).
    pub fn half_map_blue_delta(&self, northern_half: bool) -> f32 {
        let mid = self.rows / 2;
        let row_range = if northern_half {
            mid..self.rows
        } else {
            0..mid
        };
        let mut delta = 0.0_f32;
        for r in row_range {
            for c in 0..self.cols {
                if let Some(cell) = self.cell((c, r)) {
                    delta += cell.observed_blue_power - cell.prev_blue_power;
                }
            }
        }
        delta
    }

    /// Weighted `(avg_col, avg_row, total_power)` centroid of observed Blue strength.
    pub fn blue_concentration_centroid(&self) -> Option<(f32, f32, f32)> {
        let mut w_col = 0.0_f32;
        let mut w_row = 0.0_f32;
        let mut total = 0.0_f32;
        for r in 0..self.rows {
            for c in 0..self.cols {
                let p = self.cells[r * self.cols + c].observed_blue_power;
                if p > 0.25 {
                    w_col += c as f32 * p;
                    w_row += r as f32 * p;
                    total += p;
                }
            }
        }
        if total < 2.0 {
            None
        } else {
            Some((w_col / total, w_row / total, total))
        }
    }

    /// Total observed Blue combat power across all rows in sector column `col`.
    pub fn column_blue_power(&self, col: usize) -> f32 {
        if col >= self.cols {
            return 0.0;
        }
        (0..self.rows)
            .map(|r| self.cells[r * self.cols + col].observed_blue_power)
            .sum()
    }

    /// Fog-fair Hub proximity threat assessment: scans the ENTIRE sector grid (including
    /// Red's Hub sector and sectors behind it) so Blue forces close to Red's Hub can never go
    /// undetected or be ignored in favor of distant northern/southern flanking lanes.
    ///
    /// Urgency scales steeply as opposing forces get closer to Red's Hub (`(red_col, red_row)`):
    /// - `Critical`: Blue force within ~3 sectors of Red's Hub (or on/behind `red_col`).
    /// - `High`: Blue force deep in Red's half of the map (within ~6 sectors of Red's Hub).
    /// - `None`: No nearby threat; standard frontline/offensive operations apply.
    pub fn assess_hub_threat(
        &self,
        red_col: usize,
        red_row: usize,
        blue_col: usize,
        territory: &TerritoryState,
        cfg: &GameConfig,
    ) -> HubThreat {
        if self.cols == 0 || self.rows == 0 {
            return HubThreat::default();
        }
        let mid_col = (blue_col + red_col) / 2;
        let cell_w = crate::battle_groups::sector_cell_size(cfg).x.max(100.0);
        // Keep Hub-defense radii physically consistent in world space across sector grid sizes
        // (~1480u critical perimeter, ~3000u high-alert perimeter).
        let crit_r = (1480.0 / cell_w).clamp(2.2, 3.5);
        let near_r = (1590.0 / cell_w).clamp(2.4, 3.8);
        let high_r = (3000.0 / cell_w).clamp(3.5, 6.5);
        let scan_r = high_r + 0.25;
        let mut scored: Vec<(f32, f32, (usize, usize), f32)> = Vec::new();
        let mut has_critical = false;
        let mut has_high = false;
        let mut total_threat_power = 0.0_f32;
        let mut min_hub_dist = f32::MAX;

        for col in 0..self.cols {
            for row in 0..self.rows {
                let d_col = col.abs_diff(red_col) as f32;
                let d_row = row.abs_diff(red_row) as f32;
                let d_hub = (d_col * d_col + d_row * d_row).sqrt();
                let on_or_behind_hub = col >= red_col && d_row <= near_r;
                if !on_or_behind_hub && (d_hub > scan_r || col <= mid_col) {
                    continue;
                }

                let obs = self
                    .cell((col, row))
                    .map(|c| c.observed_blue_power)
                    .unwrap_or(0.0);
                let (blue_frac, _) =
                    territory.sector_territory_fractions_for(Faction::Red, (col, row), cfg);

                let near_hub = d_hub <= near_r || on_or_behind_hub;
                let eff_power = obs + blue_frac * if near_hub { 10.0 } else { 6.0 };
                let qualifies = if near_hub {
                    obs >= 2.0 || (blue_frac >= 0.20 && d_hub <= crit_r)
                } else {
                    obs >= 4.0 || (obs >= 2.0 && blue_frac >= 0.25)
                };
                if !qualifies {
                    continue;
                }

                // Steep inverse-distance priority: forces next to the Hub dwarf mid-map threats.
                let mut prox_weight = (1.0 / (0.60 + d_hub * 0.45)).powf(1.65);
                if col >= red_col {
                    prox_weight *= 1.5;
                }
                let urgency = eff_power * prox_weight;
                scored.push((urgency, d_hub, (col, row), eff_power));
                total_threat_power += eff_power;
                min_hub_dist = min_hub_dist.min(d_hub);

                if (d_hub <= crit_r && eff_power >= 3.5)
                    || (col >= red_col && d_row <= crit_r && eff_power >= 2.5)
                {
                    has_critical = true;
                } else if d_hub <= high_r && eff_power >= 5.5 {
                    has_high = true;
                }
            }
        }

        if !has_critical && !has_high && total_threat_power >= 8.0 && min_hub_dist <= high_r {
            has_high = true;
        }
        if scored.is_empty() || (!has_critical && !has_high) {
            return HubThreat::default();
        }

        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let (_, _, (primary_col, primary_row), primary_power) = scored[0];
        let threat_sectors = scored
            .into_iter()
            .map(|(_, _, cell, pwr)| (cell, pwr))
            .collect();

        HubThreat {
            level: if has_critical {
                HubThreatLevel::Critical
            } else {
                HubThreatLevel::High
            },
            primary_col,
            primary_row,
            primary_power,
            total_threat_power,
            min_hub_dist,
            threat_sectors,
        }
    }

    /// Detects a dangerous Blue eastern salient/thrust pushing east of `front_col` (toward Red's
    /// Hub at `red_col`) or actively surging into `front_col`. Scans all the way to the map's
    /// eastern edge (`cols - 1`) so penetrations into or behind Red's Hub column are never missed.
    pub fn detect_blue_thrust(
        &self,
        front_col: usize,
        red_col: usize,
        blue_col: usize,
        territory: &TerritoryState,
        aggressiveness: f32,
        cfg: &GameConfig,
    ) -> Option<BlueThrust> {
        if self.cols == 0 || self.rows == 0 {
            return None;
        }
        let a = aggressiveness.clamp(0.0, 1.0);
        let mid_col = (blue_col + red_col) / 2;
        let min_alert_col = front_col.min(red_col);
        let max_alert_col = self.cols.saturating_sub(1);
        let mut best: Option<(f32, BlueThrust)> = None;

        // Higher aggressiveness ignores tiny scouting probes and only contains real penetrations.
        let penetration_min_power = 5.0 + a * 3.5;
        let front_surge_min_power = 16.0 + a * 10.0;

        for col in min_alert_col..=max_alert_col {
            for row in 0..self.rows {
                let (obs, blue_delta) = self
                    .cell((col, row))
                    .map(|c| {
                        (
                            c.observed_blue_power,
                            c.observed_blue_power - c.prev_blue_power,
                        )
                    })
                    .unwrap_or((0.0, 0.0));
                let (blue_frac, _) =
                    territory.sector_territory_fractions_for(Faction::Red, (col, row), cfg);
                // Deeper eastward penetration multiplies urgency; require either visible Blue
                // combat force or significant Blue territory encroachment past `front_col`.
                let depth_bonus = (col.saturating_sub(front_col) as f32) * 5.0;
                let effective_power = obs
                    + if col > front_col {
                        blue_frac * 10.0
                    } else {
                        0.0
                    };
                // On Red's half of the map (`col > mid_col`), a stationary Blue BG holding at
                // `front_col` is STILL a live threat (not a passive mid-map stalemate).
                let is_salient =
                    (col > front_col && obs >= 3.0 && effective_power >= penetration_min_power)
                        || (col == front_col
                            && ((blue_delta >= 4.0 && obs >= front_surge_min_power)
                                || (col > mid_col && obs >= penetration_min_power + 2.0)));
                if !is_salient {
                    continue;
                }
                let urgency = effective_power + depth_bonus;
                let thrust = BlueThrust {
                    col,
                    row,
                    power: effective_power,
                    is_northern_half: row >= self.rows / 2,
                };
                if best.as_ref().is_none_or(|(bu, _)| urgency > *bu) {
                    best = Some((urgency, thrust));
                }
            }
        }
        best.map(|(_, t)| t)
    }
}
