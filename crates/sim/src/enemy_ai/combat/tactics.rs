use bevy::prelude::*;
use std::collections::HashSet;

use crate::battle_groups::{
    BattleGroup, BattleGroupsState, SectorLineOrientation, is_sector_majority_lake,
    sector_cell_center, sector_cell_size,
};
use crate::config::GameConfig;
use crate::enemy_ai::combat::intel::SectorIntelGrid;
use crate::nav::NavGrid;
use crate::territory::TerritoryState;
use crate::types::*;

pub const ENEMY_THREAT_RADIUS: f32 = 360.0;
pub const SHATTERED_LIGHT_COUNT: usize = 4;
pub const SHATTERED_MIN_PEAK: usize = 6;

/// Match-seeded lane deployment preference so Red varies its opening and BroadFront focus across
/// matches instead of predictably stacking the center lane every time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LaneDoctrine {
    #[default]
    OuterPincer,
    NorthEdgeFirst,
    SouthEdgeFirst,
    BalancedCenter,
}

impl LaneDoctrine {
    pub fn from_seed(seed: u64) -> Self {
        match (seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 62) & 0b11 {
            0 => Self::OuterPincer,
            1 => Self::NorthEdgeFirst,
            2 => Self::SouthEdgeFirst,
            _ => Self::BalancedCenter,
        }
    }
}

/// Builds disjoint, contiguous 1-2 row vertical lane bands covering `0..rows`, ordered according
/// to `doctrine` so Red probes and exploits the North/South map edges as well as the center.
pub(crate) fn build_lane_bands(
    center_row: usize,
    rows: usize,
    doctrine: LaneDoctrine,
) -> Vec<Vec<usize>> {
    if rows == 0 {
        return Vec::new();
    }
    if rows == 1 {
        return vec![vec![0]];
    }
    // Partition `0..rows` into contiguous 2-row (or 1-row remainder) bands from South (row 0) to
    // North (row `rows - 1`) so every map edge is directly covered as a first-class flank band.
    let mut ordered: Vec<Vec<usize>> = Vec::new();
    let mut r = 0usize;
    while r < rows {
        if r + 1 < rows {
            ordered.push(vec![r, r + 1]);
            r += 2;
        } else {
            ordered.push(vec![r]);
            r += 1;
        }
    }
    if ordered.len() <= 2 {
        return ordered;
    }

    let n = ordered.len();
    let center_idx = ordered
        .iter()
        .position(|b| b.contains(&center_row))
        .unwrap_or(n / 2);
    let mut result: Vec<Vec<usize>> = Vec::with_capacity(n);
    let mut used = vec![false; n];
    let mut push_idx = |idx: usize| {
        if idx < n && !used[idx] {
            used[idx] = true;
            result.push(ordered[idx].clone());
        }
    };

    match doctrine {
        LaneDoctrine::OuterPincer => {
            // Prioritize both map edges (North & South) first, then center, then remaining bands
            push_idx(n - 1);
            push_idx(0);
            push_idx(center_idx);
            for step in 1..n {
                if n > 1 + step {
                    push_idx(n - 1 - step);
                }
                push_idx(step);
            }
        }
        LaneDoctrine::NorthEdgeFirst => {
            // Sweep from North edge inward, keeping South edge high priority for BG 3
            push_idx(n - 1);
            if n >= 3 {
                push_idx(n - 2);
            }
            push_idx(0);
            push_idx(center_idx);
            for i in (0..n).rev() {
                push_idx(i);
            }
        }
        LaneDoctrine::SouthEdgeFirst => {
            // Sweep from South edge inward, keeping North edge high priority for BG 3
            push_idx(0);
            if n >= 3 {
                push_idx(1);
            }
            push_idx(n - 1);
            push_idx(center_idx);
            for i in 0..n {
                push_idx(i);
            }
        }
        LaneDoctrine::BalancedCenter => {
            // Center anchor first, immediately followed by outer North & South edges (not just mid)
            push_idx(center_idx);
            push_idx(n - 1);
            push_idx(0);
            for step in 1..n {
                if center_idx + step < n {
                    push_idx(center_idx + step);
                }
                if center_idx >= step {
                    push_idx(center_idx - step);
                }
            }
        }
    }
    result
}

/// Returns `true` if at least one passable point along `cell`'s hold centerline for `orient`
/// is dynamically ground-reachable from `origin` via the HPA* connected-component graph.
pub(crate) fn is_sector_reachable_from(
    origin: Vec2,
    cell: (usize, usize),
    orient: SectorLineOrientation,
    nav: &NavGrid,
    cfg: &GameConfig,
) -> bool {
    let r = cfg.drones.light_combat.body_radius;
    let center = sector_cell_center(cell, cfg);
    let size = sector_cell_size(cfg);
    let samples = 7usize;
    for i in 0..samples {
        let t = (i as f32 + 0.5) / samples as f32 - 0.5;
        let p = match orient {
            SectorLineOrientation::NorthSouth => Vec2::new(center.x, center.y + t * size.y * 0.88),
            SectorLineOrientation::EastWest => Vec2::new(center.x + t * size.x * 0.88, center.y),
        };
        if nav.is_ground_reachable(origin, p, r) {
            return true;
        }
    }
    false
}

/// Returns `true` if a Hold or Retreat sector line has at least one dynamically ground-reachable
/// centerline position from `origin`.
pub(crate) fn is_hold_line_reachable(
    origin: Vec2,
    cells: &[(usize, usize)],
    single_orient: SectorLineOrientation,
    nav: &NavGrid,
    cfg: &GameConfig,
) -> bool {
    if cells.is_empty() {
        return false;
    }
    let orient = if cells.len() == 1 {
        single_orient
    } else {
        let all_same_col = cells.iter().all(|&(c, _)| c == cells[0].0);
        let all_same_row = cells.iter().all(|&(_, r)| r == cells[0].1);
        if all_same_row && !all_same_col {
            SectorLineOrientation::EastWest
        } else {
            SectorLineOrientation::NorthSouth
        }
    };
    cells
        .iter()
        .any(|&c| is_sector_reachable_from(origin, c, orient, nav, cfg))
}

/// Returns `true` if any non-lake sector in `col` has a ground-reachable N/S centerline from `origin`.
pub(crate) fn column_has_reachable_sector(
    col: usize,
    rows: usize,
    origin: Vec2,
    nav: &NavGrid,
    cfg: &GameConfig,
) -> bool {
    (0..rows).any(|r| {
        let cell = (col, r);
        !is_sector_majority_lake(cell, nav, cfg)
            && is_sector_reachable_from(origin, cell, SectorLineOrientation::NorthSouth, nav, cfg)
    })
}

/// Estimates the fraction of dry, passable ground along the N/S centerline of `cells`.
pub(crate) fn lane_dry_fraction(cells: &[(usize, usize)], nav: &NavGrid, cfg: &GameConfig) -> f32 {
    if cells.is_empty() {
        return 0.0;
    }
    let req_clear = cfg.drones.light_combat.body_radius + 2.0;
    let cell_h = sector_cell_size(cfg).y;
    let samples_per_cell = 8usize;
    let mut dry = 0usize;
    let mut total = 0usize;
    for &cell in cells {
        let center = sector_cell_center(cell, cfg);
        let y0 = center.y - cell_h * 0.45;
        let y1 = center.y + cell_h * 0.45;
        for i in 0..samples_per_cell {
            let t = (i as f32 + 0.5) / samples_per_cell as f32;
            let p = Vec2::new(center.x, y0 + (y1 - y0) * t);
            total += 1;
            if nav.exact_clearance(p) >= req_clear {
                dry += 1;
            }
        }
    }
    if total == 0 {
        0.0
    } else {
        dry as f32 / total as f32
    }
}

/// Average `(blue_fraction, red_fraction)` territory ownership across `cells`.
pub(crate) fn lane_territory_fractions(
    cells: &[(usize, usize)],
    territory: &TerritoryState,
    cfg: &GameConfig,
) -> (f32, f32) {
    if cells.is_empty() {
        return (0.0, 0.0);
    }
    let mut blue_sum = 0.0_f32;
    let mut red_sum = 0.0_f32;
    for &c in cells {
        let (bf, rf) = territory.sector_territory_fractions_for(Faction::Red, c, cfg);
        blue_sum += bf;
        red_sum += rf;
    }
    let n = cells.len() as f32;
    (blue_sum / n, red_sum / n)
}

/// Counts visible Blue combat units within `ENEMY_THREAT_RADIUS` of any cell center in `cells`.
pub(crate) fn lane_enemy_threat(
    cells: &[(usize, usize)],
    blue_units: &[Vec2],
    cfg: &GameConfig,
) -> usize {
    let rad_sq = ENEMY_THREAT_RADIUS * ENEMY_THREAT_RADIUS;
    blue_units
        .iter()
        .filter(|&&bp| {
            cells
                .iter()
                .any(|&c| sector_cell_center(c, cfg).distance_squared(bp) <= rad_sq)
        })
        .count()
}

pub(crate) fn occupied_by_other_red_groups(
    bgs: &BattleGroupsState,
    gid: u32,
) -> HashSet<(usize, usize)> {
    let mut occupied = HashSet::new();
    for g in bgs.groups(Faction::Red) {
        if g.id != gid {
            for &c in &g.hold_sector_line {
                occupied.insert(c);
            }
            for &c in &g.retreat_sector_line {
                occupied.insert(c);
            }
        }
    }
    occupied
}

/// Returns the easternmost sector column whose vertical Hold centerline lies strictly
/// between Red's Hub and Blue (at least `40u` West of `red_hub_pos.x`), ensuring Red
/// battle groups always hold, regroup, and retreat in front of their Hub rather than behind it.
pub(crate) fn red_hub_shield_col(
    red_hub_pos: Vec2,
    red_col: usize,
    red_row: usize,
    blue_col: usize,
    cfg: &GameConfig,
) -> usize {
    let mut c = red_col;
    while c > blue_col && sector_cell_center((c, red_row), cfg).x >= red_hub_pos.x - 40.0 {
        c -= 1;
    }
    c
}

/// Computes the westernmost column where Red currently holds meaningful territory (`>= 20%` Red
/// and at least as much Red as Blue in at least one sector), clamped to `<= hub_shield_col` so
/// Red's frontline anchor always stays in front of its Hub.
pub(crate) fn red_held_frontline_col(
    blue_col: usize,
    hub_shield_col: usize,
    rows: usize,
    territory: &TerritoryState,
    cfg: &GameConfig,
) -> usize {
    let min_c = blue_col.min(hub_shield_col);
    for col in min_c..=hub_shield_col {
        for r in 0..rows {
            let (bf, rf) = territory.sector_territory_fractions_for(Faction::Red, (col, r), cfg);
            if rf >= 0.20 && rf >= bf {
                return col;
            }
        }
    }
    hub_shield_col.max(min_c)
}

/// Estimated combat power of a Red battle group.
#[inline]
pub(crate) fn bg_combat_power(g: &BattleGroup) -> f32 {
    g.commander_count as f32 * 1.5
        + g.light_count as f32 * 1.0
        + g.ifv_count as f32 * 2.2
        + g.heavy_count as f32 * 3.0
        + g.artillery_count as f32 * 3.5
}

/// Phase A — Elastic Defense trigger: returns `true` when a frontline Red BG should switch to
/// `MovementStance::Retreat` to fall back to its Retreat line BEFORE being wiped out (preserving
/// Heavies & Artillery when overwhelmed or heavily depleted under fire).
/// Higher `aggressiveness` makes BGs hold ground longer and accept tougher local odds.
/// Never retreats when making a last-stand defense right on Red's Hub doorstep (`near_red_hub`).
pub(crate) fn should_elastic_retreat(
    g: &BattleGroup,
    intel: &SectorIntelGrid,
    blue_frac: f32,
    aggressiveness: f32,
    near_red_hub: bool,
    cfg: &GameConfig,
) -> bool {
    if near_red_hub || !g.has_hold_sector_line() || g.light_count == 0 {
        return false;
    }
    let a = aggressiveness.clamp(0.0, 1.0);
    let my_power = bg_combat_power(g);
    let local_blue = intel.lane_blue_power(&g.hold_sector_line, true);
    let local_heat = intel.lane_attrition(&g.hold_sector_line);
    let max_l = cfg.battle_groups.max_light_combat.max(1);
    let light_frac = g.light_count as f32 / max_l as f32;
    let in_contact = local_blue >= 4.0 || local_heat >= 4.0 || blue_frac >= 0.15;

    // Lerp bravery thresholds smoothly across aggressiveness [0.0..=1.0]:
    // Passive (0.0): retreats at <=50% Lights or 1.4x outnumbered (<70% Lights)
    // Aggressive (1.0): fights down to <=22% Lights or 2.4x outnumbered (<40% Lights)
    let retreat_light_frac = 0.50 + (0.22 - 0.50) * a;
    let overwhelmed_ratio = 1.40 + (2.40 - 1.40) * a;
    let overwhelmed_light_frac = 0.70 + (0.40 - 0.70) * a;

    let heavy_losses_in_contact =
        g.peak_count >= 12 && light_frac <= retreat_light_frac && in_contact;
    let overwhelmed = local_blue > (my_power * overwhelmed_ratio).max(10.0)
        && light_frac < overwhelmed_light_frac;

    heavy_losses_in_contact || overwhelmed
}

/// Assigns a Red BG's Hold sector line, single-sector orientation, optional E/W facing flip,
/// and automatically attaches a valid Retreat sector line 1–2 columns behind it (toward Red Hub)
/// so Elastic Defense can withdraw cleanly before wipeout.
#[allow(clippy::too_many_arguments)]
pub(crate) fn assign_hold_with_retreat(
    bgs: &mut BattleGroupsState,
    gid: u32,
    hold_cells: Vec<(usize, usize)>,
    orient: SectorLineOrientation,
    desired_ew_north: Option<bool>,
    hub_shield_col: usize,
    cols: usize,
    red_hub_pos: Vec2,
    blue_hub_pos: Option<Vec2>,
    nav: &NavGrid,
    cfg: &GameConfig,
) -> bool {
    let changed = bgs.set_group_hold_line(
        Faction::Red,
        gid,
        hold_cells.clone(),
        Some(red_hub_pos),
        cfg,
    );
    if !changed {
        return false;
    }
    bgs.set_group_hold_orientation(Faction::Red, gid, orient);

    // If an explicit North/South E/W facing was requested (e.g. FlankingHook turning inward or
    // L-corner blocking a Blue thrust), check resolved normal and flip if pointing away.
    if let Some(want_north) = desired_ew_north
        && let Some(res) =
            bgs.resolve_group_line(Faction::Red, gid, false, blue_hub_pos, -Vec2::X, cfg)
        && res.has_horizontal
    {
        let currently_north = res.ew_normal.y >= 0.0;
        if currently_north != want_north {
            bgs.flip_group_hold_facing(Faction::Red, gid);
        }
    }

    // Automatically attach a Retreat line 1–2 columns East (closer to Red Hub, but strictly
    // in front of Red's Hub at `<= hub_shield_col`) whenever valid; if another friendly BG
    // occupies the exact same rows behind us (e.g. a rebuilding BG), shift rows slightly N/S
    // within `ret_col`. If already holding the final Hub-shield line (`first_col >= hub_shield_col`),
    // clear any Retreat line so units stand and defend in front of the Hub instead of falling behind it.
    let mut attached_retreat = false;
    if let Some(&(first_col, _)) = hold_cells.first() {
        let max_c = hub_shield_col.min(cols.saturating_sub(1));
        let rows_total = crate::battle_groups::sector_grid_dims(cfg).1;
        let mut base_rows: Vec<usize> = hold_cells.iter().map(|&(_, r)| r).collect();
        base_rows.sort_unstable();
        base_rows.dedup();
        let min_r = base_rows.first().copied().unwrap_or(0);
        let max_r = base_rows.last().copied().unwrap_or(0);

        'outer: for step_back in [2usize, 1usize] {
            let ret_col = (first_col + step_back).min(max_c);
            if ret_col <= first_col {
                continue;
            }
            for shift in [0isize, 1, -1, 2, -2, 3, -3] {
                if shift < 0 && min_r < (-shift) as usize {
                    continue;
                }
                if shift > 0 && max_r + shift as usize >= rows_total {
                    continue;
                }
                let ret_cells: Vec<(usize, usize)> = base_rows
                    .iter()
                    .map(|&r| (ret_col, (r as isize + shift) as usize))
                    .collect();
                if ret_cells
                    .iter()
                    .any(|&c| is_sector_majority_lake(c, nav, cfg))
                    || !is_hold_line_reachable(
                        red_hub_pos,
                        &ret_cells,
                        SectorLineOrientation::NorthSouth,
                        nav,
                        cfg,
                    )
                {
                    continue;
                }
                if bgs.set_group_retreat_line(Faction::Red, gid, ret_cells, Some(red_hub_pos), cfg)
                {
                    bgs.set_group_retreat_orientation(
                        Faction::Red,
                        gid,
                        SectorLineOrientation::NorthSouth,
                    );
                    attached_retreat = true;
                    break 'outer;
                }
            }
        }
    }
    if !attached_retreat {
        let _ = bgs.set_group_retreat_line(Faction::Red, gid, Vec::new(), Some(red_hub_pos), cfg);
    }
    true
}

/// Ensures a Red battle group's vertical (`NorthSouth`) Hold line faces East (`want_east = true`,
/// e.g. when counterattacking Blue forces that slipped behind Red's Hub) or West (`false`).
pub(crate) fn ensure_ns_facing_east(
    bgs: &mut BattleGroupsState,
    gid: u32,
    want_east: bool,
    blue_hub_pos: Option<Vec2>,
    cfg: &GameConfig,
) {
    if let Some(res) = bgs.resolve_group_line(Faction::Red, gid, false, blue_hub_pos, -Vec2::X, cfg)
        && res.has_vertical
    {
        let currently_east = res.ns_normal.x >= 0.0;
        if currently_east != want_east {
            bgs.flip_group_hold_facing(Faction::Red, gid);
        }
    }
}

/// Picks a safe rear sector (inside Red-controlled or uncontested rear territory, strictly
/// in front of Red's Hub at `<= hub_shield_col`, free of Blue territory, visible Blue combat
/// units, and recent killzone heat) for a shattered or under-strength Red battle group to
/// rebuild safely back to >= 75%.
#[allow(clippy::too_many_arguments)]
pub(crate) fn pick_safe_rebuild_cells(
    bgs: &BattleGroupsState,
    gid: u32,
    start_rear_col: usize,
    hub_shield_col: usize,
    cols: usize,
    bands: &[Vec<usize>],
    preferred_band_idx: usize,
    origin: Vec2,
    nav: &NavGrid,
    territory: &TerritoryState,
    intel: &SectorIntelGrid,
    visible_blue: &[Vec2],
    cfg: &GameConfig,
) -> Option<Vec<(usize, usize)>> {
    let occupied = occupied_by_other_red_groups(bgs, gid);
    let max_col = hub_shield_col.min(cols.saturating_sub(1));
    let min_col = start_rear_col.min(max_col);

    let mut best: Option<(f32, Vec<(usize, usize)>)> = None;
    for col in min_col..=max_col {
        for offset in 0..bands.len() {
            let band = &bands[(preferred_band_idx + offset) % bands.len()];
            let cells: Vec<(usize, usize)> = band.iter().map(|&r| (col, r)).collect();
            if cells.iter().any(|c| occupied.contains(c))
                || cells.iter().any(|&c| is_sector_majority_lake(c, nav, cfg))
                || !is_hold_line_reachable(
                    origin,
                    &cells,
                    SectorLineOrientation::NorthSouth,
                    nav,
                    cfg,
                )
            {
                continue;
            }
            let dry = lane_dry_fraction(&cells, nav, cfg);
            let (blue_frac, red_frac) = lane_territory_fractions(&cells, territory, cfg);
            let threat = lane_enemy_threat(&cells, visible_blue, cfg);
            let intel_blue = intel.lane_blue_power(&cells, false);
            let heat = intel.lane_attrition(&cells);

            let mut score = if dry >= 0.40 {
                80.0
            } else {
                -90.0 + dry * 60.0
            };
            score += red_frac * 65.0;
            score -= blue_frac * 260.0;
            score -= threat as f32 * 95.0;
            score -= intel_blue * 18.0;
            score -= heat * 12.0;
            // Prefer regrouping 2-3 sectors behind the frontline (near `min_col`) rather than
            // marching all the way back to Red's Hub, while still falling back deeper if the near
            // rear is contested or flooded.
            let depth_behind_start = col.saturating_sub(min_col) as f32;
            score -= depth_behind_start * 4.5;
            score -= offset as f32 * 4.0;

            if best.as_ref().is_none_or(|(bs, _)| score > *bs) {
                best = Some((score, cells));
            }
        }
    }
    best.map(|(_, cells)| cells)
}

/// Picks the best unoccupied advance/frontline lane at `target_col` for a combat-ready Red
/// battle group, weighting dry passable ground, Red territory backing, Blue territory resistance,
/// observed Blue power / killzone `attrition_heat`, local combat superiority, and proximity to
/// Blue's Hub lane.
#[allow(clippy::too_many_arguments)]
pub(crate) fn pick_advance_lane_cells(
    bgs: &BattleGroupsState,
    gid: u32,
    target_col: usize,
    hub_shield_col: usize,
    blue_col: usize,
    blue_row: usize,
    cols: usize,
    bands: &[Vec<usize>],
    preferred_band_idx: usize,
    origin: Vec2,
    nav: &NavGrid,
    territory: &TerritoryState,
    intel: &SectorIntelGrid,
    aggressiveness: f32,
    cfg: &GameConfig,
) -> Option<Vec<(usize, usize)>> {
    let a = aggressiveness.clamp(0.0, 1.0);
    let occupied = occupied_by_other_red_groups(bgs, gid);
    let max_col = hub_shield_col.min(cols.saturating_sub(1));
    // Track rows already covered by OTHER Red BGs across ALL columns so we strongly prefer
    // sealing uncovered rows instead of stacking multiple BGs behind each other on the same row.
    let rows_total = crate::battle_groups::sector_grid_dims(cfg).1;
    let mut other_row_hits = vec![0usize; rows_total];
    for g in bgs.groups(Faction::Red) {
        if g.id == gid {
            continue;
        }
        let mut seen = HashSet::new();
        for &(_, r) in &g.hold_sector_line {
            if r < rows_total && seen.insert(r) {
                other_row_hits[r] += 1;
            }
        }
    }
    let has_any_uncovered_row = other_row_hits.contains(&0);
    let my_power = bgs
        .group(Faction::Red, gid)
        .map(bg_combat_power)
        .unwrap_or(15.0);
    // Preserve lane continuity once a BG has already deployed forward of Red's Hub staging zone
    // so it pushes straight down its assigned lane instead of zig-zagging across rows on staleness
    // noise (while still allowing smooth 1-band detours around lakes or strong Blue walls).
    let current_lane_rows: Vec<usize> = bgs
        .group(Faction::Red, gid)
        .filter(|g| {
            g.hold_sector_line
                .first()
                .is_some_and(|&(c, _)| c < hub_shield_col.saturating_sub(1))
        })
        .map(|g| g.hold_sector_line.iter().map(|&(_, r)| r).collect())
        .unwrap_or_default();
    // Required Red/Blue local power ratio to willingly assault a contested sector directly
    let required_ratio = 1.60 + (0.95 - 1.60) * a;
    // Avoidance multiplier drops from 1.25 (cautious) down to 0.30 (relentlessly aggressive)
    let caution_mult = 1.25 + (0.30 - 1.25) * a;

    let mut candidate_cols = vec![target_col.min(max_col)];
    let mut back = target_col + 1;
    while back <= max_col {
        candidate_cols.push(back);
        back += 1;
    }

    for col in candidate_cols {
        let mut best_in_col: Option<(f32, Vec<(usize, usize)>)> = None;
        for offset in 0..bands.len() {
            let band = &bands[(preferred_band_idx + offset) % bands.len()];
            let cells: Vec<(usize, usize)> = band.iter().map(|&r| (col, r)).collect();
            if cells.iter().any(|c| occupied.contains(c))
                || cells.iter().any(|&c| is_sector_majority_lake(c, nav, cfg))
                || !is_hold_line_reachable(
                    origin,
                    &cells,
                    SectorLineOrientation::NorthSouth,
                    nav,
                    cfg,
                )
            {
                continue;
            }
            let dry = lane_dry_fraction(&cells, nav, cfg);
            let (blue_frac, red_frac) = lane_territory_fractions(&cells, territory, cfg);
            let backing_cells: Vec<(usize, usize)> = band
                .iter()
                .map(|&r| ((col + 1).min(cols.saturating_sub(1)), r))
                .collect();
            let (_, backing_red_frac) = lane_territory_fractions(&backing_cells, territory, cfg);
            let heat = intel.lane_attrition(&cells);
            let blue_pwr = intel.lane_blue_power(&cells, false);
            let avg_staleness: f32 = cells
                .iter()
                .filter_map(|&c| intel.cell(c))
                .map(|c| c.staleness_secs)
                .sum::<f32>()
                / (cells.len().max(1) as f32);

            let mut score = if dry >= 0.40 {
                100.0
            } else {
                -80.0 + dry * 50.0
            };
            score += backing_red_frac * 35.0 + red_frac * 25.0;
            if has_any_uncovered_row {
                let uncovered_in_band = band
                    .iter()
                    .filter(|&&r| other_row_hits.get(r).copied().unwrap_or(0) == 0)
                    .count();
                let duplicated_in_band = band.len().saturating_sub(uncovered_in_band);
                score += uncovered_in_band as f32 * 24.0;
                score -= duplicated_in_band as f32 * 30.0;
            }
            if !current_lane_rows.is_empty() {
                let overlap = band
                    .iter()
                    .filter(|r| current_lane_rows.contains(r))
                    .count();
                let min_row_dist = band
                    .iter()
                    .flat_map(|&r| current_lane_rows.iter().map(move |&cr| r.abs_diff(cr)))
                    .min()
                    .unwrap_or(0);
                if overlap == band.len() && overlap == current_lane_rows.len() {
                    score += 36.0;
                } else if overlap > 0 {
                    score += 22.0;
                } else if min_row_dist == 1 {
                    score += 10.0;
                } else {
                    score -= min_row_dist.saturating_sub(1) as f32 * 12.0;
                }
            }
            // Reward probing dry, uncontested, unexplored/stale lanes (especially map edges)
            // so Red actively explores and exploits open flanks instead of bunching in the center.
            if dry >= 0.45 && blue_pwr < 1.0 && blue_frac < 0.10 && heat < 2.0 {
                let stale_bonus = (avg_staleness / 30.0).clamp(0.25, 1.0);
                score += (14.0 + a * 12.0) * stale_bonus;
            }
            if col == blue_col && band.contains(&blue_row) {
                score += 75.0 + a * 35.0;
            } else {
                let has_local_edge = blue_pwr > 0.5 && my_power >= blue_pwr * required_ratio;
                // The closer `col` is to Red's Hub, the less Red should dodge around Blue into
                // empty outer lanes — prioritize intercepting and counterattacking enemies on
                // Red's half of the map.
                let span = hub_shield_col.saturating_sub(blue_col).max(1) as f32;
                let home_prox = (col.saturating_sub(blue_col) as f32 / span).clamp(0.0, 1.0);
                let defense_mult = if home_prox >= 0.55 {
                    1.0 - ((home_prox - 0.55) / 0.45) * 0.70
                } else {
                    1.0
                };
                let enemy_caution = if has_local_edge {
                    caution_mult * 0.35 * defense_mult
                } else {
                    caution_mult * defense_mult
                };
                score -= blue_frac * 30.0 * enemy_caution;
                score -= heat.min(20.0) * 2.5 * enemy_caution;
                score -= blue_pwr.min(25.0) * 1.2 * enemy_caution;
                if home_prox >= 0.60 && blue_pwr >= 2.0 {
                    score += blue_pwr.min(20.0) * 1.4 * ((home_prox - 0.50) * 2.0);
                }
                if has_local_edge {
                    score += 18.0 * a;
                }
            }
            score -= offset as f32 * 5.0;

            if best_in_col.as_ref().is_none_or(|(bs, _)| score > *bs) {
                best_in_col = Some((score, cells));
            }
        }
        if let Some((_, best_cells)) = best_in_col {
            return Some(best_cells);
        }
    }
    None
}

/// Picks a single high-density 1-sector cell at `(col, row_candidates)` (used for concentrated
/// `LocalBreakthrough` spearheads and `ContainThrust` L-corner flanking blocks).
#[allow(clippy::too_many_arguments)]
pub(crate) fn pick_single_sector_near(
    bgs: &BattleGroupsState,
    gid: u32,
    col: usize,
    preferred_rows: &[usize],
    rows: usize,
    origin: Vec2,
    orient: SectorLineOrientation,
    nav: &NavGrid,
    cfg: &GameConfig,
) -> Option<(usize, usize)> {
    let occupied = occupied_by_other_red_groups(bgs, gid);
    let mut best: Option<(f32, (usize, usize))> = None;
    for (rank, &r) in preferred_rows.iter().enumerate() {
        if r >= rows
            || occupied.contains(&(col, r))
            || is_sector_majority_lake((col, r), nav, cfg)
            || !is_sector_reachable_from(origin, (col, r), orient, nav, cfg)
        {
            continue;
        }
        let dry = lane_dry_fraction(&[(col, r)], nav, cfg);
        let score = if dry >= 0.35 {
            100.0
        } else {
            -50.0 + dry * 40.0
        } - rank as f32 * 10.0;
        if best.as_ref().is_none_or(|(bs, _)| score > *bs) {
            best = Some((score, (col, r)));
        }
    }
    best.map(|(_, c)| c)
}
