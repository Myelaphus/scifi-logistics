use bevy::prelude::*;
use std::collections::HashSet;

use crate::battle_groups::{
    BattleGroupMember, BattleGroupsState, is_sector_majority_lake, point_inside_sector_line,
    sector_cell_center, sector_cell_for_pos, sector_cell_size, sector_grid_dims,
};
use crate::cliffs::TerrainElevation;
use crate::config::GameConfig;
use crate::map::{build_grid_to_world, clamp_to_map};
use crate::nav::NavGrid;
use crate::territory::TerritoryState;
use crate::types::*;

/// Snapshot of sectors containing buildings/construction sites or terrain/resource obstructions.
#[derive(Default)]
pub struct SectorObstructions {
    pub building_sectors: HashSet<(usize, usize)>,
    pub terrain_sectors: HashSet<(usize, usize)>,
}

impl SectorObstructions {
    #[inline]
    pub fn is_strictly_open(&self, cell: (usize, usize)) -> bool {
        !self.building_sectors.contains(&cell) && !self.terrain_sectors.contains(&cell)
    }

    #[inline]
    pub fn has_building(&self, cell: (usize, usize)) -> bool {
        self.building_sectors.contains(&cell)
    }
}

/// Finds the nearest clean, unobstructed, ground-reachable strategic sector near `hub_pos` for
/// staging a newly formed battle group or faction reserve units.
///
/// Pass 1 (strict): zero buildings/construction sites, zero terrain/resource obstructions
/// (water, forests, ore, scrap, oil, cliffs/ramps), not the Hub's own sector, not in `excluded`,
/// not enemy-controlled, and ground-reachable from `hub_pos`.
///
/// Pass 2 (fallback on unusually crowded maps): allows minor terrain features as long as the
/// sector is not majority-lake, has zero buildings/sites, is not in `excluded`, is not enemy
/// territory, and is ground-reachable.
#[allow(clippy::too_many_arguments)]
pub fn find_open_base_sector(
    faction: Faction,
    hub_pos: Vec2,
    front_dir: Vec2,
    excluded: &HashSet<(usize, usize)>,
    obstructions: &SectorObstructions,
    nav: &NavGrid,
    territory: &TerritoryState,
    cfg: &GameConfig,
) -> Option<(usize, usize)> {
    let (cols, rows) = sector_grid_dims(cfg);
    let hub_cell = sector_cell_for_pos(hub_pos, cfg);
    let fwd_sign_x: isize = if front_dir.x >= 0.0 { 1 } else { -1 };
    let enemy = faction.enemy();
    let max_ring = cols.max(rows);

    for strict in [true, false] {
        for ring in 1..=max_ring {
            let mut candidates: Vec<(bool, f32, (usize, usize))> = Vec::new();
            let c_min = hub_cell.0.saturating_sub(ring);
            let c_max = (hub_cell.0 + ring).min(cols - 1);
            let r_min = hub_cell.1.saturating_sub(ring);
            let r_max = (hub_cell.1 + ring).min(rows - 1);

            for c in c_min..=c_max {
                for r in r_min..=r_max {
                    if c.abs_diff(hub_cell.0).max(r.abs_diff(hub_cell.1)) != ring {
                        continue;
                    }
                    let cell = (c, r);
                    if cell == hub_cell || excluded.contains(&cell) {
                        continue;
                    }
                    if strict {
                        if !obstructions.is_strictly_open(cell) {
                            continue;
                        }
                    } else if obstructions.has_building(cell)
                        || is_sector_majority_lake(cell, nav, cfg)
                    {
                        continue;
                    }
                    let center = sector_cell_center(cell, cfg);
                    if territory.owner_at(center) == Some(enemy) {
                        continue;
                    }
                    if nav.exact_clearance(center) < 18.0
                        || !nav.is_ground_reachable(hub_pos, center, 22.0)
                    {
                        continue;
                    }
                    let dc = c as isize - hub_cell.0 as isize;
                    // Prefer forward or flanking sectors over sectors tucked behind the Hub edge.
                    let is_behind_hub = dc * fwd_sign_x < 0;
                    candidates.push((is_behind_hub, center.distance_squared(hub_pos), cell));
                }
            }

            if !candidates.is_empty() {
                candidates.sort_by(|a, b| {
                    a.0.cmp(&b.0)
                        .then_with(|| a.1.total_cmp(&b.1))
                        .then_with(|| a.2.cmp(&b.2))
                });
                return Some(candidates[0].2);
            }
        }
    }
    None
}

/// Canonical front-to-back row ordering for reserve combat drone classes inside a reserve sector.
#[inline]
fn reserve_class_rank(kind: DroneKind) -> Option<usize> {
    match kind {
        DroneKind::LightCombat => Some(0),
        DroneKind::Ifv => Some(1),
        DroneKind::HeavyCombat => Some(2),
        DroneKind::Artillery => Some(3),
        DroneKind::Commander => Some(4),
        DroneKind::Hub
        | DroneKind::Worker
        | DroneKind::Constructor
        | DroneKind::Miner
        | DroneKind::Harvester
        | DroneKind::Transport
        | DroneKind::Hauler
        | DroneKind::Supply
        | DroneKind::Repair
        | DroneKind::Tanker
        | DroneKind::Apc
        | DroneKind::Surveillance => None,
    }
}

/// Arranges unassigned reserve combat units dynamically and neatly into distinct rows grouped by
/// `DroneKind` inside `res_cell` (aligned perpendicular to the faction's front direction, matching
/// battle group formation orientation).
pub fn compute_reserve_sector_slots(
    res_cell: (usize, usize),
    front_dir: Vec2,
    units: &[(Entity, DroneKind, Vec2, f32)],
    nav: &NavGrid,
    cfg: &GameConfig,
) -> Vec<(Entity, Vec2)> {
    if units.is_empty() {
        return Vec::new();
    }

    let center = sector_cell_center(res_cell, cfg);
    let sz = sector_cell_size(cfg);
    let fwd_x: f32 = if front_dir.x >= 0.0 { 1.0 } else { -1.0 };
    let edge_pad = 52.0_f32;
    let usable_h = (sz.y - 2.0 * edge_pad).max(160.0);
    let usable_d = (sz.x - 2.0 * edge_pad).max(160.0);

    // Bucket by canonical combat class rank, sorting deterministically by Entity index within each.
    let mut buckets: [Vec<(Entity, Vec2, f32)>; 5] = Default::default();
    for &(e, kind, pos, body_r) in units {
        if let Some(rank) = reserve_class_rank(kind) {
            buckets[rank].push((e, pos, body_r));
        }
    }
    for b in &mut buckets {
        b.sort_by_key(|&(e, _, _)| e.index());
    }

    // Split each non-empty class into one or more sub-rows if it exceeds what fits across `usable_h`.
    struct RowSpec {
        members: Vec<(Entity, Vec2, f32)>,
        lat_step: f32,
        max_r: f32,
    }
    let mut rows: Vec<RowSpec> = Vec::new();
    for bucket in buckets {
        if bucket.is_empty() {
            continue;
        }
        let max_r = bucket.iter().map(|&(_, _, r)| r).fold(8.0_f32, f32::max);
        let lat_step = (max_r * 3.4).max(42.0);
        let per_row = ((usable_h / lat_step).floor() as usize).max(1);
        let num_sub = bucket.len().div_ceil(per_row);
        let base = bucket.len() / num_sub;
        let rem = bucket.len() % num_sub;
        let mut cursor = 0usize;
        for s in 0..num_sub {
            let take = base + usize::from(s < rem);
            let slice = bucket[cursor..cursor + take].to_vec();
            cursor += take;
            rows.push(RowSpec {
                members: slice,
                lat_step,
                max_r,
            });
        }
    }

    let total_rows = rows.len();
    if total_rows == 0 {
        return Vec::new();
    }

    let row_step = if total_rows <= 1 {
        0.0
    } else {
        (usable_d / (total_rows - 1) as f32).clamp(44.0, 64.0)
    };

    let cell_slice = [res_cell];
    let mut out = Vec::with_capacity(units.len());
    for (r_idx, row) in rows.into_iter().enumerate() {
        let row_offset_fwd = ((total_rows as f32 - 1.0) * 0.5 - r_idx as f32) * row_step;
        let row_x = center.x + fwd_x * row_offset_fwd;
        let cnt = row.members.len();
        let step = if cnt <= 1 {
            0.0
        } else {
            row.lat_step.min(usable_h / (cnt - 1) as f32)
        };
        for (col, (e, pos, body_r)) in row.members.into_iter().enumerate() {
            let y = center.y + (col as f32 - (cnt as f32 - 1.0) * 0.5) * step;
            let raw = clamp_to_map(Vec2::new(row_x, y), cfg, body_r + 12.0);
            let slot = if point_inside_sector_line(raw, &cell_slice, body_r + 8.0, cfg)
                && nav.exact_clearance(raw) >= body_r + 1.0
            {
                raw
            } else {
                nav.nearest_clear_point_filtered(
                    raw,
                    body_r.max(row.max_r * 0.8),
                    Some(pos),
                    &|p| !point_inside_sector_line(p, &cell_slice, body_r + 6.0, cfg),
                )
            };
            out.push((e, slot));
        }
    }
    out
}

#[allow(clippy::type_complexity)]
pub type ObstructionQueries<'w, 's> = (
    Query<'w, 's, (&'static Transform, &'static Health), With<Building>>,
    Query<'w, 's, &'static Transform, With<ConstructionSite>>,
    Query<'w, 's, (&'static Transform, &'static WaterTile)>,
    Query<'w, 's, (&'static Transform, &'static ForestTile)>,
    Query<'w, 's, (&'static Transform, &'static OreDeposit)>,
    Query<'w, 's, (&'static Transform, &'static ScrapHeap)>,
    Query<'w, 's, &'static Transform, With<OilWell>>,
);

type ReserveCheckQuery<'w, 's> = Query<
    'w,
    's,
    (&'static Faction, &'static Health),
    (
        With<CombatUnit>,
        Without<BattleGroupMember>,
        Without<EmbarkedIn>,
        Without<MarkedForDecommission>,
        Without<OverCapDisabled>,
    ),
>;

/// Automatically assigns newly created battle groups (whose `needs_initial_staging` flag is still
/// set and have no Hold line yet) to a clean, unobstructed sector near their faction's base, and
/// assigns/maintains a dedicated unobstructed Reserve sector near each faction's base whenever
/// reserve combat units exist.
#[allow(clippy::too_many_arguments)]
pub fn auto_stage_battle_groups_and_reserves(
    cfg: Res<GameConfig>,
    nav: Res<NavGrid>,
    territory: Res<TerritoryState>,
    elevation: Option<Res<TerrainElevation>>,
    mut bgs: ResMut<BattleGroupsState>,
    obstructions_q: ObstructionQueries,
    reserves_q: ReserveCheckQuery,
) {
    let mut faction_has_reserves = [false; 2];
    for (fac, health) in reserves_q.iter() {
        if !health.is_destroyed() {
            let idx = usize::from(*fac == Faction::Red);
            faction_has_reserves[idx] = true;
        }
    }

    let any_bg_needs_staging = [Faction::Blue, Faction::Red].into_iter().any(|fac| {
        bgs.groups(fac)
            .iter()
            .any(|g| g.needs_initial_staging && g.hold_sector_line.is_empty() && g.command_ready)
    });
    let any_reserve_work = faction_has_reserves[0]
        || faction_has_reserves[1]
        || bgs.blue_reserve_sector.is_some()
        || bgs.red_reserve_sector.is_some();

    if !any_bg_needs_staging && !any_reserve_work {
        return;
    }

    // Build sector obstruction map only when staging or reserve validation work is active.
    let mut obs = SectorObstructions::default();
    let (bldgs_q, sites_q, water_q, forest_q, ore_q, scrap_q, oil_q) = obstructions_q;
    for (tf, health) in bldgs_q.iter() {
        if !health.is_destroyed() {
            obs.building_sectors
                .insert(sector_cell_for_pos(tf.translation.truncate(), &cfg));
        }
    }
    for tf in sites_q.iter() {
        obs.building_sectors
            .insert(sector_cell_for_pos(tf.translation.truncate(), &cfg));
    }
    for (tf, wt) in water_q.iter() {
        if wt.remaining > 0.01 {
            obs.terrain_sectors
                .insert(sector_cell_for_pos(tf.translation.truncate(), &cfg));
        }
    }
    for (tf, ft) in forest_q.iter() {
        if ft.remaining > 0.01 {
            obs.terrain_sectors
                .insert(sector_cell_for_pos(tf.translation.truncate(), &cfg));
        }
    }
    for (tf, ore) in ore_q.iter() {
        if ore.remaining > 0.01 {
            obs.terrain_sectors
                .insert(sector_cell_for_pos(tf.translation.truncate(), &cfg));
        }
    }
    for (tf, scrap) in scrap_q.iter() {
        if scrap.remaining > 0.01 {
            obs.terrain_sectors
                .insert(sector_cell_for_pos(tf.translation.truncate(), &cfg));
        }
    }
    for tf in oil_q.iter() {
        obs.terrain_sectors
            .insert(sector_cell_for_pos(tf.translation.truncate(), &cfg));
    }
    if let Some(elev) = elevation.as_deref() {
        for &(gx, gy) in elev.cliff_cells.iter().chain(elev.ramp_cells.iter()) {
            let p = build_grid_to_world(gx, gy, &cfg);
            obs.terrain_sectors.insert(sector_cell_for_pos(p, &cfg));
        }
    }

    for faction in [Faction::Blue, Faction::Red] {
        let front = match faction {
            Faction::Blue => &territory.blue_front,
            Faction::Red => &territory.red_front,
        };
        let Some(hub_pos) = front.hub_pos else {
            continue;
        };
        let hub_cell = sector_cell_for_pos(hub_pos, &cfg);
        let fwd = front.normalized_front_dir();
        let has_reserves = faction_has_reserves[usize::from(faction == Faction::Red)];

        // 1. Validate / assign this faction's dedicated Reserve sector before staging new BGs
        //    so newly staged BGs never overlap an active Reserve sector.
        let mut bg_taken: HashSet<(usize, usize)> = HashSet::new();
        for g in bgs.groups(faction) {
            bg_taken.extend(g.hold_sector_line.iter().copied());
            bg_taken.extend(g.retreat_sector_line.iter().copied());
        }

        let current_res = bgs.reserve_sector(faction);
        let res_still_valid = current_res.is_some_and(|cell| {
            cell != hub_cell
                && !bg_taken.contains(&cell)
                && obs.is_strictly_open(cell)
                && territory.owner_at(sector_cell_center(cell, &cfg)) != Some(faction.enemy())
        });
        if has_reserves && !res_still_valid {
            let picked = find_open_base_sector(
                faction, hub_pos, fwd, &bg_taken, &obs, &nav, &territory, &cfg,
            );
            bgs.set_reserve_sector(faction, picked);
        } else if !has_reserves && current_res.is_some() && !res_still_valid {
            bgs.set_reserve_sector(faction, None);
        }

        // 2. Auto-stage any newly created BG that hasn't yet received a Hold order onto the
        //    nearest open unobstructed sector near base (avoiding Hub, buildings, terrain, other
        //    BGs, and any active Reserve sector).
        let pending_gids: Vec<u32> = bgs
            .groups(faction)
            .iter()
            .filter(|g| g.needs_initial_staging && g.hold_sector_line.is_empty() && g.command_ready)
            .map(|g| g.id)
            .collect();
        for gid in pending_gids {
            let mut excluded = bg_taken.clone();
            if let Some(res_cell) = bgs.reserve_sector(faction) {
                excluded.insert(res_cell);
            }
            if let Some(cell) = find_open_base_sector(
                faction, hub_pos, fwd, &excluded, &obs, &nav, &territory, &cfg,
            ) && bgs.set_group_hold_line(faction, gid, vec![cell], Some(hub_pos), &cfg)
            {
                bg_taken.insert(cell);
            }
        }
    }
}
