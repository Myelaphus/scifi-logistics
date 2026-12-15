mod geometry;
mod hold_front;
mod obstacle_line;
mod sector_grid;

pub use geometry::*;
pub use hold_front::*;
pub use obstacle_line::*;
pub use sector_grid::*;

use bevy::prelude::*;

use crate::config::GameConfig;
use crate::core::MatchResetWorld;
use crate::fog::FogOfWar;
use crate::nav::NavGrid;
use crate::perf::{PerfCollector, PerfScope};
use crate::types::*;

/// Component attached to every combat drone indicating which faction battle group it belongs to.
#[derive(Component, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct BattleGroupMember {
    pub group_id: u32,
}

/// Orientation for a single-sector Hold or Retreat line (North-South vertical or East-West horizontal).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum SectorLineOrientation {
    #[default]
    NorthSouth,
    EastWest,
}

impl SectorLineOrientation {
    #[inline]
    pub fn toggle(self) -> Self {
        match self {
            Self::NorthSouth => Self::EastWest,
            Self::EastWest => Self::NorthSouth,
        }
    }

    #[inline]
    pub fn label(self) -> &'static str {
        match self {
            Self::NorthSouth => "N/S",
            Self::EastWest => "E/W",
        }
    }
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
    /// Per-battle-group movement stance (`Hold` or `Retreat`).
    pub stance: MovementStance,
    /// Contiguous (non-diagonal) Hold sector line assigned to this battle group.
    pub hold_sector_line: Vec<(usize, usize)>,
    /// Orientation used when `hold_sector_line` consists of a single sector (N/S or E/W).
    pub hold_single_orientation: SectorLineOrientation,
    /// Snapshotted default North (`Some(true)`) / South (`Some(false)`) facing for horizontal
    /// (E/W) Hold segments (sampled from territory ownership at placement). `None` falls back to
    /// facing toward the enemy Hub's Y coordinate.
    pub hold_ew_face_north: Option<bool>,
    /// Flips the automatic North/South enemy-facing side on horizontal (E/W) Hold segments.
    pub hold_flip_facing: bool,
    /// Contiguous (non-diagonal) Retreat sector line assigned to this battle group.
    pub retreat_sector_line: Vec<(usize, usize)>,
    /// Orientation used when `retreat_sector_line` consists of a single sector (N/S or E/W).
    pub retreat_single_orientation: SectorLineOrientation,
    /// Snapshotted default North (`Some(true)`) / South (`Some(false)`) facing for horizontal
    /// (E/W) Retreat segments.
    pub retreat_ew_face_north: Option<bool>,
    /// Flips the automatic North/South enemy-facing side on horizontal (E/W) Retreat segments.
    pub retreat_flip_facing: bool,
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
            stance: MovementStance::Hold,
            hold_sector_line: Vec::new(),
            hold_single_orientation: SectorLineOrientation::NorthSouth,
            hold_ew_face_north: None,
            hold_flip_facing: false,
            retreat_sector_line: Vec::new(),
            retreat_single_orientation: SectorLineOrientation::NorthSouth,
            retreat_ew_face_north: None,
            retreat_flip_facing: false,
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

    /// True if this battle group's Light Combat count is strictly below the configured threshold
    /// (default 75% of `max_light_combat`) at which excess Lights create a new battle group.
    #[inline]
    pub fn is_below_light_threshold(&self, cfg: &GameConfig) -> bool {
        self.light_count < cfg.battle_groups.light_threshold_count()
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
}

/// Resource storing all active battle groups for Blue and Red factions.
#[derive(Resource, Clone, Debug)]
pub struct BattleGroupsState {
    pub blue_groups: Vec<BattleGroup>,
    pub red_groups: Vec<BattleGroup>,
    pub next_blue_id: u32,
    pub next_red_id: u32,
    /// Monotonic counter bumped whenever any Hold/Retreat line, orientation, or facing changes.
    pub layout_version: u64,
    /// Per-faction monotonic layout counters so Red AI updates never invalidate Blue's nav mask
    /// or cached formation slots (and vice versa).
    pub blue_layout_version: u64,
    pub red_layout_version: u64,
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
            layout_version: 1,
            blue_layout_version: 1,
            red_layout_version: 1,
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

    #[inline]
    pub fn faction_layout_version(&self, faction: Faction) -> u64 {
        match faction {
            Faction::Blue => self.blue_layout_version,
            Faction::Red => self.red_layout_version,
        }
    }

    fn bump_layout_for(&mut self, faction: Faction) {
        self.layout_version = self.layout_version.wrapping_add(1).max(1);
        match faction {
            Faction::Blue => {
                self.blue_layout_version = self.blue_layout_version.wrapping_add(1).max(1);
            }
            Faction::Red => {
                self.red_layout_version = self.red_layout_version.wrapping_add(1).max(1);
            }
        }
    }

    /// Assigns a combat drone of `kind` to an appropriate battle group based on per-type unit
    /// levels, returning `None` if the unit is excess reserve that must idle at home until a new
    /// battle group is created or an existing slot opens:
    /// - **Light Combat:** Prioritizes existing groups below the Light fill threshold (default 75%
    ///   of `max_light_combat`) with the **fewest Light Combat** drones. If all existing groups
    ///   meet that threshold (or none exist), creates a new battle group if under `max_groups`.
    ///   Once at `max_groups`, fills remaining Light slots up to `max_light_combat` (fewest first);
    ///   returns `None` only when all `max_groups` are at full Light cap.
    /// - **Heavy Combat / Artillery:** NEVER creates a new battle group. Assigns to the existing
    ///   group with room (`count_of(kind) < capacity_of(kind)`) that has the **fewest** units of
    ///   that type. Returns `None` when no existing group has room (idles at home in reserve).
    pub fn assign_unit_to_group(
        &mut self,
        faction: Faction,
        kind: DroneKind,
        cfg: &GameConfig,
    ) -> Option<u32> {
        let max_groups = cfg.battle_groups.max_groups.max(1);
        let target_idx = match kind {
            DroneKind::LightCombat => {
                // 1. Existing group below light threshold with the fewest Light Combat drones
                let below_thresh = self
                    .groups(faction)
                    .iter()
                    .enumerate()
                    .filter(|(_, g)| g.has_room_for(kind, cfg) && g.is_below_light_threshold(cfg))
                    .min_by_key(|(_, g)| (g.light_count, g.id))
                    .map(|(i, _)| i);

                if let Some(idx) = below_thresh {
                    Some(idx)
                } else if self.groups(faction).len() < max_groups {
                    // 2. Excess Light Combat creates a new battle group (up to max_groups)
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
                    Some(groups.len() - 1)
                } else {
                    // 3. Already at max_groups: top up existing groups up to max_light_combat
                    self.groups(faction)
                        .iter()
                        .enumerate()
                        .filter(|(_, g)| g.has_room_for(kind, cfg))
                        .min_by_key(|(_, g)| (g.light_count, g.id))
                        .map(|(i, _)| i)
                }
            }
            DroneKind::HeavyCombat | DroneKind::Artillery => {
                // Heavy & Artillery only fill existing battle groups (fewest of that type first);
                // excess units idle at home until a new BG is created or a slot opens.
                self.groups(faction)
                    .iter()
                    .enumerate()
                    .filter(|(_, g)| g.has_room_for(kind, cfg))
                    .min_by_key(|(_, g)| (g.count_of(kind), g.id))
                    .map(|(i, _)| i)
            }
            _ => None,
        }?;

        let g = &mut self.groups_mut(faction)[target_idx];
        match kind {
            DroneKind::LightCombat => g.light_count += 1,
            DroneKind::HeavyCombat => g.heavy_count += 1,
            DroneKind::Artillery => g.artillery_count += 1,
            _ => {}
        }
        g.peak_count = g.peak_count.max(g.total_alive());
        Some(g.id)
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
                g.hold_ew_face_north = None;
                g.hold_flip_facing = false;
                g.retreat_sector_line.clear();
                g.retreat_ew_face_north = None;
                g.retreat_flip_facing = false;
            }
            self.bump_layout_for(faction);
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
            g.hold_ew_face_north = None;
            g.hold_flip_facing = false;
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
                g.retreat_ew_face_north = None;
                g.retreat_flip_facing = false;
            }
        }
        self.bump_layout_for(faction);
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
                g.retreat_ew_face_north = None;
                g.retreat_flip_facing = false;
            }
            self.bump_layout_for(faction);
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
            g.retreat_ew_face_north = None;
            g.retreat_flip_facing = false;
        }
        self.bump_layout_for(faction);
        true
    }

    /// Sets the single-sector Hold orientation for battle group `group_id`.
    pub fn set_group_hold_orientation(
        &mut self,
        faction: Faction,
        group_id: u32,
        orientation: SectorLineOrientation,
    ) {
        if let Some(g) = self.group_mut(faction, group_id) {
            g.hold_single_orientation = orientation;
            self.bump_layout_for(faction);
        }
    }

    /// Toggles the single-sector Hold orientation (N/S <-> E/W) for battle group `group_id`.
    pub fn toggle_group_hold_orientation(&mut self, faction: Faction, group_id: u32) {
        if let Some(g) = self.group_mut(faction, group_id) {
            g.hold_single_orientation = g.hold_single_orientation.toggle();
            self.bump_layout_for(faction);
        }
    }

    /// Sets the single-sector Retreat orientation for battle group `group_id`.
    pub fn set_group_retreat_orientation(
        &mut self,
        faction: Faction,
        group_id: u32,
        orientation: SectorLineOrientation,
    ) {
        if let Some(g) = self.group_mut(faction, group_id) {
            g.retreat_single_orientation = orientation;
            self.bump_layout_for(faction);
        }
    }

    /// Toggles the single-sector Retreat orientation (N/S <-> E/W) for battle group `group_id`.
    pub fn toggle_group_retreat_orientation(&mut self, faction: Faction, group_id: u32) {
        if let Some(g) = self.group_mut(faction, group_id) {
            g.retreat_single_orientation = g.retreat_single_orientation.toggle();
            self.bump_layout_for(faction);
        }
    }

    /// Sets the snapshotted default North/South E/W facing for battle group `group_id`'s Hold line.
    pub fn set_group_hold_ew_face_north(
        &mut self,
        faction: Faction,
        group_id: u32,
        face_north: Option<bool>,
    ) {
        if let Some(g) = self.group_mut(faction, group_id) {
            g.hold_ew_face_north = face_north;
            self.bump_layout_for(faction);
        }
    }

    /// Sets the snapshotted default North/South E/W facing for battle group `group_id`'s Retreat line.
    pub fn set_group_retreat_ew_face_north(
        &mut self,
        faction: Faction,
        group_id: u32,
        face_north: Option<bool>,
    ) {
        if let Some(g) = self.group_mut(faction, group_id) {
            g.retreat_ew_face_north = face_north;
            self.bump_layout_for(faction);
        }
    }

    /// Flips the enemy-facing normal for a battle group's Hold line.
    pub fn flip_group_hold_facing(&mut self, faction: Faction, group_id: u32) {
        if let Some(g) = self.group_mut(faction, group_id) {
            g.hold_flip_facing = !g.hold_flip_facing;
            self.bump_layout_for(faction);
        }
    }

    /// Flips the enemy-facing normal for a battle group's Retreat line.
    pub fn flip_group_retreat_facing(&mut self, faction: Faction, group_id: u32) {
        if let Some(g) = self.group_mut(faction, group_id) {
            g.retreat_flip_facing = !g.retreat_flip_facing;
            self.bump_layout_for(faction);
        }
    }

    /// Resolves the connected world-space polyline and per-segment enemy-facing normals for
    /// `group_id`'s Hold (`is_retreat = false`) or Retreat (`is_retreat = true`) line, taking
    /// neighboring battle groups of the same faction into account so adjacent lines join cleanly
    /// at L-corners and inherit consistent E/W facing normals.
    pub fn resolve_group_line(
        &self,
        faction: Faction,
        group_id: u32,
        is_retreat: bool,
        enemy_hub_pos: Option<Vec2>,
        default_front_dir: Vec2,
        cfg: &GameConfig,
    ) -> Option<ResolvedSectorLine> {
        let groups = self.groups(faction);
        let lines: Vec<GroupLineRef<'_>> = groups
            .iter()
            .filter_map(|g| {
                let (cells, orient, ew_face_north, flip) = if is_retreat {
                    (
                        g.retreat_sector_line.as_slice(),
                        g.retreat_single_orientation,
                        g.retreat_ew_face_north,
                        g.retreat_flip_facing,
                    )
                } else {
                    (
                        g.hold_sector_line.as_slice(),
                        g.hold_single_orientation,
                        g.hold_ew_face_north,
                        g.hold_flip_facing,
                    )
                };
                if cells.is_empty() {
                    None
                } else {
                    Some(GroupLineRef {
                        id: g.id,
                        cells,
                        single_orient: orient,
                        ew_face_north,
                        flip_facing: flip,
                    })
                }
            })
            .collect();
        resolve_line_in_faction(&lines, group_id, enemy_hub_pos, default_front_dir, cfg)
    }

    /// Resolves what `group_id`'s Hold (`is_retreat = false`) or Retreat (`is_retreat = true`)
    /// line will look like if committed with `draft_cells`, `single_orient`, `ew_face_north`, and
    /// `flip_facing`, including neighbor L-corners and exact enemy-facing normals.
    #[allow(clippy::too_many_arguments)]
    pub fn preview_group_line(
        &self,
        faction: Faction,
        group_id: u32,
        is_retreat: bool,
        draft_cells: &[(usize, usize)],
        single_orient: SectorLineOrientation,
        ew_face_north: Option<bool>,
        flip_facing: bool,
        enemy_hub_pos: Option<Vec2>,
        default_front_dir: Vec2,
        cfg: &GameConfig,
    ) -> Option<ResolvedSectorLine> {
        if draft_cells.is_empty() {
            return None;
        }
        let groups = self.groups(faction);
        let mut lines: Vec<GroupLineRef<'_>> = groups
            .iter()
            .filter_map(|g| {
                if g.id == group_id {
                    return None;
                }
                let (cells, orient, ew_north, flip) = if is_retreat {
                    (
                        g.retreat_sector_line.as_slice(),
                        g.retreat_single_orientation,
                        g.retreat_ew_face_north,
                        g.retreat_flip_facing,
                    )
                } else {
                    (
                        g.hold_sector_line.as_slice(),
                        g.hold_single_orientation,
                        g.hold_ew_face_north,
                        g.hold_flip_facing,
                    )
                };
                if cells.is_empty() {
                    None
                } else {
                    Some(GroupLineRef {
                        id: g.id,
                        cells,
                        single_orient: orient,
                        ew_face_north: ew_north,
                        flip_facing: flip,
                    })
                }
            })
            .collect();
        lines.push(GroupLineRef {
            id: group_id,
            cells: draft_cells,
            single_orient,
            ew_face_north,
            flip_facing,
        });
        resolve_line_in_faction(&lines, group_id, enemy_hub_pos, default_front_dir, cfg)
    }

    /// Sets the per-battle-group `MovementStance` (`Hold` or `Retreat`) and bumps `layout_version`.
    pub fn set_group_stance(&mut self, faction: Faction, group_id: u32, stance: MovementStance) {
        let mut changed = false;
        if let Some(g) = self.group_mut(faction, group_id)
            && g.stance != stance
        {
            g.stance = stance;
            changed = true;
        }
        if changed {
            self.bump_layout_for(faction);
        }
    }

    /// Default defensive vertical line in front of a faction's Hub used when a battle group does
    /// not yet have an assigned Hold sector line.
    pub fn default_hub_defensive_line(
        hub_pos: Vec2,
        default_front_dir: Vec2,
        cfg: &GameConfig,
    ) -> ResolvedSectorLine {
        let fwd = if default_front_dir.length_squared() > 0.001 {
            default_front_dir.normalize()
        } else {
            Vec2::X
        };
        let vert_normal = Vec2::new(if fwd.x >= 0.0 { 1.0 } else { -1.0 }, 0.0);
        let center = crate::map::clamp_to_map(
            hub_pos + vert_normal * cfg.territory.hub_initial_radius,
            cfg,
            40.0,
        );
        let half_span = (cfg.territory.hub_initial_radius * 0.90).max(160.0);
        let p0 = crate::map::clamp_to_map(center - Vec2::Y * half_span, cfg, 30.0);
        let p1 = crate::map::clamp_to_map(center + Vec2::Y * half_span, cfg, 30.0);
        ResolvedSectorLine {
            points: vec![p0, p1],
            segment_normals: vec![vert_normal],
            has_horizontal: false,
            has_vertical: true,
            ew_normal: Vec2::Y,
            ns_normal: vert_normal,
            is_auto_corner: false,
            is_locked_corner: false,
        }
    }

    /// Builds the unified faction-wide Hold front covering every friendly battle group with an
    /// active Hold line. Returns `None` if none exist.
    pub fn build_faction_hold_front(
        &self,
        faction: Faction,
        enemy_hub_pos: Option<Vec2>,
        default_front_dir: Vec2,
        cfg: &GameConfig,
    ) -> Option<FactionHoldFront> {
        let lines: Vec<GroupLineRef<'_>> = self
            .groups(faction)
            .iter()
            .filter_map(|g| {
                if g.hold_sector_line.is_empty() {
                    None
                } else {
                    Some(GroupLineRef {
                        id: g.id,
                        cells: g.hold_sector_line.as_slice(),
                        single_orient: g.hold_single_orientation,
                        ew_face_north: g.hold_ew_face_north,
                        flip_facing: g.hold_flip_facing,
                    })
                }
            })
            .collect();
        if lines.is_empty() {
            return None;
        }
        let resolved: Vec<ResolvedSectorLine> = lines
            .iter()
            .filter_map(|l| {
                resolve_line_in_faction(&lines, l.id, enemy_hub_pos, default_front_dir, cfg)
            })
            .collect();
        FactionHoldFront::from_resolved_lines(&resolved, default_front_dir)
    }

    /// Deterministic hash representing the faction-wide Hold front for nav path cache invalidation.
    pub fn faction_hold_constraint_hash(&self, faction: Faction) -> u64 {
        let has_active_hold = self.groups(faction).iter().any(|g| {
            !g.hold_sector_line.is_empty()
                && matches!(g.stance, MovementStance::Hold | MovementStance::Retreat)
        });
        if !has_active_hold {
            return 0;
        }
        let fac_ver = self.faction_layout_version(faction);
        let h =
            ((faction as u64).wrapping_add(1) << 56) ^ fac_ver.wrapping_mul(0x517C_C1B7_2722_0A95);
        h.max(1)
    }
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

/// Returns `true` when a combat drone is disabled or incapacitated for any reason (destroyed,
/// heavy damage, over drone cap, out of battery/fuel, carried by a Hauler, or marked for
/// decommission) and therefore must not count toward or occupy a Battle Group slot.
#[inline]
pub fn is_combat_drone_disabled_for_bg(
    health: &Health,
    power: Option<&Power>,
    fuel: Option<&Fuel>,
    marked_decomm: bool,
    over_cap: bool,
    carried: bool,
    cfg: &GameConfig,
) -> bool {
    health.is_destroyed()
        || health.is_disabled(&cfg.health)
        || drone_is_offline(power, fuel)
        || marked_decomm
        || over_cap
        || carried
}

type BattleGroupSyncQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static Health,
        (Option<&'static Power>, Option<&'static Fuel>),
        Option<&'static BattleGroupMember>,
        (
            Has<MarkedForDecommission>,
            Has<OverCapDisabled>,
            Has<CarriedBy>,
        ),
    ),
>;

/// Reconciles live active combat unit rosters per battle group and assigns any newly created or
/// recovered (no longer disabled) combat drones to a battle group according to the 75% fill
/// threshold and fewest-of-type reinforcement policy.
pub fn sync_battle_groups(
    mut commands: Commands,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    mut bg_state: ResMut<BattleGroupsState>,
    combat_q: BattleGroupSyncQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimBattleGroups));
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

    let mut unassigned: Vec<(Entity, Faction, DroneKind)> = Vec::new();
    for (
        e,
        faction,
        drone,
        health,
        (power, fuel),
        member_opt,
        (marked_decomm, over_cap, carried),
    ) in combat_q.iter()
    {
        if !drone.kind.is_combat() {
            continue;
        }
        if is_combat_drone_disabled_for_bg(
            health,
            power,
            fuel,
            marked_decomm,
            over_cap,
            carried,
            &cfg,
        ) {
            if member_opt.is_some() {
                commands.entity(e).try_remove::<BattleGroupMember>();
            }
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
                commands.entity(e).try_remove::<BattleGroupMember>();
                unassigned.push((e, *faction, drone.kind));
            }
        } else {
            unassigned.push((e, *faction, drone.kind));
        }
    }

    // Process LightCombat before Heavy/Artillery so excess Lights creating a new BG immediately
    // unlock open Heavy/Artillery slots for reserve units waiting at home on the same tick.
    unassigned.sort_by_key(|(e, _, kind)| {
        let prio = if *kind == DroneKind::LightCombat {
            0u8
        } else {
            1u8
        };
        (prio, e.index())
    });
    for (e, faction, kind) in unassigned {
        if let Some(group_id) = bg_state.assign_unit_to_group(faction, kind, &cfg) {
            commands
                .entity(e)
                .try_insert(BattleGroupMember { group_id });
        }
    }
}

/// Finds the nearest valid, unoccupied, friendly-controlled sector to `anchor_pos` so a battle
/// group whose Hold order was invalidated (e.g. revealed majority lake) forms up nearby instead
/// of returning all the way to its Hub.
#[allow(clippy::too_many_arguments)]
pub fn find_nearest_friendly_unoccupied_sector(
    faction: Faction,
    group_id: u32,
    anchor_pos: Vec2,
    friendly_hub_pos: Option<Vec2>,
    bg_state: &BattleGroupsState,
    nav: &NavGrid,
    fog: &FogOfWar,
    territory: Option<&crate::territory::TerritoryState>,
    cfg: &GameConfig,
) -> Option<(usize, usize)> {
    let (cols, rows) = sector_grid_dims(cfg);
    // Tier 0: >= 50% friendly & friendly >= enemy
    // Tier 1: > 0% friendly & friendly >= enemy
    // Tier 2: fallback non-hostile sector when no friendly territory is unoccupied/available
    let mut best: Option<(u8, f32, f32, (usize, usize))> = None;

    for col in 0..cols {
        for row in 0..rows {
            let cell = (col, row);
            if bg_state.is_sector_taken_by_other_group(faction, group_id, cell)
                || is_sector_known_majority_lake(cell, faction, nav, fog, cfg)
            {
                continue;
            }
            let (friendly_frac, enemy_frac) = territory
                .map(|t| {
                    let (bf, rf) = t.sector_territory_fractions_for(faction, cell, cfg);
                    match faction {
                        Faction::Blue => (bf, rf),
                        Faction::Red => (rf, bf),
                    }
                })
                .unwrap_or((0.0, 0.0));

            let tier = if friendly_frac >= 0.50 && friendly_frac >= enemy_frac {
                0u8
            } else if friendly_frac > 0.01 && friendly_frac >= enemy_frac {
                1u8
            } else if enemy_frac <= 0.05 {
                2u8
            } else {
                continue;
            };

            let center = sector_cell_center(cell, cfg);
            let d_anchor_sq = center.distance_squared(anchor_pos);
            let d_hub_sq = friendly_hub_pos
                .map(|hp| center.distance_squared(hp))
                .unwrap_or(0.0);

            let is_better = match best {
                None => true,
                Some((bt, bd, bh, _)) => {
                    tier < bt
                        || (tier == bt
                            && (d_anchor_sq + 1.0 < bd
                                || ((d_anchor_sq - bd).abs() <= 1.0 && d_hub_sq < bh)))
                }
            };
            if is_better {
                best = Some((tier, d_anchor_sq, d_hub_sq, cell));
            }
        }
    }

    best.map(|(_, _, _, cell)| cell)
}

/// Abandons any Hold or Retreat sector order once fog-of-war reveals that a sector in the order
/// is majority lake (`> 50%` revealed water). Abandoned Hold orders relocate the battle group to
/// form up in the nearest friendly, unoccupied sector instead of returning to the Hub.
pub fn abandon_revealed_majority_lake_orders(
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    nav: Option<Res<NavGrid>>,
    fog: Option<Res<FogOfWar>>,
    territory: Option<Res<crate::territory::TerritoryState>>,
    mut bg_state: ResMut<BattleGroupsState>,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimBattleGroups));
    let (Some(nav), Some(fog)) = (nav.as_deref(), fog.as_deref()) else {
        return;
    };
    let terr = territory.as_deref();
    for faction in [Faction::Blue, Faction::Red] {
        let friendly_hub_pos = terr.and_then(|t| t.front(faction).hub_pos);
        let hold_to_relocate: Vec<(u32, Vec2, SectorLineOrientation)> = bg_state
            .groups(faction)
            .iter()
            .filter(|g| {
                g.hold_sector_line
                    .iter()
                    .any(|&c| is_sector_known_majority_lake(c, faction, nav, fog, &cfg))
            })
            .map(|g| {
                let n = g.hold_sector_line.len().max(1) as f32;
                let anchor = g
                    .hold_sector_line
                    .iter()
                    .map(|&c| sector_cell_center(c, &cfg))
                    .sum::<Vec2>()
                    / n;
                (g.id, anchor, g.hold_single_orientation)
            })
            .collect();
        for (gid, anchor, prev_orient) in hold_to_relocate {
            if let Some(fallback_cell) = find_nearest_friendly_unoccupied_sector(
                faction,
                gid,
                anchor,
                friendly_hub_pos,
                &bg_state,
                nav,
                fog,
                terr,
                &cfg,
            ) {
                let new_cells = vec![fallback_cell];
                bg_state.set_group_hold_line(
                    faction,
                    gid,
                    new_cells.clone(),
                    friendly_hub_pos,
                    &cfg,
                );
                bg_state.set_group_hold_orientation(faction, gid, prev_orient);
                if let Some(t) = terr {
                    let enemy_hub_pos = t.front(faction.enemy()).hub_pos;
                    let ew_north =
                        t.suggest_ew_facing_north(faction, &new_cells, enemy_hub_pos, &cfg);
                    bg_state.set_group_hold_ew_face_north(faction, gid, Some(ew_north));
                }
            } else {
                bg_state.set_group_hold_line(faction, gid, Vec::new(), friendly_hub_pos, &cfg);
            }
        }

        let retreat_to_clear: Vec<u32> = bg_state
            .groups(faction)
            .iter()
            .filter(|g| {
                g.retreat_sector_line
                    .iter()
                    .any(|&c| is_sector_known_majority_lake(c, faction, nav, fog, &cfg))
            })
            .map(|g| g.id)
            .collect();
        for gid in retreat_to_clear {
            bg_state.set_group_retreat_line(faction, gid, Vec::new(), friendly_hub_pos, &cfg);
        }
    }
}
