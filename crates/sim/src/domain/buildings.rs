use bevy::prelude::*;
use std::collections::HashSet;

use crate::config::{BuildingStats, GameConfig};
use crate::domain::drones::DroneKind;
use crate::domain::resources::{ResourceKind, ResourceMask};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum BuildingKind {
    Warehouse,
    Smelter,
    Factory,
    PowerPlant,
    RechargeStation,
    RepairStation,
    AmmoDepot,
    ParkingStation,
    RecyclingPlant,
    Trench,
    SupplyCache,
    TransportLine,
}

impl BuildingKind {
    pub const ALL: [BuildingKind; 12] = [
        BuildingKind::Warehouse,
        BuildingKind::Smelter,
        BuildingKind::Factory,
        BuildingKind::PowerPlant,
        BuildingKind::RechargeStation,
        BuildingKind::RepairStation,
        BuildingKind::AmmoDepot,
        BuildingKind::ParkingStation,
        BuildingKind::RecyclingPlant,
        BuildingKind::Trench,
        BuildingKind::SupplyCache,
        BuildingKind::TransportLine,
    ];

    pub fn label(self) -> &'static str {
        match self {
            BuildingKind::Warehouse => "Warehouse",
            BuildingKind::SupplyCache => "Supply Cache",
            BuildingKind::Smelter => "Smelter",
            BuildingKind::Factory => "Factory",
            BuildingKind::PowerPlant => "Power Plant",
            BuildingKind::RechargeStation => "Recharge Station",
            BuildingKind::RepairStation => "Repair Station",
            BuildingKind::AmmoDepot => "Ammo Depot",
            BuildingKind::ParkingStation => "Parking Station",
            BuildingKind::RecyclingPlant => "Recycling Plant",
            BuildingKind::Trench => "Trench",
            BuildingKind::TransportLine => "Transport Line",
        }
    }

    pub fn short_tag(self) -> &'static str {
        match self {
            BuildingKind::Warehouse => "WH",
            BuildingKind::SupplyCache => "SC",
            BuildingKind::Smelter => "SM",
            BuildingKind::Factory => "FA",
            BuildingKind::PowerPlant => "PP",
            BuildingKind::RechargeStation => "RC",
            BuildingKind::RepairStation => "RP",
            BuildingKind::AmmoDepot => "AD",
            BuildingKind::ParkingStation => "PK",
            BuildingKind::RecyclingPlant => "RY",
            BuildingKind::Trench => "TR",
            BuildingKind::TransportLine => "TL",
        }
    }

    pub fn requires_power(self) -> bool {
        !matches!(
            self,
            BuildingKind::Warehouse
                | BuildingKind::SupplyCache
                | BuildingKind::AmmoDepot
                | BuildingKind::ParkingStation
                | BuildingKind::PowerPlant
                | BuildingKind::Trench
        )
    }

    pub fn stats(self, cfg: &GameConfig) -> &BuildingStats {
        match self {
            BuildingKind::Warehouse => &cfg.buildings.warehouse,
            BuildingKind::SupplyCache => &cfg.buildings.supply_cache,
            BuildingKind::Smelter => &cfg.buildings.smelter,
            BuildingKind::RecyclingPlant => &cfg.buildings.recycling_plant,
            BuildingKind::Factory => &cfg.buildings.factory,
            BuildingKind::PowerPlant => &cfg.buildings.power_plant,
            BuildingKind::RechargeStation => &cfg.buildings.recharge_station,
            BuildingKind::RepairStation => &cfg.buildings.repair_station,
            BuildingKind::AmmoDepot => &cfg.buildings.ammo_depot,
            BuildingKind::ParkingStation => &cfg.buildings.parking_station,
            BuildingKind::Trench => &cfg.buildings.trench,
            BuildingKind::TransportLine => &cfg.buildings.transport_line,
        }
    }

    /// World-space half-extents `(half_w, half_h)` matching this building's `(grid_w, grid_h)` grid cells.
    pub fn half_extents(self, cfg: &GameConfig) -> Vec2 {
        let stats = self.stats(cfg);
        let g = cfg.map.build_grid_size.max(8.0);
        Vec2::new(
            stats.grid_w.max(1) as f32 * g * 0.5,
            stats.grid_h.max(1) as f32 * g * 0.5,
        )
    }
}

#[derive(Component, Clone, Copy, Debug)]
pub struct Building {
    pub kind: BuildingKind,
}

#[derive(Component, Clone, Debug)]
pub struct PowerStatus {
    /// 0.0 (no power) .. 1.0 (fully powered). Passive buildings stay 1.0.
    pub efficiency: f32,
}

impl Default for PowerStatus {
    fn default() -> Self {
        Self { efficiency: 1.0 }
    }
}

#[derive(Component, Clone, Debug)]
pub struct ConstructionSite {
    pub kind: BuildingKind,
    pub queue_order: u64,
    pub metal_required: f32,
    pub metal_delivered: f32,
    pub work_done: f32,
    pub work_required: f32,
    pub rotation: f32,
    /// When true, construction is cancelled and Constructors evacuate any delivered metal
    /// before the site despawns.
    pub cancelled: bool,
}

#[derive(Component, Clone, Debug)]
pub struct DemolitionOrder {
    pub progress: f32,
    pub duration: f32,
    /// Salvaged Metal already extracted into Constructor inventories during demolition.
    pub refund_extracted: f32,
}

impl DemolitionOrder {
    pub fn new(duration: f32) -> Self {
        Self {
            progress: 0.0,
            duration,
            refund_extracted: 0.0,
        }
    }
}

/// Manual pause toggle for production structures (Hub, Smelter, Factory).
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct ProductionPaused(pub bool);

/// Logical production sections inside the unified Factory building.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FactorySection {
    WorkerDrones,
    SupportDrones,
    CombatDrones,
    Ammo,
    Metals,
}

impl FactorySection {
    pub fn label(self) -> &'static str {
        match self {
            FactorySection::WorkerDrones => "Worker Drones",
            FactorySection::SupportDrones => "Support Drones",
            FactorySection::CombatDrones => "Combat Drones",
            FactorySection::Ammo => "Ammo",
            FactorySection::Metals => "Metals",
        }
    }
}

/// Recipe selectable inside a unified Factory (divided across Worker, Support, Combat Drones, Ammo, and Metals).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FactoryRecipe {
    Drone(DroneKind),
    Ammo(ResourceKind),
    ArmorPlate,
}

impl FactoryRecipe {
    pub fn section(self) -> FactorySection {
        match self {
            FactoryRecipe::Drone(dk) => {
                if dk.is_worker_class() {
                    FactorySection::WorkerDrones
                } else if dk.is_combat() {
                    FactorySection::CombatDrones
                } else {
                    FactorySection::SupportDrones
                }
            }
            FactoryRecipe::Ammo(_) => FactorySection::Ammo,
            FactoryRecipe::ArmorPlate => FactorySection::Metals,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FactoryRecipe::Drone(dk) => dk.label(),
            FactoryRecipe::Ammo(rk) => rk.label(),
            FactoryRecipe::ArmorPlate => ResourceKind::ArmorPlate.label(),
        }
    }

    pub fn metal_input_needed(self, cfg: &GameConfig) -> f32 {
        match self {
            FactoryRecipe::Drone(dk) => dk.stats(cfg).metal_cost,
            FactoryRecipe::Ammo(_) => cfg.buildings.factory.metal_per_batch,
            FactoryRecipe::ArmorPlate => cfg.buildings.factory.armor_plate_metal_per_batch,
        }
    }

    pub fn armor_plate_input_needed(self, cfg: &GameConfig) -> f32 {
        match self {
            FactoryRecipe::Drone(dk) => dk.stats(cfg).armor_plate_cost,
            FactoryRecipe::Ammo(_) | FactoryRecipe::ArmorPlate => 0.0,
        }
    }

    pub fn battery_pack_input_needed(self, cfg: &GameConfig) -> f32 {
        match self {
            FactoryRecipe::Drone(dk) => dk.stats(cfg).battery_pack_cost,
            FactoryRecipe::Ammo(_) | FactoryRecipe::ArmorPlate => 0.0,
        }
    }

    /// Resource produced into the Factory's inventory by this recipe (`None` for Drones, which spawn in-world).
    pub fn output_resource(self) -> Option<ResourceKind> {
        match self {
            FactoryRecipe::Drone(_) => None,
            FactoryRecipe::Ammo(rk) => Some(rk),
            FactoryRecipe::ArmorPlate => Some(ResourceKind::ArmorPlate),
        }
    }

    /// Bitmask of all resources required as inputs by this recipe.
    pub fn required_inputs(self, cfg: &GameConfig) -> ResourceMask {
        let mut mask = ResourceMask::EMPTY;
        if self.metal_input_needed(cfg) > 0.0 {
            mask.insert(ResourceKind::Metal);
        }
        if self.armor_plate_input_needed(cfg) > 0.0 {
            mask.insert(ResourceKind::ArmorPlate);
        }
        if self.battery_pack_input_needed(cfg) > 0.0 {
            mask.insert(ResourceKind::BatteryPack);
        }
        mask
    }

    /// True if `kind` is consumed as an input by this recipe.
    pub fn requires_input(self, kind: ResourceKind, cfg: &GameConfig) -> bool {
        self.required_inputs(cfg).contains(kind)
    }
}

#[derive(Component, Clone, Debug)]
pub struct FactoryState {
    pub selected: Option<FactoryRecipe>,
    pub active: Option<FactoryRecipe>,
    /// Target recipe currently being retooled toward (used to recalc timer if selection changes mid-retool).
    pub switching_to: Option<FactoryRecipe>,
    pub switch_timer: f32,
    pub progress: f32,
}

impl FactoryState {
    pub fn switch_downtime_for(
        from: Option<FactoryRecipe>,
        to: Option<FactoryRecipe>,
        stats: &BuildingStats,
    ) -> f32 {
        if from == to || to.is_none() {
            return 0.0;
        }
        match (from, to) {
            (Some(a), Some(b)) if a.section() != b.section() => stats.section_switch_downtime,
            _ => stats.switch_downtime,
        }
    }

    /// The recipe this Factory is currently set to produce (`None` when Idle).
    pub fn effective_recipe(&self) -> Option<FactoryRecipe> {
        self.selected
    }
}

impl Default for FactoryState {
    fn default() -> Self {
        Self {
            selected: Some(FactoryRecipe::Drone(DroneKind::LightCombat)),
            active: Some(FactoryRecipe::Drone(DroneKind::LightCombat)),
            switching_to: None,
            switch_timer: 0.0,
            progress: 0.0,
        }
    }
}

#[derive(Component, Clone, Debug)]
pub struct SmelterState {
    pub progress: f32,
}

#[derive(Component, Clone, Debug)]
pub struct RecyclingPlantState {
    pub progress: f32,
}

#[derive(Component, Clone, Debug, Default)]
pub struct ParkingStationState {
    pub allowed: Option<HashSet<DroneKind>>,
    pub parked: Vec<Entity>,
}

impl ParkingStationState {
    pub fn accepts(&self, kind: DroneKind) -> bool {
        match &self.allowed {
            None => true,
            Some(set) => set.contains(&kind),
        }
    }

    pub fn toggle_allowed(&mut self, kind: DroneKind) {
        let set = self
            .allowed
            .get_or_insert_with(|| DroneKind::WORKER_TYPES.iter().copied().collect());
        if set.contains(&kind) {
            set.remove(&kind);
        } else {
            set.insert(kind);
        }
    }
}

#[derive(Component, Clone, Debug, Default)]
pub struct TrenchState {
    pub occupants: Vec<Entity>,
}

/// Identifies a single 1x1 tile belonging to a continuous Transport Line (`line_id`).
/// Present on both queued `ConstructionSite`s and completed `BuildingKind::TransportLine` tiles.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportLineTile {
    pub line_id: u64,
    pub order: usize,
    pub cell: (i32, i32),
}

/// Deterministic counter assigning unique IDs (`>= 1`) to each queued Transport Line.
#[derive(Resource, Default)]
pub struct TransportLineCounter {
    pub next_id: u64,
}

impl TransportLineCounter {
    pub fn next_line_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }
}
