use bevy::prelude::*;
use std::cmp::Reverse;
use std::collections::{HashSet, VecDeque};

use crate::config::GameConfig;
use crate::core::MatchResetWorld;
use crate::map::clamp_to_map;
use crate::types::*;

/// Component attached to every combat drone indicating which faction battle group it belongs to.
#[derive(Component, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct BattleGroupMember {
    pub group_id: u32,
}

/// Strategic battle group holding a bounded roster of combat drones and optional per-group
/// Hold and Retreat sector lines (1..=max_sectors_per_group contiguous orthogonal sectors).
#[derive(Clone, Debug)]
pub struct BattleGroup {
    pub id: u32,
    pub faction: Faction,
    /// Peak alive member count ever reached by this group (tracks losses for priority reinforcement).
    pub peak_count: usize,
    /// Live counts reconciled each tick from active combat drones.
    pub light_count: usize,
    pub heavy_count: usize,
    pub artillery_count: usize,
    /// Contiguous (non-diagonal) Hold sector line assigned to this battle group.
    pub hold_sector_line: Vec<(usize, usize)>,
    /// Contiguous (non-diagonal) Retreat sector line assigned to this battle group.
    pub retreat_sector_line: Vec<(usize, usize)>,
}

impl BattleGroup {
    pub fn new(id: u32, faction: Faction) -> Self {
        Self {
            id,
            faction,
            peak_count: 0,
            light_count: 0,
            heavy_count: 0,
            artillery_count: 0,
            hold_sector_line: Vec::new(),
            retreat_sector_line: Vec::new(),
        }
    }

    #[inline]
    pub fn total_alive(&self) -> usize {
        self.light_count + self.heavy_count + self.artillery_count
    }

    #[inline]
    pub fn count_of(&self, kind: DroneKind) -> usize {
        match kind {
            DroneKind::LightCombat => self.light_count,
            DroneKind::HeavyCombat => self.heavy_count,
            DroneKind::Artillery => self.artillery_count,
            _ => 0,
        }
    }

    #[inline]
    pub fn capacity_of(kind: DroneKind, cfg: &GameConfig) -> usize {
        match kind {
            DroneKind::LightCombat => cfg.battle_groups.max_light_combat,
            DroneKind::HeavyCombat => cfg.battle_groups.max_heavy_combat,
            DroneKind::Artillery => cfg.battle_groups.max_artillery,
            _ => 0,
        }
    }

    #[inline]
    pub fn has_room_for(&self, kind: DroneKind, cfg: &GameConfig) -> bool {
        self.count_of(kind) < Self::capacity_of(kind, cfg)
    }

    #[inline]
    pub fn occupancy(&self, cfg: &GameConfig) -> f32 {
        let cap = cfg.battle_groups.total_capacity().max(1) as f32;
        self.total_alive() as f32 / cap
    }

    /// True if this battle group is strictly below the configured occupancy threshold (default 75%).
    #[inline]
    pub fn is_below_threshold(&self, cfg: &GameConfig) -> bool {
        self.occupancy(cfg) + 1e-5 < cfg.battle_groups.spawn_new_group_threshold
    }

    /// Unreplaced losses below this group's peak size.
    #[inline]
    pub fn losses(&self) -> usize {
        self.peak_count.saturating_sub(self.total_alive())
    }

    #[inline]
    pub fn has_hold_sector_line(&self) -> bool {
        !self.hold_sector_line.is_empty()
    }

    #[inline]
    pub fn has_retreat_sector_line(&self) -> bool {
        !self.retreat_sector_line.is_empty()
    }

    /// Returns the drawn sector line active for `stance`, if assigned to this battle group.
    #[inline]
    pub fn active_stance_sector_line(&self, stance: MovementStance) -> Option<&[(usize, usize)]> {
        match stance {
            MovementStance::Hold if !self.hold_sector_line.is_empty() => {
                Some(&self.hold_sector_line)
            }
            MovementStance::Retreat if !self.retreat_sector_line.is_empty() => {
                Some(&self.retreat_sector_line)
            }
            _ => None,
        }
    }

    /// Deterministic hash of this group's active hold-line boundary for nav cache invalidation.
    pub fn hold_constraint_hash(&self, stance: MovementStance) -> u64 {
        if !matches!(stance, MovementStance::Hold | MovementStance::Retreat)
            || self.hold_sector_line.is_empty()
        {
            return 0;
        }
        let mut h = (self.id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ ((stance as u64).wrapping_add(1) << 40);
        for &(c, r) in &self.hold_sector_line {
            h = h
                .wrapping_mul(131)
                .wrapping_add(((c as u64) << 16) ^ (r as u64) ^ 0x55AA);
        }
        h.max(1)
    }
}

/// Resource storing all active battle groups for Blue and Red factions.
#[derive(Resource, Clone, Debug)]
pub struct BattleGroupsState {
    pub blue_groups: Vec<BattleGroup>,
    pub red_groups: Vec<BattleGroup>,
    pub next_blue_id: u32,
    pub next_red_id: u32,
}

impl Default for BattleGroupsState {
    fn default() -> Self {
        Self::new()
    }
}

impl BattleGroupsState {
    pub fn new() -> Self {
        Self {
            blue_groups: Vec::new(),
            red_groups: Vec::new(),
            next_blue_id: 1,
            next_red_id: 1,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub fn groups(&self, faction: Faction) -> &[BattleGroup] {
        match faction {
            Faction::Blue => &self.blue_groups,
            Faction::Red => &self.red_groups,
        }
    }

    pub fn groups_mut(&mut self, faction: Faction) -> &mut Vec<BattleGroup> {
        match faction {
            Faction::Blue => &mut self.blue_groups,
            Faction::Red => &mut self.red_groups,
        }
    }

    pub fn group(&self, faction: Faction, id: u32) -> Option<&BattleGroup> {
        self.groups(faction).iter().find(|g| g.id == id)
    }

    pub fn group_mut(&mut self, faction: Faction, id: u32) -> Option<&mut BattleGroup> {
        self.groups_mut(faction).iter_mut().find(|g| g.id == id)
    }

    /// Assigns a newly created combat drone of `kind` to the appropriate battle group:
    /// 1. Eligible existing groups must have room for `kind` AND be `< spawn_new_group_threshold`
    ///    (default 75% occupied).
    /// 2. Among eligible groups, groups with the heaviest unreplaced losses (`losses()`) are
    ///    reinforced first (up to 75%) before filling newer groups or spawning a new group.
    /// 3. If no existing group is eligible (none exist or all groups with room are >= 75%),
    ///    creates a new battle group and assigns the unit to it.
    pub fn assign_unit_to_group(
        &mut self,
        faction: Faction,
        kind: DroneKind,
        cfg: &GameConfig,
    ) -> u32 {
        let best_idx = self
            .groups(faction)
            .iter()
            .enumerate()
            .filter(|(_, g)| g.has_room_for(kind, cfg) && g.is_below_threshold(cfg))
            .min_by_key(|(_, g)| (Reverse(g.losses()), g.id))
            .map(|(i, _)| i);

        let target_idx = if let Some(idx) = best_idx {
            idx
        } else {
            let id = match faction {
                Faction::Blue => {
                    let id = self.next_blue_id;
                    self.next_blue_id += 1;
                    id
                }
                Faction::Red => {
                    let id = self.next_red_id;
                    self.next_red_id += 1;
                    id
                }
            };
            let groups = self.groups_mut(faction);
            groups.push(BattleGroup::new(id, faction));
            groups.len() - 1
        };

        let g = &mut self.groups_mut(faction)[target_idx];
        match kind {
            DroneKind::LightCombat => g.light_count += 1,
            DroneKind::HeavyCombat => g.heavy_count += 1,
            DroneKind::Artillery => g.artillery_count += 1,
            _ => {}
        }
        g.peak_count = g.peak_count.max(g.total_alive());
        g.id
    }

    /// Returns `true` if `cell` is already assigned (as Hold or Retreat) to any OTHER battle group
    /// of the same faction.
    pub fn is_sector_taken_by_other_group(
        &self,
        faction: Faction,
        exclude_group_id: u32,
        cell: (usize, usize),
    ) -> bool {
        self.groups(faction).iter().any(|g| {
            g.id != exclude_group_id
                && (g.hold_sector_line.contains(&cell) || g.retreat_sector_line.contains(&cell))
        })
    }

    /// Sets or clears the Hold sector line for battle group `group_id`.
    /// Enforces 1..=max_sectors_per_group length, 4-connected (no-diagonal) contiguity, and
    /// same-faction sector exclusivity. Clearing Hold also clears Retreat; moving Hold clears
    /// Retreat if any Retreat sector is no longer valid relative to the new Hold line.
    pub fn set_group_hold_line(
        &mut self,
        faction: Faction,
        group_id: u32,
        cells: Vec<(usize, usize)>,
        hub_pos: Option<Vec2>,
        cfg: &GameConfig,
    ) -> bool {
        if self.group(faction, group_id).is_none() {
            return false;
        }
        if cells.is_empty() {
            if let Some(g) = self.group_mut(faction, group_id) {
                g.hold_sector_line.clear();
                g.retreat_sector_line.clear();
            }
            return true;
        }
        let min_len = cfg.battle_groups.min_sectors_per_group.max(1);
        let max_len = cfg.battle_groups.max_sectors_per_group.max(min_len);
        if cells.len() < min_len
            || cells.len() > max_len
            || !is_contiguous_sector_line(&cells, cfg)
            || cells
                .iter()
                .any(|&c| self.is_sector_taken_by_other_group(faction, group_id, c))
        {
            return false;
        }
        if let Some(g) = self.group_mut(faction, group_id) {
            g.hold_sector_line = cells;
            if !g.retreat_sector_line.is_empty()
                && hub_pos.is_none_or(|h| {
                    !is_valid_retreat_sector_line(
                        h,
                        &g.hold_sector_line,
                        &g.retreat_sector_line,
                        cfg,
                    )
                })
            {
                g.retreat_sector_line.clear();
            }
        }
        true
    }

    /// Sets or clears the Retreat sector line for battle group `group_id`.
    /// Requires the group's Hold line to be set first, enforces 1..=max_sectors_per_group length,
    /// 4-connected contiguity, Retreat placement strictly between Hub and Hold, and same-faction
    /// sector exclusivity.
    pub fn set_group_retreat_line(
        &mut self,
        faction: Faction,
        group_id: u32,
        cells: Vec<(usize, usize)>,
        hub_pos: Option<Vec2>,
        cfg: &GameConfig,
    ) -> bool {
        let Some(hold_snapshot) = self
            .group(faction, group_id)
            .map(|g| g.hold_sector_line.clone())
        else {
            return false;
        };
        if cells.is_empty() {
            if let Some(g) = self.group_mut(faction, group_id) {
                g.retreat_sector_line.clear();
            }
            return true;
        }
        if hold_snapshot.is_empty() {
            return false;
        }
        let Some(hub) = hub_pos else {
            return false;
        };
        let min_len = cfg.battle_groups.min_sectors_per_group.max(1);
        let max_len = cfg.battle_groups.max_sectors_per_group.max(min_len);
        if cells.len() < min_len
            || cells.len() > max_len
            || !is_valid_retreat_sector_line(hub, &hold_snapshot, &cells, cfg)
            || cells
                .iter()
                .any(|&c| self.is_sector_taken_by_other_group(faction, group_id, c))
        {
            return false;
        }
        if let Some(g) = self.group_mut(faction, group_id) {
            g.retreat_sector_line = cells;
        }
        true
    }
}

/// Returns `(cols, rows)` for the strategic map sector grid.
#[inline]
pub fn sector_grid_dims(cfg: &GameConfig) -> (usize, usize) {
    (
        cfg.territory.sector_grid_cols.max(2),
        cfg.territory.sector_grid_rows.max(1),
    )
}

/// Returns the world `(width, height)` of a single strategic map sector.
#[inline]
pub fn sector_cell_size(cfg: &GameConfig) -> Vec2 {
    let (cols, rows) = sector_grid_dims(cfg);
    Vec2::new(
        (cfg.map.width / cols as f32).max(1.0),
        (cfg.map.height / rows as f32).max(1.0),
    )
}

/// Maps a world `(x, y)` position into a strategic sector cell `(col, row)` in `0..cols, 0..rows`.
#[inline]
pub fn sector_cell_for_pos(pos: Vec2, cfg: &GameConfig) -> (usize, usize) {
    let (cols, rows) = sector_grid_dims(cfg);
    let sz = sector_cell_size(cfg);
    let hw = cfg.map.width * 0.5;
    let hh = cfg.map.height * 0.5;
    let col = (((pos.x + hw) / sz.x).floor() as isize).clamp(0, cols as isize - 1) as usize;
    let row = (((pos.y + hh) / sz.y).floor() as isize).clamp(0, rows as isize - 1) as usize;
    (col, row)
}

/// Returns the world-space center of strategic sector `(col, row)`.
#[inline]
pub fn sector_cell_center(cell: (usize, usize), cfg: &GameConfig) -> Vec2 {
    let (cols, rows) = sector_grid_dims(cfg);
    let sz = sector_cell_size(cfg);
    let hw = cfg.map.width * 0.5;
    let hh = cfg.map.height * 0.5;
    let c = cell.0.min(cols - 1);
    let r = cell.1.min(rows - 1);
    Vec2::new(-hw + (c as f32 + 0.5) * sz.x, -hh + (r as f32 + 0.5) * sz.y)
}

/// Returns `true` iff two strategic sectors share an orthogonal edge (strictly 4-neighbor, no diagonals).
#[inline]
pub fn are_sectors_orthogonal_adjacent(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0.abs_diff(b.0) + a.1.abs_diff(b.1) == 1
}

/// Validates that `cells` is a non-empty, in-bounds, duplicate-free, 4-connected (no-diagonal)
/// contiguous sequence of strategic sectors.
pub fn is_contiguous_sector_line(cells: &[(usize, usize)], cfg: &GameConfig) -> bool {
    if cells.is_empty() {
        return false;
    }
    let (cols, rows) = sector_grid_dims(cfg);
    let mut seen = HashSet::with_capacity(cells.len());
    for (idx, &cell) in cells.iter().enumerate() {
        if cell.0 >= cols || cell.1 >= rows || !seen.insert(cell) {
            return false;
        }
        if idx > 0 && !are_sectors_orthogonal_adjacent(cells[idx - 1], cell) {
            return false;
        }
    }
    true
}

/// Extends an in-progress sector line draft orthogonally (4-neighbor only, never diagonal) toward
/// `target`, capped at `max_len` sectors. Dragging back onto an already-drafted sector always
/// truncates the tail back to that sector. If the cursor jumped across multiple sectors or
/// diagonally in one frame, routes the shortest valid 4-connected path up to `max_len` sectors.
pub fn extend_sector_draft_orthogonally(
    draft: &mut Vec<(usize, usize)>,
    target: (usize, usize),
    max_len: usize,
    cfg: &GameConfig,
    can_visit: impl Fn((usize, usize)) -> bool,
) {
    let (cols, rows) = sector_grid_dims(cfg);
    if max_len == 0 || target.0 >= cols || target.1 >= rows {
        return;
    }
    if draft.is_empty() {
        if can_visit(target) {
            draft.push(target);
        }
        return;
    }
    if *draft.last().unwrap() == target {
        return;
    }
    if let Some(pos) = draft.iter().position(|&c| c == target) {
        draft.truncate(pos + 1);
        return;
    }
    if draft.len() >= max_len || !can_visit(target) {
        return;
    }

    let start = *draft.last().unwrap();
    if are_sectors_orthogonal_adjacent(start, target) {
        draft.push(target);
        return;
    }

    let remaining = max_len - draft.len();
    let dx = target.0 as isize - start.0 as isize;
    let dy = target.1 as isize - start.1 as isize;
    let sx = if dx >= 0 { 1isize } else { -1 };
    let sy = if dy >= 0 { 1isize } else { -1 };
    let dirs: [(isize, isize); 4] = if dx.abs() >= dy.abs() {
        [(sx, 0), (0, sy), (-sx, 0), (0, -sy)]
    } else {
        [(0, sy), (sx, 0), (0, -sy), (-sx, 0)]
    };

    let blocked: HashSet<(usize, usize)> = draft.iter().copied().collect();
    let total = cols * rows;
    let idx_of = |c: (usize, usize)| c.1 * cols + c.0;
    let mut visited = vec![false; total];
    let mut parent: Vec<Option<(usize, usize)>> = vec![None; total];
    let mut dist = vec![usize::MAX; total];
    let mut queue = VecDeque::new();
    visited[idx_of(start)] = true;
    dist[idx_of(start)] = 0;
    queue.push_back(start);

    let mut found = false;
    while let Some(cur) = queue.pop_front() {
        if cur == target {
            found = true;
            break;
        }
        let cd = dist[idx_of(cur)];
        if cd >= remaining {
            continue;
        }
        for (ox, oy) in dirs {
            let nx = cur.0 as isize + ox;
            let ny = cur.1 as isize + oy;
            if nx < 0 || ny < 0 || nx >= cols as isize || ny >= rows as isize {
                continue;
            }
            let next = (nx as usize, ny as usize);
            let nidx = idx_of(next);
            if visited[nidx] || blocked.contains(&next) || !can_visit(next) {
                continue;
            }
            visited[nidx] = true;
            dist[nidx] = cd + 1;
            parent[nidx] = Some(cur);
            queue.push_back(next);
        }
    }

    if !found {
        return;
    }
    let mut path = Vec::new();
    let mut cur = target;
    while cur != start {
        path.push(cur);
        cur = parent[idx_of(cur)].unwrap();
    }
    path.reverse();
    if draft.len() + path.len() <= max_len {
        draft.extend(path);
    }
}

/// Returns `true` if `candidate` is a valid retreat sector given a Hub at `hub_pos` and a battle
/// group's drawn `hold_line`: it must NOT overlap any Hold sector and must lie between the Hub
/// and the Hold line.
pub fn is_valid_retreat_sector(
    hub_pos: Vec2,
    hold_line: &[(usize, usize)],
    candidate: (usize, usize),
    cfg: &GameConfig,
) -> bool {
    let (cols, rows) = sector_grid_dims(cfg);
    if hold_line.is_empty()
        || candidate.0 >= cols
        || candidate.1 >= rows
        || hold_line.contains(&candidate)
    {
        return false;
    }
    let hub_col = sector_cell_for_pos(hub_pos, cfg).0;

    let min_row_dist = hold_line
        .iter()
        .map(|&(_, r)| r.abs_diff(candidate.1))
        .min()
        .unwrap_or(usize::MAX);
    let mut min_hc = usize::MAX;
    let mut max_hc = 0usize;
    for &(hc, hr) in hold_line {
        if hr.abs_diff(candidate.1) == min_row_dist {
            min_hc = min_hc.min(hc);
            max_hc = max_hc.max(hc);
        }
    }
    if min_hc == usize::MAX {
        return false;
    }
    if min_hc > hub_col {
        candidate.0 >= hub_col && candidate.0 < min_hc
    } else if max_hc < hub_col {
        candidate.0 > max_hc && candidate.0 <= hub_col
    } else {
        false
    }
}

/// Validates that an entire drawn retreat sector line is contiguous (no diagonals) and every
/// sector in it satisfies `is_valid_retreat_sector`.
pub fn is_valid_retreat_sector_line(
    hub_pos: Vec2,
    hold_line: &[(usize, usize)],
    retreat_line: &[(usize, usize)],
    cfg: &GameConfig,
) -> bool {
    is_contiguous_sector_line(retreat_line, cfg)
        && retreat_line
            .iter()
            .all(|&cell| is_valid_retreat_sector(hub_pos, hold_line, cell, cfg))
}

/// Returns `true` if world position `pos` lies strictly beyond `hold_line` on the enemy/hostile
/// side (relative to `front_dir`). Combat units holding or retreating behind this Hold line treat
/// these positions as hostile territory and must never cross through them to move along the line.
pub fn is_beyond_hold_line(
    pos: Vec2,
    front_dir: Vec2,
    hold_line: &[(usize, usize)],
    cfg: &GameConfig,
) -> bool {
    if hold_line.is_empty() {
        return false;
    }
    let fwd = if front_dir.length_squared() > 0.001 {
        front_dir.normalize()
    } else {
        Vec2::X
    };
    let (_, row) = sector_cell_for_pos(pos, cfg);
    let min_row_dist = hold_line
        .iter()
        .map(|&(_, hr)| hr.abs_diff(row))
        .min()
        .unwrap_or(usize::MAX);

    let mut min_hc = usize::MAX;
    let mut max_hc = 0usize;
    for &(hc, hr) in hold_line {
        if hr.abs_diff(row) == min_row_dist {
            min_hc = min_hc.min(hc);
            max_hc = max_hc.max(hc);
        }
    }
    if min_hc == usize::MAX {
        return false;
    }
    // Small clearance margin past the Hold centerline so drones standing on the line never clip
    // into hostile territory while forbidding crossing into enemy sectors beyond the line.
    let margin = 36.0;
    if fwd.x >= 0.0 {
        let limit_x = sector_cell_center((max_hc, row), cfg).x + margin;
        pos.x > limit_x
    } else {
        let limit_x = sector_cell_center((min_hc, row), cfg).x - margin;
        pos.x < limit_x
    }
}

/// Converts a contiguous drawn sector line into a world-space polyline used to position combat
/// units. Single-sector lines span vertically across the sector perpendicular to `front_dir`;
/// multi-sector lines pass through sector centers with end extensions that never protrude past
/// the Hold line toward the hostile side.
pub fn sector_line_polyline(
    cells: &[(usize, usize)],
    front_dir: Vec2,
    cfg: &GameConfig,
) -> Vec<Vec2> {
    if cells.is_empty() {
        return Vec::new();
    }
    let sz = sector_cell_size(cfg);
    let fwd = if front_dir.length_squared() > 0.001 {
        front_dir.normalize()
    } else {
        Vec2::X
    };
    if cells.len() == 1 {
        let center = sector_cell_center(cells[0], cfg);
        let lat = Vec2::new(-fwd.y, fwd.x);
        let span = if lat.y.abs() >= lat.x.abs() {
            sz.y * 0.42
        } else {
            sz.x * 0.42
        };
        return vec![
            clamp_to_map(center - lat * span, cfg, 30.0),
            clamp_to_map(center + lat * span, cfg, 30.0),
        ];
    }
    let mut pts: Vec<Vec2> = cells.iter().map(|&c| sector_cell_center(c, cfg)).collect();
    let first_out = (pts[0] - pts[1]).normalize_or_zero();
    let last_idx = pts.len() - 1;
    let last_out = (pts[last_idx] - pts[last_idx - 1]).normalize_or_zero();

    // Extend ends inside their outer sectors, but never extend forward toward the hostile side!
    let start_ext = if first_out.dot(fwd) > 0.25 {
        0.0
    } else if first_out.x.abs() >= first_out.y.abs() {
        sz.x * 0.35
    } else {
        sz.y * 0.35
    };
    let end_ext = if last_out.dot(fwd) > 0.25 {
        0.0
    } else if last_out.x.abs() >= last_out.y.abs() {
        sz.x * 0.35
    } else {
        sz.y * 0.35
    };
    if start_ext > 1.0 {
        let start_pt = clamp_to_map(pts[0] + first_out * start_ext, cfg, 30.0);
        pts.insert(0, start_pt);
    }
    if end_ext > 1.0 {
        let end_pt = clamp_to_map(pts[pts.len() - 1] + last_out * end_ext, cfg, 30.0);
        pts.push(end_pt);
    }
    pts
}

pub fn init_battle_groups_resource(mut commands: Commands) {
    commands.insert_resource(BattleGroupsState::new());
}

pub fn on_match_reset_battle_groups(
    _trigger: On<MatchResetWorld>,
    mut bg_state: ResMut<BattleGroupsState>,
) {
    bg_state.reset();
}

type BattleGroupSyncQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static Health,
        Option<&'static BattleGroupMember>,
        Has<MarkedForDecommission>,
    ),
>;

/// Reconciles live combat unit rosters per battle group and assigns any newly created combat
/// drones (factory-built or spawner-created) to a battle group according to the 75% fill threshold
/// and heaviest-losses-first reinforcement policy.
pub fn sync_battle_groups(
    mut commands: Commands,
    cfg: Res<GameConfig>,
    mut bg_state: ResMut<BattleGroupsState>,
    combat_q: BattleGroupSyncQuery,
) {
    // 1. Reset live counts on existing groups
    for g in &mut bg_state.blue_groups {
        g.light_count = 0;
        g.heavy_count = 0;
        g.artillery_count = 0;
    }
    for g in &mut bg_state.red_groups {
        g.light_count = 0;
        g.heavy_count = 0;
        g.artillery_count = 0;
    }

    // 2. Count existing assigned alive members and gather unassigned new combat drones
    let mut unassigned: Vec<(Entity, Faction, DroneKind)> = Vec::new();
    for (e, faction, drone, health, member_opt, marked_decomm) in combat_q.iter() {
        if !drone.kind.is_combat() || health.is_destroyed() || marked_decomm {
            continue;
        }
        if let Some(member) = member_opt {
            if let Some(g) = bg_state.group_mut(*faction, member.group_id) {
                match drone.kind {
                    DroneKind::LightCombat => g.light_count += 1,
                    DroneKind::HeavyCombat => g.heavy_count += 1,
                    DroneKind::Artillery => g.artillery_count += 1,
                    _ => {}
                }
                g.peak_count = g.peak_count.max(g.total_alive());
            } else {
                unassigned.push((e, *faction, drone.kind));
            }
        } else {
            unassigned.push((e, *faction, drone.kind));
        }
    }

    // 3. Assign newly created combat units deterministically by entity index
    unassigned.sort_by_key(|(e, _, _)| e.index());
    for (e, faction, kind) in unassigned {
        let group_id = bg_state.assign_unit_to_group(faction, kind, &cfg);
        commands
            .entity(e)
            .try_insert(BattleGroupMember { group_id });
    }
}
