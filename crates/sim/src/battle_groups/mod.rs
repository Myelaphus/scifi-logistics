mod flex_line;
mod geometry;
mod hold_front;
mod obstacle_line;
mod sector_grid;
mod staging;

pub use flex_line::*;
pub use geometry::*;
pub use hold_front::*;
pub use obstacle_line::*;
pub use sector_grid::*;
pub use staging::*;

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
    pub commander_count: usize,
    pub light_count: usize,
    pub ifv_count: usize,
    pub heavy_count: usize,
    pub artillery_count: usize,
    /// Live Light Combat counts per squad (`0..light_squad_count`, up to 8 LCDs per squad).
    pub squad_counts: Vec<usize>,
    /// Active Commander drone anchoring this battle group, if any.
    pub commander_entity: Option<Entity>,
    /// Last known world position of this battle group's active Commander drone.
    pub commander_pos: Option<Vec2>,
    /// True once a Commander drone has ever been assigned to this battle group.
    pub had_commander: bool,
    /// False while the battle group has lost its Commander and is waiting for a replacement
    /// Commander to reach the group's sector (blocks new movement orders).
    pub command_ready: bool,
    /// True after a Commander is lost until a replacement Commander arrives at the group's sector.
    pub awaiting_commander_arrival: bool,
    /// Effective movement speed of the slowest active joined member in this battle group.
    pub group_move_speed: f32,
    /// Temporary speed multiplier (<= 1.0) applied to the Commander during transit when joined
    /// escorts lag far behind around obstacles so the group stays cohesive.
    pub commander_cohesion_mult: f32,
    /// Dynamic formation-pacing multiplier (`0.0..=1.0`) applied to the Commander while in transit
    /// so escorts can smoothly form up into crisp column or line rows and stay locked in their slots.
    pub commander_formation_mult: f32,
    /// True while this battle group is marching long-distance (`> bg_column_min_sectors`) in
    /// narrow elongated column formation; transitions back to standard formation in the
    /// penultimate sector before its destination.
    pub in_column_march: bool,
    /// True before column movement commences while paired Light Combat squads are boarding
    /// their assigned IFVs (one squad per IFV).
    pub mounting_for_column: bool,
    /// Elapsed seconds spent waiting for paired squads to finish boarding IFVs (hard cap prevents
    /// an obstructed straggler from stalling a battle group forever).
    pub mount_wait_timer: f32,
    /// Smoothed travel heading while in column march so turns wheel gradually instead of snapping.
    pub column_heading: Option<Vec2>,
    /// Stable slot ordering captured on column entry so units keep deterministic ranks/lanes
    /// without swapping slots every tick.
    pub column_slot_order: Vec<Entity>,
    /// True until this newly created battle group has received its initial open-sector staging
    /// assignment (or an explicit manual Hold order/clear).
    pub needs_initial_staging: bool,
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
            commander_count: 0,
            light_count: 0,
            ifv_count: 0,
            heavy_count: 0,
            artillery_count: 0,
            squad_counts: Vec::new(),
            commander_entity: None,
            commander_pos: None,
            had_commander: false,
            command_ready: true,
            awaiting_commander_arrival: false,
            group_move_speed: f32::INFINITY,
            commander_cohesion_mult: 1.0,
            commander_formation_mult: 1.0,
            in_column_march: false,
            mounting_for_column: false,
            mount_wait_timer: 0.0,
            column_heading: None,
            column_slot_order: Vec::new(),
            needs_initial_staging: true,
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
        self.commander_count
            + self.light_count
            + self.ifv_count
            + self.heavy_count
            + self.artillery_count
    }

    #[inline]
    pub fn count_of(&self, kind: DroneKind) -> usize {
        match kind {
            DroneKind::Commander => self.commander_count,
            DroneKind::LightCombat => self.light_count,
            DroneKind::Ifv => self.ifv_count,
            DroneKind::HeavyCombat => self.heavy_count,
            DroneKind::Artillery => self.artillery_count,
            _ => 0,
        }
    }

    #[inline]
    pub fn capacity_of(kind: DroneKind, cfg: &GameConfig) -> usize {
        match kind {
            DroneKind::Commander => cfg.battle_groups.max_commanders,
            DroneKind::LightCombat => cfg.battle_groups.max_light_combat,
            DroneKind::Ifv => cfg.battle_groups.max_ifv,
            DroneKind::HeavyCombat => cfg.battle_groups.max_heavy_combat,
            DroneKind::Artillery => cfg.battle_groups.max_artillery,
            _ => 0,
        }
    }

    /// Assigns a Light Combat drone to the first squad with vacancy (`< light_squad_size`) and
    /// increments that squad's count.
    pub fn assign_light_squad(&mut self, cfg: &GameConfig) -> u8 {
        let squad_size = cfg.battle_groups.light_squad_size.max(1);
        let num_squads = cfg.battle_groups.light_squad_count();
        if self.squad_counts.len() < num_squads {
            self.squad_counts.resize(num_squads, 0);
        }
        let chosen = (0..num_squads)
            .find(|&s| self.squad_counts[s] < squad_size)
            .unwrap_or_else(|| {
                (0..num_squads)
                    .min_by_key(|&s| self.squad_counts[s])
                    .unwrap_or(0)
            });
        self.squad_counts[chosen] += 1;
        chosen as u8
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
    /// Dedicated unobstructed staging sector near each faction's base for unassigned reserve units.
    pub blue_reserve_sector: Option<(usize, usize)>,
    pub red_reserve_sector: Option<(usize, usize)>,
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
            blue_reserve_sector: None,
            red_reserve_sector: None,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    #[inline]
    pub fn reserve_sector(&self, faction: Faction) -> Option<(usize, usize)> {
        match faction {
            Faction::Blue => self.blue_reserve_sector,
            Faction::Red => self.red_reserve_sector,
        }
    }

    #[inline]
    pub fn set_reserve_sector(&mut self, faction: Faction, cell: Option<(usize, usize)>) {
        match faction {
            Faction::Blue => self.blue_reserve_sector = cell,
            Faction::Red => self.red_reserve_sector = cell,
        }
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

    /// Returns `true` if battle group `group_id` exists and is permitted to receive new movement
    /// orders (i.e. has not lost its Commander without a replacement reaching the sector).
    #[inline]
    pub fn can_receive_orders(&self, faction: Faction, group_id: u32) -> bool {
        self.group(faction, group_id)
            .is_some_and(|g| g.command_ready)
    }

    /// Assigns a combat drone of `kind` to an appropriate battle group, returning `None` if the
    /// unit is excess reserve that must idle at home until a Commander creates a new battle group
    /// or an existing slot opens:
    /// - **Commander:** Fills any existing battle group with a commander vacancy first (prioritizing
    ///   groups with the most surviving units). Only when no existing battle group has a commander
    ///   vacancy does it create a new battle group (up to `max_groups`).
    /// - **Light Combat / Heavy Combat / Artillery:** NEVER creates a new battle group. Assigns to
    ///   an existing battle group with room (preferring groups with active command and fewest units
    ///   of that type; Light Combat balances below `light_threshold_count` before topping up).
    pub fn assign_unit_to_group(
        &mut self,
        faction: Faction,
        kind: DroneKind,
        cfg: &GameConfig,
    ) -> Option<u32> {
        let max_groups = cfg.battle_groups.max_groups.max(1);
        let target_idx = match kind {
            DroneKind::Commander => {
                // 1. Fill any existing battle group with a Commander vacancy first
                //    (preferring groups that already have surviving troops waiting for a leader).
                let vacant = self
                    .groups(faction)
                    .iter()
                    .enumerate()
                    .filter(|(_, g)| g.has_room_for(DroneKind::Commander, cfg))
                    .min_by_key(|(_, g)| {
                        (
                            !g.awaiting_commander_arrival,
                            std::cmp::Reverse(g.total_alive()),
                            g.id,
                        )
                    })
                    .map(|(i, _)| i);

                if let Some(idx) = vacant {
                    Some(idx)
                } else if self.groups(faction).len() < max_groups {
                    // 2. No vacancies in existing BGs: Commander forms a new battle group!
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
                    let mut bg = BattleGroup::new(id, faction);
                    bg.had_commander = true;
                    bg.command_ready = true;
                    bg.awaiting_commander_arrival = false;
                    let groups = self.groups_mut(faction);
                    groups.push(bg);
                    Some(groups.len() - 1)
                } else {
                    None
                }
            }
            DroneKind::LightCombat => {
                // Lights never create new battle groups; fill existing groups below threshold
                // first (fewest Lights), then top up to max_light_combat.
                let below_thresh = self
                    .groups(faction)
                    .iter()
                    .enumerate()
                    .filter(|(_, g)| g.has_room_for(kind, cfg) && g.is_below_light_threshold(cfg))
                    .min_by_key(|(_, g)| (!g.command_ready, g.light_count, g.id))
                    .map(|(i, _)| i);

                below_thresh.or_else(|| {
                    self.groups(faction)
                        .iter()
                        .enumerate()
                        .filter(|(_, g)| g.has_room_for(kind, cfg))
                        .min_by_key(|(_, g)| (!g.command_ready, g.light_count, g.id))
                        .map(|(i, _)| i)
                })
            }
            DroneKind::Ifv | DroneKind::HeavyCombat | DroneKind::Artillery => {
                // IFV, Heavy & Artillery only fill existing battle groups (fewest of that type first);
                // excess units idle at home until a Commander creates a new BG or a slot opens.
                self.groups(faction)
                    .iter()
                    .enumerate()
                    .filter(|(_, g)| g.has_room_for(kind, cfg))
                    .min_by_key(|(_, g)| (!g.command_ready, g.count_of(kind), g.id))
                    .map(|(i, _)| i)
            }
            _ => None,
        }?;

        let g = &mut self.groups_mut(faction)[target_idx];
        match kind {
            DroneKind::Commander => {
                g.commander_count += 1;
                g.had_commander = true;
                if !g.awaiting_commander_arrival {
                    g.command_ready = true;
                }
            }
            DroneKind::LightCombat => g.light_count += 1,
            DroneKind::Ifv => g.ifv_count += 1,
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
        if !self.can_receive_orders(faction, group_id) {
            return false;
        }
        if cells.is_empty() {
            if let Some(g) = self.group_mut(faction, group_id) {
                g.needs_initial_staging = false;
                g.hold_sector_line.clear();
                g.hold_ew_face_north = None;
                g.hold_flip_facing = false;
                g.retreat_sector_line.clear();
                g.retreat_ew_face_north = None;
                g.retreat_flip_facing = false;
                g.in_column_march = false;
                g.mounting_for_column = false;
                g.mount_wait_timer = 0.0;
                g.commander_formation_mult = 1.0;
                g.column_heading = None;
                g.column_slot_order.clear();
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
            g.needs_initial_staging = false;
            g.hold_sector_line = cells;
            g.hold_ew_face_north = None;
            g.hold_flip_facing = false;
            g.in_column_march = false;
            g.mounting_for_column = false;
            g.mount_wait_timer = 0.0;
            g.commander_formation_mult = 1.0;
            g.column_heading = None;
            g.column_slot_order.clear();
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
        if !self.can_receive_orders(faction, group_id) {
            return false;
        }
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
                g.in_column_march = false;
                g.mounting_for_column = false;
                g.mount_wait_timer = 0.0;
                g.commander_formation_mult = 1.0;
                g.column_heading = None;
                g.column_slot_order.clear();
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
            g.in_column_march = false;
            g.mounting_for_column = false;
            g.mount_wait_timer = 0.0;
            g.commander_formation_mult = 1.0;
            g.column_heading = None;
            g.column_slot_order.clear();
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
        if !self.can_receive_orders(faction, group_id) {
            return;
        }
        if let Some(g) = self.group_mut(faction, group_id) {
            g.hold_single_orientation = orientation;
            self.bump_layout_for(faction);
        }
    }

    /// Toggles the single-sector Hold orientation (N/S <-> E/W) for battle group `group_id`.
    pub fn toggle_group_hold_orientation(&mut self, faction: Faction, group_id: u32) {
        if !self.can_receive_orders(faction, group_id) {
            return;
        }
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
        if !self.can_receive_orders(faction, group_id) {
            return;
        }
        if let Some(g) = self.group_mut(faction, group_id) {
            g.retreat_single_orientation = orientation;
            self.bump_layout_for(faction);
        }
    }

    /// Toggles the single-sector Retreat orientation (N/S <-> E/W) for battle group `group_id`.
    pub fn toggle_group_retreat_orientation(&mut self, faction: Faction, group_id: u32) {
        if !self.can_receive_orders(faction, group_id) {
            return;
        }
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
        if !self.can_receive_orders(faction, group_id) {
            return;
        }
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
        if !self.can_receive_orders(faction, group_id) {
            return;
        }
        if let Some(g) = self.group_mut(faction, group_id) {
            g.retreat_ew_face_north = face_north;
            self.bump_layout_for(faction);
        }
    }

    /// Flips the enemy-facing normal for a battle group's Hold line.
    pub fn flip_group_hold_facing(&mut self, faction: Faction, group_id: u32) {
        if !self.can_receive_orders(faction, group_id) {
            return;
        }
        if let Some(g) = self.group_mut(faction, group_id) {
            g.hold_flip_facing = !g.hold_flip_facing;
            self.bump_layout_for(faction);
        }
    }

    /// Flips the enemy-facing normal for a battle group's Retreat line.
    pub fn flip_group_retreat_facing(&mut self, faction: Faction, group_id: u32) {
        if !self.can_receive_orders(faction, group_id) {
            return;
        }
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

    /// Like `resolve_group_line`, additionally flexing interior segments around discovered
    /// impassable terrain (cliffs/water) in `nav` strictly inside the group's assigned sectors
    /// while pinning connected endpoints so adjacent lines remain seamlessly joined.
    #[allow(clippy::too_many_arguments)]
    pub fn resolve_group_line_with_nav(
        &self,
        faction: Faction,
        group_id: u32,
        is_retreat: bool,
        enemy_hub_pos: Option<Vec2>,
        default_front_dir: Vec2,
        nav: Option<&NavGrid>,
        cfg: &GameConfig,
    ) -> Option<ResolvedSectorLine> {
        let base = self.resolve_group_line(
            faction,
            group_id,
            is_retreat,
            enemy_hub_pos,
            default_front_dir,
            cfg,
        )?;
        let Some(nav) = nav else {
            return Some(base);
        };
        let cells = self
            .group(faction, group_id)
            .map(|g| {
                if is_retreat {
                    g.retreat_sector_line.as_slice()
                } else {
                    g.hold_sector_line.as_slice()
                }
            })
            .unwrap_or(&[]);
        Some(flex_resolved_line_around_obstacles(&base, cells, nav, cfg))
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

    /// Like `preview_group_line`, additionally flexing the preview line around discovered
    /// impassable terrain in `nav` strictly inside `draft_cells`.
    #[allow(clippy::too_many_arguments)]
    pub fn preview_group_line_with_nav(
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
        nav: Option<&NavGrid>,
        cfg: &GameConfig,
    ) -> Option<ResolvedSectorLine> {
        let base = self.preview_group_line(
            faction,
            group_id,
            is_retreat,
            draft_cells,
            single_orient,
            ew_face_north,
            flip_facing,
            enemy_hub_pos,
            default_front_dir,
            cfg,
        )?;
        let Some(nav) = nav else {
            return Some(base);
        };
        Some(flex_resolved_line_around_obstacles(
            &base,
            draft_cells,
            nav,
            cfg,
        ))
    }

    /// Sets the per-battle-group `MovementStance` (`Hold` or `Retreat`) and bumps `layout_version`.
    pub fn set_group_stance(&mut self, faction: Faction, group_id: u32, stance: MovementStance) {
        if !self.can_receive_orders(faction, group_id) {
            return;
        }
        let mut changed = false;
        if let Some(g) = self.group_mut(faction, group_id)
            && g.stance != stance
        {
            g.stance = stance;
            g.in_column_march = false;
            g.mounting_for_column = false;
            g.mount_wait_timer = 0.0;
            g.commander_formation_mult = 1.0;
            g.column_heading = None;
            g.column_slot_order.clear();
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
        self.build_faction_hold_front_with_nav(faction, enemy_hub_pos, default_front_dir, None, cfg)
    }

    /// Like `build_faction_hold_front`, flexing each battle group's Hold line around discovered
    /// impassable terrain in `nav` strictly inside its assigned sectors.
    pub fn build_faction_hold_front_with_nav(
        &self,
        faction: Faction,
        enemy_hub_pos: Option<Vec2>,
        default_front_dir: Vec2,
        nav: Option<&NavGrid>,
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
                let base =
                    resolve_line_in_faction(&lines, l.id, enemy_hub_pos, default_front_dir, cfg)?;
                Some(if let Some(ng) = nav {
                    flex_resolved_line_around_obstacles(&base, l.cells, ng, cfg)
                } else {
                    base
                })
            })
            .collect();
        FactionHoldFront::from_resolved_lines(&resolved, default_front_dir)
    }

    /// Deterministic hash representing the faction-wide Hold front for nav path cache invalidation.
    pub fn faction_hold_constraint_hash(&self, faction: Faction) -> u64 {
        self.faction_hold_constraint_hash_with_terrain(faction, 0)
    }

    /// Like `faction_hold_constraint_hash`, additionally mixing in `terrain_sig` (e.g. discovered
    /// impassable terrain count) so Hold-front nav masks refresh when newly revealed cliffs or
    /// water flex a Hold line.
    pub fn faction_hold_constraint_hash_with_terrain(
        &self,
        faction: Faction,
        terrain_sig: u64,
    ) -> u64 {
        let has_active_hold = self.groups(faction).iter().any(|g| {
            !g.hold_sector_line.is_empty()
                && matches!(g.stance, MovementStance::Hold | MovementStance::Retreat)
        });
        if !has_active_hold {
            return 0;
        }
        let fac_ver = self.faction_layout_version(faction);
        let h = ((faction as u64).wrapping_add(1) << 56)
            ^ fac_ver.wrapping_mul(0x517C_C1B7_2722_0A95)
            ^ terrain_sig.wrapping_mul(0x9E37_79B9_7F4A_7C15);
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

/// Shared sector-distance threshold check used by BOTH long-distance Battle Group column march
/// and APC ferry pickup requests (sharing `cfg.territory.bg_column_min_sectors`):
/// returns `true` when `from_pos` is strictly farther than `bg_column_min_sectors` sectors
/// (Euclidean sector distance) from `target_cells` (or `fallback_target_pos` if `target_cells` is empty).
pub fn exceeds_column_sector_distance(
    from_pos: Vec2,
    target_cells: &[(usize, usize)],
    fallback_target_pos: Option<Vec2>,
    cfg: &GameConfig,
) -> bool {
    let from_cell = sector_cell_for_pos(from_pos, cfg);
    let min_euclid = if !target_cells.is_empty() {
        let mut best = f32::INFINITY;
        for &(c, r) in target_cells {
            let dc = from_cell.0.abs_diff(c) as f32;
            let dr = from_cell.1.abs_diff(r) as f32;
            best = best.min((dc * dc + dr * dr).sqrt());
        }
        best
    } else if let Some(tp) = fallback_target_pos {
        let tc = sector_cell_for_pos(tp, cfg);
        let dc = from_cell.0.abs_diff(tc.0) as f32;
        let dr = from_cell.1.abs_diff(tc.1) as f32;
        (dc * dc + dr * dr).sqrt()
    } else {
        return false;
    };
    min_euclid > cfg.territory.bg_column_min_sectors as f32 + 0.05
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
        &'static Transform,
        &'static Health,
        Option<&'static mut CombatUnit>,
        (Option<&'static Power>, Option<&'static Fuel>),
        Option<&'static BattleGroupMember>,
        (
            Has<MarkedForDecommission>,
            Has<OverCapDisabled>,
            Has<CarriedBy>,
            Has<EmbarkedIn>,
        ),
    ),
>;

/// Reconciles live active combat unit rosters per battle group, assigns newly created or recovered
/// combat drones (with Commanders filling vacant BGs first or creating new BGs, and Light Combat
/// drones assigned into 8-unit squads), tracks slowest-member group speed, and locks/unlocks
/// movement orders on Commander loss/replacement.
pub fn sync_battle_groups(
    mut commands: Commands,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    mut bg_state: ResMut<BattleGroupsState>,
    mut combat_q: BattleGroupSyncQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimBattleGroups));
    let num_squads = cfg.battle_groups.light_squad_count();
    let squad_size = cfg.battle_groups.light_squad_size.max(1);
    {
        let bg = &mut *bg_state;
        for g in bg.blue_groups.iter_mut().chain(bg.red_groups.iter_mut()) {
            g.commander_count = 0;
            g.light_count = 0;
            g.ifv_count = 0;
            g.heavy_count = 0;
            g.artillery_count = 0;
            g.squad_counts.clear();
            g.squad_counts.resize(num_squads, 0);
            g.commander_entity = None;
            g.commander_pos = None;
            g.group_move_speed = f32::INFINITY;
            g.commander_cohesion_mult = 1.0;
        }
    }

    let mut non_cmdr_centroids: std::collections::HashMap<(Faction, u32), (Vec2, usize)> =
        std::collections::HashMap::new();
    let mut joined_member_positions: std::collections::HashMap<(Faction, u32), Vec<Vec2>> =
        std::collections::HashMap::new();
    let mut unassigned: Vec<(Entity, Faction, DroneKind, Vec2, f32)> = Vec::new();
    let mut lights_needing_squad: Vec<(Entity, Faction, u32)> = Vec::new();
    for (
        e,
        faction,
        drone,
        tf,
        health,
        mut combat_opt,
        (power, fuel),
        member_opt,
        (marked_decomm, over_cap, carried, embarked),
    ) in combat_q.iter_mut()
    {
        if !drone.kind.is_combat() {
            continue;
        }
        let pos = tf.translation.truncate();
        let own_speed = drone.kind.stats(&cfg).speed * health.mobility_multiplier(&cfg.health);
        // Embarked Light Combat drones (riding inside an IFV or APC) stay in their Battle Group
        // and squad while healthy; only genuinely incapacitated units drop out of the BG.
        let disabled_for_bg = if embarked {
            health.is_destroyed()
                || health.is_disabled(&cfg.health)
                || marked_decomm
                || over_cap
                || carried
        } else {
            is_combat_drone_disabled_for_bg(
                health,
                power,
                fuel,
                marked_decomm,
                over_cap,
                carried,
                &cfg,
            )
        };
        if disabled_for_bg {
            if member_opt.is_some() {
                commands.entity(e).try_remove::<BattleGroupMember>();
            }
            if let Some(ref mut c) = combat_opt {
                c.joined_bg_formation = false;
                c.squad_id = None;
                c.awaiting_apc_pickup = false;
            }
            continue;
        }
        if let Some(member) = member_opt {
            if let Some(g) = bg_state.group_mut(*faction, member.group_id) {
                let is_joined = combat_opt.as_ref().is_some_and(|c| c.joined_bg_formation);
                match drone.kind {
                    DroneKind::Commander => {
                        g.commander_count += 1;
                        g.commander_entity = Some(e);
                        g.commander_pos = Some(pos);
                        g.had_commander = true;
                        if !g.awaiting_commander_arrival {
                            g.group_move_speed = g.group_move_speed.min(own_speed);
                        }
                    }
                    DroneKind::LightCombat => {
                        g.light_count += 1;
                        if let Some(ref mut c) = combat_opt {
                            if let Some(sq) = c.squad_id
                                && (sq as usize) < num_squads
                                && g.squad_counts[sq as usize] < squad_size
                            {
                                g.squad_counts[sq as usize] += 1;
                            } else {
                                c.squad_id = None;
                                lights_needing_squad.push((e, *faction, g.id));
                            }
                        }
                        let entry = non_cmdr_centroids
                            .entry((*faction, g.id))
                            .or_insert((Vec2::ZERO, 0));
                        entry.0 += pos;
                        entry.1 += 1;
                        if is_joined && !embarked {
                            joined_member_positions
                                .entry((*faction, g.id))
                                .or_default()
                                .push(pos);
                        }
                        // Embarked LCDs move at their IFV's speed, not on foot!
                        if !embarked && (is_joined || !g.had_commander) {
                            g.group_move_speed = g.group_move_speed.min(own_speed);
                        }
                    }
                    DroneKind::Ifv => {
                        g.ifv_count += 1;
                        let entry = non_cmdr_centroids
                            .entry((*faction, g.id))
                            .or_insert((Vec2::ZERO, 0));
                        entry.0 += pos;
                        entry.1 += 1;
                        if is_joined {
                            joined_member_positions
                                .entry((*faction, g.id))
                                .or_default()
                                .push(pos);
                        }
                        if is_joined || !g.had_commander {
                            g.group_move_speed = g.group_move_speed.min(own_speed);
                        }
                    }
                    DroneKind::HeavyCombat => {
                        g.heavy_count += 1;
                        let entry = non_cmdr_centroids
                            .entry((*faction, g.id))
                            .or_insert((Vec2::ZERO, 0));
                        entry.0 += pos;
                        entry.1 += 1;
                        if is_joined {
                            joined_member_positions
                                .entry((*faction, g.id))
                                .or_default()
                                .push(pos);
                        }
                        if is_joined || !g.had_commander {
                            g.group_move_speed = g.group_move_speed.min(own_speed);
                        }
                    }
                    DroneKind::Artillery => {
                        g.artillery_count += 1;
                        let entry = non_cmdr_centroids
                            .entry((*faction, g.id))
                            .or_insert((Vec2::ZERO, 0));
                        entry.0 += pos;
                        entry.1 += 1;
                        if is_joined {
                            joined_member_positions
                                .entry((*faction, g.id))
                                .or_default()
                                .push(pos);
                        }
                        if is_joined || !g.had_commander {
                            g.group_move_speed = g.group_move_speed.min(own_speed);
                        }
                    }
                    _ => {}
                }
                g.peak_count = g.peak_count.max(g.total_alive());
            } else {
                commands.entity(e).try_remove::<BattleGroupMember>();
                if let Some(ref mut c) = combat_opt {
                    c.joined_bg_formation = false;
                    c.squad_id = None;
                    c.awaiting_apc_pickup = false;
                }
                unassigned.push((e, *faction, drone.kind, pos, own_speed));
            }
        } else {
            if let Some(ref mut c) = combat_opt {
                c.squad_id = None;
                c.awaiting_apc_pickup = false;
            }
            unassigned.push((e, *faction, drone.kind, pos, own_speed));
        }
    }

    // Assign any existing BG Light Combat drones missing a valid squad ID deterministically
    lights_needing_squad.sort_by_key(|&(e, _, _)| e.index());
    for (e, faction, gid) in lights_needing_squad {
        if let Some(g) = bg_state.group_mut(faction, gid) {
            let sq = g.assign_light_squad(&cfg);
            if let Ok((_, _, _, _, _, Some(mut c), _, _, _)) = combat_q.get_mut(e) {
                c.squad_id = Some(sq);
            }
        }
    }

    // Process Commanders first so new Commanders fill vacant BGs or form new BGs on the same tick
    // before unassigned Light/IFV/Heavy/Artillery drones look for open battle group slots.
    unassigned.sort_by_key(|(e, _, kind, _, _)| {
        let prio = match *kind {
            DroneKind::Commander => 0u8,
            DroneKind::LightCombat => 1u8,
            DroneKind::Ifv => 2u8,
            _ => 3u8,
        };
        (prio, e.index())
    });
    for (e, faction, kind, pos, own_speed) in unassigned {
        if let Some(group_id) = bg_state.assign_unit_to_group(faction, kind, &cfg) {
            if kind == DroneKind::Commander
                && let Some(g) = bg_state.group_mut(faction, group_id)
            {
                g.commander_entity = Some(e);
                g.commander_pos = Some(pos);
                if !g.awaiting_commander_arrival {
                    g.group_move_speed = g.group_move_speed.min(own_speed);
                }
            } else if kind != DroneKind::Commander {
                if kind == DroneKind::LightCombat
                    && let Some(g) = bg_state.group_mut(faction, group_id)
                {
                    let sq = g.assign_light_squad(&cfg);
                    if let Ok((_, _, _, _, _, Some(mut c), _, _, _)) = combat_q.get_mut(e) {
                        c.squad_id = Some(sq);
                    }
                }
                let entry = non_cmdr_centroids
                    .entry((faction, group_id))
                    .or_insert((Vec2::ZERO, 0));
                entry.0 += pos;
                entry.1 += 1;
            }
            commands
                .entity(e)
                .try_insert(BattleGroupMember { group_id });
        }
    }

    // Reconcile Commander loss lock and replacement Commander arrival at the group's sector.
    let bg = &mut *bg_state;
    for g in bg.blue_groups.iter_mut().chain(bg.red_groups.iter_mut()) {
        if g.had_commander && g.commander_count == 0 {
            g.command_ready = false;
            g.awaiting_commander_arrival = true;
        } else if g.had_commander && g.commander_count > 0 && g.awaiting_commander_arrival {
            let active_cells: &[(usize, usize)] =
                if g.stance == MovementStance::Retreat && !g.retreat_sector_line.is_empty() {
                    &g.retreat_sector_line
                } else {
                    &g.hold_sector_line
                };
            let non_cmdr_cnt = non_cmdr_centroids
                .get(&(g.faction, g.id))
                .map(|&(_, cnt)| cnt)
                .unwrap_or(0);
            let arrived = if non_cmdr_cnt == 0 {
                // Entire BG was wiped out (no surviving members stranded in the old sector):
                // a newly assigned Commander immediately assumes command of the empty BG slot.
                true
            } else if let Some(cpos) = g.commander_pos {
                if !active_cells.is_empty() {
                    let c_cell = sector_cell_for_pos(cpos, &cfg);
                    active_cells.contains(&c_cell)
                } else if let Some(&(sum, cnt)) = non_cmdr_centroids.get(&(g.faction, g.id)) {
                    cnt == 0 || cpos.distance(sum / cnt as f32) <= 220.0
                } else {
                    true
                }
            } else {
                false
            };
            if arrived {
                g.awaiting_commander_arrival = false;
                g.command_ready = true;
            } else {
                g.command_ready = false;
            }
        } else if g.commander_count > 0 {
            g.command_ready = true;
            // While a Commander is in transit outside its active sector, ease its speed slightly if
            // any joined escort is detouring around an obstacle so the BG stays together as a group.
            if let Some(cpos) = g.commander_pos {
                let active_cells: &[(usize, usize)] =
                    if g.stance == MovementStance::Retreat && !g.retreat_sector_line.is_empty() {
                        &g.retreat_sector_line
                    } else {
                        &g.hold_sector_line
                    };
                let in_transit = !active_cells.is_empty()
                    && !active_cells.contains(&sector_cell_for_pos(cpos, &cfg));
                let cohesion_dist = if g.in_column_march { 520.0 } else { 420.0 };
                if in_transit
                    && let Some(members) = joined_member_positions.get(&(g.faction, g.id))
                    && members.iter().any(|&mp| {
                        let d = mp.distance(cpos);
                        d > cohesion_dist && d < 950.0
                    })
                {
                    g.commander_cohesion_mult = 0.45;
                }
            }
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
