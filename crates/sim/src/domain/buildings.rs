use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

use crate::config::{BuildingStats, GameConfig};
use crate::domain::drones::{DroneCategory, DroneKind};
use crate::domain::faction::Faction;
use crate::domain::fluids::FluidKind;
use crate::domain::resources::{ResourceKind, ResourceMask};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum BuildingKind {
    Warehouse,
    Smelter,
    Factory,
    PowerPlant,
    WaterPump,
    Pipe,
    PowerPole,
    RepairStation,
    AmmoDepot,
    ParkingStation,
    RecyclingPlant,
    Trench,
    SupplyCache,
    TransportLine,
    Pumpjack,
    StorageTank,
    OilRefinery,
    ChemicalPlant,
    FuelingStation,
    LaunchStation,
    DroneCenter,
    Road,
}

impl BuildingKind {
    pub const ALL: [BuildingKind; 22] = [
        BuildingKind::Warehouse,
        BuildingKind::Smelter,
        BuildingKind::Factory,
        BuildingKind::PowerPlant,
        BuildingKind::RepairStation,
        BuildingKind::AmmoDepot,
        BuildingKind::ParkingStation,
        BuildingKind::RecyclingPlant,
        BuildingKind::Trench,
        BuildingKind::SupplyCache,
        BuildingKind::TransportLine,
        BuildingKind::WaterPump,
        BuildingKind::Pipe,
        BuildingKind::PowerPole,
        BuildingKind::Pumpjack,
        BuildingKind::StorageTank,
        BuildingKind::OilRefinery,
        BuildingKind::ChemicalPlant,
        BuildingKind::FuelingStation,
        BuildingKind::LaunchStation,
        BuildingKind::DroneCenter,
        BuildingKind::Road,
    ];

    pub fn label(self) -> &'static str {
        match self {
            BuildingKind::Warehouse => "Warehouse",
            BuildingKind::SupplyCache => "Supply Cache",
            BuildingKind::Smelter => "Smelter",
            BuildingKind::Factory => "Factory",
            BuildingKind::PowerPlant => "Power Plant",
            BuildingKind::WaterPump => "Water Pump",
            BuildingKind::Pipe => "Pipe",
            BuildingKind::PowerPole => "Power Line",
            BuildingKind::RepairStation => "Repair Station",
            BuildingKind::AmmoDepot => "Ammo Depot",
            BuildingKind::ParkingStation => "Parking Station",
            BuildingKind::RecyclingPlant => "Recycling Plant",
            BuildingKind::Trench => "Trench",
            BuildingKind::TransportLine => "Transport Line",
            BuildingKind::Pumpjack => "Pumpjack",
            BuildingKind::StorageTank => "Storage Tank",
            BuildingKind::OilRefinery => "Oil Refinery",
            BuildingKind::ChemicalPlant => "Chemical Plant",
            BuildingKind::FuelingStation => "Fueling Station",
            BuildingKind::LaunchStation => "Launch Station",
            BuildingKind::DroneCenter => "Drone Center",
            BuildingKind::Road => "Road",
        }
    }

    pub fn short_tag(self) -> &'static str {
        match self {
            BuildingKind::Warehouse => "WH",
            BuildingKind::SupplyCache => "SC",
            BuildingKind::Smelter => "SM",
            BuildingKind::Factory => "FA",
            BuildingKind::PowerPlant => "PP",
            BuildingKind::WaterPump => "WP",
            BuildingKind::Pipe => "PI",
            BuildingKind::PowerPole => "PL",
            BuildingKind::RepairStation => "RP",
            BuildingKind::AmmoDepot => "AD",
            BuildingKind::ParkingStation => "PK",
            BuildingKind::RecyclingPlant => "RY",
            BuildingKind::Trench => "TR",
            BuildingKind::TransportLine => "TL",
            BuildingKind::Pumpjack => "PJ",
            BuildingKind::StorageTank => "ST",
            BuildingKind::OilRefinery => "OR",
            BuildingKind::ChemicalPlant => "CP",
            BuildingKind::FuelingStation => "FS",
            BuildingKind::LaunchStation => "LS",
            BuildingKind::DroneCenter => "DC",
            BuildingKind::Road => "RD",
        }
    }

    /// Returns `true` if this structure has health and can be targeted/damaged/repaired.
    #[inline]
    pub fn has_health(self) -> bool {
        !matches!(self, BuildingKind::Road)
    }

    pub fn requires_power(self) -> bool {
        !matches!(
            self,
            BuildingKind::Warehouse
                | BuildingKind::SupplyCache
                | BuildingKind::AmmoDepot
                | BuildingKind::ParkingStation
                | BuildingKind::PowerPlant
                | BuildingKind::WaterPump
                | BuildingKind::Pipe
                | BuildingKind::PowerPole
                | BuildingKind::RecyclingPlant
                | BuildingKind::Trench
                | BuildingKind::StorageTank
                | BuildingKind::FuelingStation
                | BuildingKind::LaunchStation
                | BuildingKind::Road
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
            BuildingKind::WaterPump => &cfg.buildings.water_pump,
            BuildingKind::Pipe => &cfg.buildings.pipe,
            BuildingKind::PowerPole => &cfg.buildings.power_pole,
            BuildingKind::RepairStation => &cfg.buildings.repair_station,
            BuildingKind::AmmoDepot => &cfg.buildings.ammo_depot,
            BuildingKind::ParkingStation => &cfg.buildings.parking_station,
            BuildingKind::Trench => &cfg.buildings.trench,
            BuildingKind::TransportLine => &cfg.buildings.transport_line,
            BuildingKind::Pumpjack => &cfg.buildings.pumpjack,
            BuildingKind::StorageTank => &cfg.buildings.storage_tank,
            BuildingKind::OilRefinery => &cfg.buildings.oil_refinery,
            BuildingKind::ChemicalPlant => &cfg.buildings.chemical_plant,
            BuildingKind::FuelingStation => &cfg.buildings.fueling_station,
            BuildingKind::LaunchStation => &cfg.buildings.launch_station,
            BuildingKind::DroneCenter => &cfg.buildings.drone_center,
            BuildingKind::Road => &cfg.buildings.road,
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

    /// True if this building/turret kind has the anti-air flag (can target and hit aerial drones).
    pub fn is_anti_air(self, cfg: &GameConfig) -> bool {
        self.stats(cfg).anti_air
    }

    /// Maximum number of Worker/Harvester sorting slots inside a `RecyclingPlant` footprint.
    pub const RECYCLING_MAX_SLOTS: usize = 4;

    /// Returns `(center, half_extents)` of the impassable solid structure section of a `RecyclingPlant`
    /// (the leftmost `2x2` portion of its `6x2` footprint). The middle `2x2` portion consists of
    /// 4 passable sorting-bay tiles and the rightmost `2x2` portion is the decommissioning bay.
    pub fn recycling_solid_box(center: Vec2, cfg: &GameConfig) -> (Vec2, Vec2) {
        let g = cfg.map.build_grid_size.max(8.0);
        let full_half = BuildingKind::RecyclingPlant.half_extents(cfg);
        let solid_half_w = g.min(full_half.x);
        let solid_center = Vec2::new(center.x - full_half.x + solid_half_w, center.y);
        (solid_center, Vec2::new(solid_half_w, full_half.y))
    }

    /// Returns the world-space center of each of the 4 passable 1x1 sorting-bay tiles
    /// inside a `RecyclingPlant` footprint (the middle `2x2` section of its `6x2` footprint).
    pub fn recycling_work_slots(center: Vec2, cfg: &GameConfig) -> [Vec2; 4] {
        let g = cfg.map.build_grid_size.max(8.0);
        let full_half = BuildingKind::RecyclingPlant.half_extents(cfg);
        let bay_left = center.x - full_half.x + 2.0 * g;
        let bay_bottom = center.y - full_half.y;
        [
            Vec2::new(bay_left + 0.5 * g, bay_bottom + 1.5 * g),
            Vec2::new(bay_left + 0.5 * g, bay_bottom + 0.5 * g),
            Vec2::new(bay_left + 1.5 * g, bay_bottom + 1.5 * g),
            Vec2::new(bay_left + 1.5 * g, bay_bottom + 0.5 * g),
        ]
    }

    /// Returns `(center, half_extents)` of the passable `2x2` decommissioning bay inside a
    /// `RecyclingPlant` footprint (the rightmost `2x2` section of its `6x2` footprint).
    pub fn recycling_decommission_bay(center: Vec2, cfg: &GameConfig) -> (Vec2, Vec2) {
        let g = cfg.map.build_grid_size.max(8.0);
        let full_half = BuildingKind::RecyclingPlant.half_extents(cfg);
        let bay_half_w = g.min(full_half.x);
        let bay_center = Vec2::new(center.x + full_half.x - bay_half_w, center.y);
        (bay_center, Vec2::new(bay_half_w, full_half.y))
    }

    /// Number of traversable refueling bays inside a `FuelingStation` footprint.
    pub const FUELING_BAY_COUNT: usize = 4;

    /// Returns `(center, half_extents)` of the impassable solid pump/manifold section of a
    /// `FuelingStation` (the left `2x2` portion of its `4x2` footprint). The right `2x2` portion
    /// consists of 4 traversable 1x1 refueling bays.
    pub fn fueling_solid_box(center: Vec2, cfg: &GameConfig) -> (Vec2, Vec2) {
        let g = cfg.map.build_grid_size.max(8.0);
        let full_half = BuildingKind::FuelingStation.half_extents(cfg);
        let solid_half_w = (full_half.x - g).max(g * 0.5);
        let solid_center = Vec2::new(center.x - full_half.x + solid_half_w, center.y);
        (solid_center, Vec2::new(solid_half_w, full_half.y))
    }

    /// Returns the world-space center of each of the 4 traversable 1x1 refueling bays
    /// inside a `FuelingStation` footprint (the right `2x2` section).
    pub fn fueling_bay_slots(center: Vec2, cfg: &GameConfig) -> [Vec2; 4] {
        let g = cfg.map.build_grid_size.max(8.0);
        let full_half = BuildingKind::FuelingStation.half_extents(cfg);
        let bay_left = center.x + full_half.x - 2.0 * g;
        let bay_bottom = center.y - full_half.y;
        [
            Vec2::new(bay_left + 0.5 * g, bay_bottom + 1.5 * g),
            Vec2::new(bay_left + 0.5 * g, bay_bottom + 0.5 * g),
            Vec2::new(bay_left + 1.5 * g, bay_bottom + 1.5 * g),
            Vec2::new(bay_left + 1.5 * g, bay_bottom + 0.5 * g),
        ]
    }

    /// Number of 1-tile launch/landing pads inside a `LaunchStation` (`4x2` footprint:
    /// leftmost `1x2` impassable structure, rightmost `3x2` passable launch pads).
    pub const LAUNCH_PAD_COUNT: usize = 6;

    /// Returns `(center, half_extents)` of the impassable solid structure section of a
    /// `LaunchStation` (the leftmost `1x2` column of its `4x2` footprint). The rightmost `3x2`
    /// section consists of 6 passable 1x1 launch pads.
    pub fn launch_station_solid_box(center: Vec2, cfg: &GameConfig) -> (Vec2, Vec2) {
        let g = cfg.map.build_grid_size.max(8.0);
        let full_half = BuildingKind::LaunchStation.half_extents(cfg);
        let solid_half_w = (g * 0.5).min(full_half.x);
        let solid_center = Vec2::new(center.x - full_half.x + solid_half_w, center.y);
        (solid_center, Vec2::new(solid_half_w, full_half.y))
    }

    /// Returns the world-space center of each of the 6 1x1 launch pads inside a `LaunchStation`
    /// (the rightmost `3x2` section: top row left-to-right, then bottom row left-to-right).
    pub fn launch_pad_slots(center: Vec2, cfg: &GameConfig) -> [Vec2; 6] {
        let g = cfg.map.build_grid_size.max(8.0);
        let half = BuildingKind::LaunchStation.half_extents(cfg);
        let pad_left = center.x + half.x - 3.0 * g;
        let bottom = center.y - half.y;
        [
            Vec2::new(pad_left + 0.5 * g, bottom + 1.5 * g),
            Vec2::new(pad_left + 1.5 * g, bottom + 1.5 * g),
            Vec2::new(pad_left + 2.5 * g, bottom + 1.5 * g),
            Vec2::new(pad_left + 0.5 * g, bottom + 0.5 * g),
            Vec2::new(pad_left + 1.5 * g, bottom + 0.5 * g),
            Vec2::new(pad_left + 2.5 * g, bottom + 0.5 * g),
        ]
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
    pub copper_wire_required: f32,
    pub copper_wire_delivered: f32,
    pub work_done: f32,
    pub work_required: f32,
    pub rotation: f32,
    /// When true, construction is cancelled and Constructors evacuate any delivered materials
    /// before the site despawns.
    pub cancelled: bool,
}

impl ConstructionSite {
    #[inline]
    pub fn materials_complete(&self) -> bool {
        self.metal_delivered >= self.metal_required - 0.01
            && self.copper_wire_delivered >= self.copper_wire_required - 0.01
    }

    #[inline]
    pub fn total_delivered(&self) -> f32 {
        self.metal_delivered + self.copper_wire_delivered
    }

    #[inline]
    pub fn total_required(&self) -> f32 {
        self.metal_required + self.copper_wire_required
    }
}

#[derive(Component, Clone, Debug)]
pub struct DemolitionOrder {
    pub progress: f32,
    pub duration: f32,
    /// Salvaged Metal already extracted into Constructor inventories during demolition.
    pub refund_extracted: f32,
    /// Salvaged Copper Wire already extracted into Constructor inventories during demolition.
    pub copper_wire_refund_extracted: f32,
}

impl DemolitionOrder {
    pub fn new(duration: f32) -> Self {
        Self {
            progress: 0.0,
            duration,
            refund_extracted: 0.0,
            copper_wire_refund_extracted: 0.0,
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
    AerialDrones,
    Ammo,
    Metals,
    Components,
}

impl FactorySection {
    pub fn label(self) -> &'static str {
        match self {
            FactorySection::WorkerDrones => "Worker Drones",
            FactorySection::SupportDrones => "Support Drones",
            FactorySection::CombatDrones => "Combat Drones",
            FactorySection::AerialDrones => "Aerial Drones",
            FactorySection::Ammo => "Ammo",
            FactorySection::Metals => "Metals",
            FactorySection::Components => "Components",
        }
    }
}

/// Recipe selectable inside a unified Factory (divided across Worker, Support, Combat, Aerial Drones, Ammo, Metals, and Components).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FactoryRecipe {
    Drone(DroneKind),
    Ammo(ResourceKind),
    ArmorPlate,
    BatteryPack,
}

impl FactoryRecipe {
    pub fn section(self) -> FactorySection {
        match self {
            FactoryRecipe::Drone(dk) => {
                if dk.is_worker_class() {
                    FactorySection::WorkerDrones
                } else if dk.is_combat() {
                    FactorySection::CombatDrones
                } else if dk.is_aerial() {
                    FactorySection::AerialDrones
                } else {
                    FactorySection::SupportDrones
                }
            }
            FactoryRecipe::Ammo(_) => FactorySection::Ammo,
            FactoryRecipe::ArmorPlate => FactorySection::Metals,
            FactoryRecipe::BatteryPack => FactorySection::Components,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FactoryRecipe::Drone(dk) => dk.label(),
            FactoryRecipe::Ammo(rk) => rk.label(),
            FactoryRecipe::ArmorPlate => ResourceKind::ArmorPlate.label(),
            FactoryRecipe::BatteryPack => ResourceKind::BatteryPack.label(),
        }
    }

    pub fn metal_input_needed(self, cfg: &GameConfig) -> f32 {
        match self {
            FactoryRecipe::Drone(dk) => dk.stats(cfg).metal_cost,
            FactoryRecipe::Ammo(_) => cfg.buildings.factory.metal_per_batch,
            FactoryRecipe::ArmorPlate => cfg.buildings.factory.armor_plate_metal_per_batch,
            FactoryRecipe::BatteryPack => 0.0,
        }
    }

    pub fn copper_wire_input_needed(self, cfg: &GameConfig) -> f32 {
        match self {
            FactoryRecipe::Drone(dk) => dk.stats(cfg).copper_wire_cost,
            FactoryRecipe::Ammo(_) | FactoryRecipe::ArmorPlate | FactoryRecipe::BatteryPack => 0.0,
        }
    }

    pub fn armor_plate_input_needed(self, cfg: &GameConfig) -> f32 {
        match self {
            FactoryRecipe::Drone(dk) => dk.stats(cfg).armor_plate_cost,
            FactoryRecipe::Ammo(_) | FactoryRecipe::ArmorPlate | FactoryRecipe::BatteryPack => 0.0,
        }
    }

    pub fn battery_pack_input_needed(self, cfg: &GameConfig) -> f32 {
        match self {
            FactoryRecipe::Drone(dk) => dk.stats(cfg).battery_pack_cost,
            FactoryRecipe::Ammo(_) | FactoryRecipe::ArmorPlate | FactoryRecipe::BatteryPack => 0.0,
        }
    }

    pub fn lead_input_needed(self, cfg: &GameConfig) -> f32 {
        match self {
            FactoryRecipe::BatteryPack => cfg.buildings.factory.battery_pack_lead_per_batch,
            FactoryRecipe::Drone(_) | FactoryRecipe::Ammo(_) | FactoryRecipe::ArmorPlate => 0.0,
        }
    }

    pub fn gunpowder_input_needed(self, cfg: &GameConfig) -> f32 {
        match self {
            FactoryRecipe::Ammo(ResourceKind::LightAmmo) => {
                cfg.buildings.factory.light_ammo_gunpowder_per_batch
            }
            FactoryRecipe::Drone(_)
            | FactoryRecipe::Ammo(_)
            | FactoryRecipe::ArmorPlate
            | FactoryRecipe::BatteryPack => 0.0,
        }
    }

    pub fn sulfuric_acid_input_needed(self, cfg: &GameConfig) -> f32 {
        match self {
            FactoryRecipe::BatteryPack => cfg.buildings.factory.battery_pack_acid_per_batch,
            FactoryRecipe::Drone(_) | FactoryRecipe::Ammo(_) | FactoryRecipe::ArmorPlate => 0.0,
        }
    }

    pub fn diesel_input_needed(self, cfg: &GameConfig) -> f32 {
        match self {
            FactoryRecipe::Drone(dk) if dk.uses_diesel() => dk.stats(cfg).diesel_cost,
            FactoryRecipe::Drone(_)
            | FactoryRecipe::Ammo(_)
            | FactoryRecipe::ArmorPlate
            | FactoryRecipe::BatteryPack => 0.0,
        }
    }

    /// The single fluid kind and volume required per batch/unit by this recipe, if any.
    pub fn required_fluid(self, cfg: &GameConfig) -> Option<(FluidKind, f32)> {
        let acid = self.sulfuric_acid_input_needed(cfg);
        if acid > 0.0 {
            return Some((FluidKind::SulfuricAcid, acid));
        }
        let diesel = self.diesel_input_needed(cfg);
        if diesel > 0.0 {
            return Some((FluidKind::Diesel, diesel));
        }
        None
    }

    /// Resource produced into the Factory's inventory by this recipe (`None` for Drones, which spawn in-world).
    pub fn output_resource(self) -> Option<ResourceKind> {
        match self {
            FactoryRecipe::Drone(_) => None,
            FactoryRecipe::Ammo(rk) => Some(rk),
            FactoryRecipe::ArmorPlate => Some(ResourceKind::ArmorPlate),
            FactoryRecipe::BatteryPack => Some(ResourceKind::BatteryPack),
        }
    }

    /// Bitmask of all solid resources required as inputs by this recipe.
    pub fn required_inputs(self, cfg: &GameConfig) -> ResourceMask {
        let mut mask = ResourceMask::EMPTY;
        if self.metal_input_needed(cfg) > 0.0 {
            mask.insert(ResourceKind::Metal);
        }
        if self.copper_wire_input_needed(cfg) > 0.0 {
            mask.insert(ResourceKind::CopperWire);
        }
        if self.armor_plate_input_needed(cfg) > 0.0 {
            mask.insert(ResourceKind::ArmorPlate);
        }
        if self.battery_pack_input_needed(cfg) > 0.0 {
            mask.insert(ResourceKind::BatteryPack);
        }
        if self.lead_input_needed(cfg) > 0.0 {
            mask.insert(ResourceKind::Lead);
        }
        if self.gunpowder_input_needed(cfg) > 0.0 {
            mask.insert(ResourceKind::SingleBaseGunpowder);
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

/// Active unit-dismantling job inside a Recycling Plant's 2x2 decommissioning bay.
/// Renders as a visual-only scrap pile in the bay until `progress >= duration`, then deposits
/// `yield_amounts` into the plant's inventory and frees the bay for the next unit.
#[derive(Clone, Copy, Debug)]
pub struct DecommissionJob {
    pub drone_kind: DroneKind,
    pub was_enemy: bool,
    pub progress: f32,
    pub duration: f32,
    pub yield_amounts: [f32; ResourceKind::COUNT],
}

impl DecommissionJob {
    #[inline]
    pub fn fraction(&self) -> f32 {
        (self.progress / self.duration.max(0.05)).clamp(0.0, 1.0)
    }
}

#[derive(Component, Clone, Debug, Default)]
pub struct RecyclingPlantState {
    pub progress: f32,
    /// Fixed 4-tile sorting-bay slot assignments (each `Some(entity)` is a Worker or Harvester
    /// currently assigned to or occupying that sorting tile).
    pub slots: [Option<Entity>; BuildingKind::RECYCLING_MAX_SLOTS],
    /// Live sorting speed multiplier summed from drones physically occupying their slot this tick.
    pub active_sort_mult: f32,
    /// Number of drones physically occupying their sorting tile this tick.
    pub active_workers: usize,
    /// Active unit being dismantled into resources inside the 2x2 decommissioning bay.
    pub decommission_job: Option<DecommissionJob>,
}

impl RecyclingPlantState {
    #[inline]
    pub fn assigned_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }

    #[inline]
    pub fn slot_of(&self, worker: Entity) -> Option<usize> {
        self.slots.iter().position(|&s| s == Some(worker))
    }

    #[inline]
    pub fn first_free_slot(&self, max_workers: usize) -> Option<usize> {
        let cap = max_workers.min(BuildingKind::RECYCLING_MAX_SLOTS);
        self.slots.iter().take(cap).position(|s| s.is_none())
    }

    #[inline]
    pub fn decommission_busy(&self) -> bool {
        self.decommission_job.is_some()
    }
}

#[derive(Component, Clone, Debug, Default)]
pub struct LaunchStationState {
    /// Six 1-tile pad assignments (each `Some(entity)` is an aerial drone assigned to that pad).
    pub pads: [Option<Entity>; BuildingKind::LAUNCH_PAD_COUNT],
}

impl LaunchStationState {
    #[inline]
    pub fn occupied_count(&self) -> usize {
        self.pads.iter().filter(|p| p.is_some()).count()
    }

    #[inline]
    pub fn pad_of(&self, drone: Entity) -> Option<usize> {
        self.pads.iter().position(|&p| p == Some(drone))
    }

    #[inline]
    pub fn first_free_pad(&self) -> Option<usize> {
        self.pads.iter().position(|p| p.is_none())
    }

    #[inline]
    pub fn release(&mut self, drone: Entity) {
        for slot in &mut self.pads {
            if *slot == Some(drone) {
                *slot = None;
            }
        }
    }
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

/// Shoreline placement & fluid state for a 1x2 `BuildingKind::WaterPump`
/// (attached to both `ConstructionSite` and completed `Building`).
#[derive(Component, Clone, Copy, Debug)]
pub struct WaterPumpState {
    /// Grid cell on dry land (housing & pipe outlet side).
    pub land_cell: (i32, i32),
    /// Grid cell submerged on the lake edge (water intake side).
    pub water_cell: (i32, i32),
    /// ID of the `WaterBody` under `water_cell`.
    pub body_id: u32,
    /// True while `water_cell` still holds active water.
    pub has_water: bool,
    /// Water units/sec pumped during the most recent simulation tick.
    pub last_pumped_rate: f32,
}

impl WaterPumpState {
    pub fn new(land_cell: (i32, i32), water_cell: (i32, i32), body_id: u32) -> Self {
        Self {
            land_cell,
            water_cell,
            body_id,
            has_water: true,
            last_pumped_rate: 0.0,
        }
    }

    /// World-space half-extents of this 1x2 or 2x1 shoreline pump.
    pub fn half_extents(&self, cfg: &GameConfig) -> Vec2 {
        let g = cfg.map.build_grid_size.max(8.0);
        if self.land_cell.0 == self.water_cell.0 {
            Vec2::new(g * 0.5, g)
        } else {
            Vec2::new(g, g * 0.5)
        }
    }

    /// World-space center straddling `land_cell` and `water_cell`.
    pub fn world_center(&self, cfg: &GameConfig) -> Vec2 {
        let g = cfg.map.build_grid_size.max(8.0);
        let lp = Vec2::new(
            (self.land_cell.0 as f32 + 0.5) * g,
            (self.land_cell.1 as f32 + 0.5) * g,
        );
        let wp = Vec2::new(
            (self.water_cell.0 as f32 + 0.5) * g,
            (self.water_cell.1 as f32 + 0.5) * g,
        );
        (lp + wp) * 0.5
    }
}

/// Identifies a 1x1 `BuildingKind::Pipe` grid tile (present on both sites and completed pipes).
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct PipeTile {
    pub cell: (i32, i32),
}

/// Identifies a 1x1 `BuildingKind::Road` grid tile (present on both sites and completed roads).
/// Roads are built in selectable 2x2 or 4x4 chunks and connect seamlessly across adjacent tiles.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoadTile {
    pub cell: (i32, i32),
}

/// Selectable chunk width/height (in build-grid tiles) when drawing roads.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum RoadChunkSize {
    #[default]
    TwoByTwo,
    FourByFour,
}

impl RoadChunkSize {
    #[inline]
    pub fn tiles(self) -> i32 {
        match self {
            Self::TwoByTwo => 2,
            Self::FourByFour => 4,
        }
    }

    #[inline]
    pub fn label(self) -> &'static str {
        match self {
            Self::TwoByTwo => "2x2",
            Self::FourByFour => "4x4",
        }
    }

    #[inline]
    pub fn toggle(self) -> Self {
        match self {
            Self::TwoByTwo => Self::FourByFour,
            Self::FourByFour => Self::TwoByTwo,
        }
    }
}

/// Live fuel, water, brine byproduct, and generation state for a completed `BuildingKind::PowerPlant`.
#[derive(Component, Clone, Copy, Debug)]
pub struct PowerPlantState {
    /// True if connected via completed Pipes (or directly adjacent) to an active wet WaterPump.
    pub water_connected: bool,
    /// True if actively generating power into connected Power Lines this tick.
    pub generating: bool,
    /// Current power output (MW) supplied into connected Power Line grid(s).
    pub current_output: f32,
    /// Water consumed per second during the most recent tick.
    pub water_flow: f32,
    /// Wood fuel consumed per second during the most recent tick.
    pub fuel_flow: f32,
    /// Accumulated Brine byproduct fluid ready to be pumped out via connected Pipes into Storage Tanks.
    pub brine_out: f32,
    /// Maximum internal Brine output buffer capacity.
    pub brine_cap: f32,
    /// Brine byproduct generated per second during the most recent tick.
    pub brine_flow: f32,
    /// True when connected via Brine Pipe or directly adjacent to a Storage Tank accepting Brine.
    pub brine_pipe_connected: bool,
}

impl Default for PowerPlantState {
    fn default() -> Self {
        Self {
            water_connected: false,
            generating: false,
            current_output: 0.0,
            water_flow: 0.0,
            fuel_flow: 0.0,
            brine_out: 0.0,
            brine_cap: 60.0,
            brine_flow: 0.0,
            brine_pipe_connected: false,
        }
    }
}

impl PowerPlantState {
    pub fn take_brine(&mut self, amount: f32) -> f32 {
        let amt = amount.max(0.0);
        let taken = amt.min(self.brine_out.max(0.0));
        if taken > 0.0 {
            self.brine_out = (self.brine_out - taken).max(0.0);
            if self.brine_out <= 0.001 {
                self.brine_out = 0.0;
            }
        }
        taken
    }
}

/// Grid cell and explicit wire links for a `BuildingKind::PowerPole` (both sites and completed poles).
#[derive(Component, Clone, Debug, Default)]
pub struct PowerPoleNode {
    pub cell: (i32, i32),
    /// Explicitly wired neighbor pole cells (bidirectional, within `wire_max_distance`).
    pub linked_cells: Vec<(i32, i32)>,
    /// True if this pole is energized by at least one actively generating Power Plant.
    pub energized: bool,
}

impl PowerPoleNode {
    pub fn new(cell: (i32, i32), linked_cells: Vec<(i32, i32)>) -> Self {
        Self {
            cell,
            linked_cells,
            energized: false,
        }
    }

    pub fn add_link(&mut self, other: (i32, i32)) {
        if other != self.cell && !self.linked_cells.contains(&other) {
            self.linked_cells.push(other);
        }
    }
}

/// Snapshot of pipe cells currently pressurized with fluid (single fluid type per connected network).
#[derive(Resource, Default, Clone, Debug)]
pub struct PipeNetworkState {
    /// Pipe cells carrying any pressurized fluid (retained for compatibility with existing water checks).
    pub pressurized_cells: HashSet<(i32, i32)>,
    /// Fluid type currently occupying each active pipe cell (`None` if dry or conflicted).
    pub cell_fluids: HashMap<(i32, i32), FluidKind>,
    /// Pipe cells belonging to a mixed/conflicted network (two incompatible fluid types connected).
    pub conflicted_cells: HashSet<(i32, i32)>,
}

/// Single visual power wire connecting a Power Plant or Power Pole to another Power Pole.
#[derive(Clone, Copy, Debug)]
pub struct PowerWireSegment {
    pub faction: Faction,
    pub a: Vec2,
    pub b: Vec2,
    pub energized: bool,
}

/// Number of customizable module slots inside each `BuildingKind::DroneCenter`.
pub const DRONE_CENTER_MODULE_COUNT: usize = 4;

/// Lifecycle state of one module slot inside a `BuildingKind::DroneCenter`.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum DroneCenterModuleSlot {
    #[default]
    Empty,
    /// Player selected a drone category; waiting for Metal + Copper Wire to arrive in inventory.
    WaitingResources { category: DroneCategory },
    /// Building is automatically constructing the module on a timer.
    Constructing {
        category: DroneCategory,
        progress: f32,
        duration: f32,
    },
    /// Built and actively adding its drone cap bonus (while Drone Center is powered & operational).
    Active { category: DroneCategory },
    /// Building is automatically demolishing the module; partially refunds Metal + Copper Wire on completion.
    Demolishing {
        category: DroneCategory,
        progress: f32,
        duration: f32,
    },
}

impl DroneCenterModuleSlot {
    pub fn category(self) -> Option<DroneCategory> {
        match self {
            DroneCenterModuleSlot::Empty => None,
            DroneCenterModuleSlot::WaitingResources { category }
            | DroneCenterModuleSlot::Constructing { category, .. }
            | DroneCenterModuleSlot::Active { category }
            | DroneCenterModuleSlot::Demolishing { category, .. } => Some(category),
        }
    }

    pub fn progress_fraction(self) -> f32 {
        match self {
            DroneCenterModuleSlot::Constructing {
                progress, duration, ..
            }
            | DroneCenterModuleSlot::Demolishing {
                progress, duration, ..
            } => (progress / duration.max(0.05)).clamp(0.0, 1.0),
            DroneCenterModuleSlot::Active { .. } => 1.0,
            DroneCenterModuleSlot::Empty | DroneCenterModuleSlot::WaitingResources { .. } => 0.0,
        }
    }
}

/// Runtime state for `BuildingKind::DroneCenter` with 4 independently customizable module slots.
#[derive(Component, Clone, Debug, Default)]
pub struct DroneCenterState {
    pub slots: [DroneCenterModuleSlot; DRONE_CENTER_MODULE_COUNT],
}

impl DroneCenterState {
    /// Number of built (`Active`) modules currently drawing additional power and granting cap bonuses.
    pub fn active_module_count(&self) -> usize {
        self.slots
            .iter()
            .filter(|s| matches!(s, DroneCenterModuleSlot::Active { .. }))
            .count()
    }

    /// Number of module slots waiting for Metal & Copper Wire to start construction.
    pub fn waiting_module_count(&self) -> usize {
        self.slots
            .iter()
            .filter(|s| matches!(s, DroneCenterModuleSlot::WaitingResources { .. }))
            .count()
    }

    /// Total dynamic power draw (MW) for this Drone Center (base + built modules).
    pub fn total_power_draw(&self, cfg: &GameConfig) -> f32 {
        let stats = &cfg.buildings.drone_center;
        stats.power_draw + self.active_module_count() as f32 * stats.module_power_draw
    }

    /// Cap bonus contributed by built modules for `category` (assuming building is powered & operational).
    pub fn active_cap_bonus(&self, category: DroneCategory, cfg: &GameConfig) -> usize {
        let count = self
            .slots
            .iter()
            .filter(
                |s| matches!(s, DroneCenterModuleSlot::Active { category: c } if *c == category),
            )
            .count();
        count * cfg.drone_caps.module_bonus(category)
    }

    /// Total Metal currently required in inventory to start all `WaitingResources` module slots.
    pub fn needed_metal(&self, cfg: &GameConfig) -> f32 {
        self.waiting_module_count() as f32 * cfg.buildings.drone_center.module_metal_cost.max(0.0)
    }

    /// Total Copper Wire currently required in inventory to start all `WaitingResources` module slots.
    pub fn needed_copper_wire(&self, cfg: &GameConfig) -> f32 {
        self.waiting_module_count() as f32
            * cfg.buildings.drone_center.module_copper_wire_cost.max(0.0)
    }

    /// Selects `category` for an empty `slot`, placing it into `WaitingResources`.
    pub fn request_module(&mut self, slot: usize, category: DroneCategory) -> bool {
        if slot >= DRONE_CENTER_MODULE_COUNT {
            return false;
        }
        if matches!(self.slots[slot], DroneCenterModuleSlot::Empty) {
            self.slots[slot] = DroneCenterModuleSlot::WaitingResources { category };
            true
        } else {
            false
        }
    }

    /// Cancels a `WaitingResources` slot immediately (no resources consumed yet).
    pub fn cancel_waiting_module(&mut self, slot: usize) -> bool {
        if slot >= DRONE_CENTER_MODULE_COUNT {
            return false;
        }
        if matches!(
            self.slots[slot],
            DroneCenterModuleSlot::WaitingResources { .. }
        ) {
            self.slots[slot] = DroneCenterModuleSlot::Empty;
            true
        } else {
            false
        }
    }

    /// Starts automatic demolition on an `Active` or `Constructing` module slot.
    pub fn start_demolish_module(&mut self, slot: usize, cfg: &GameConfig) -> bool {
        if slot >= DRONE_CENTER_MODULE_COUNT {
            return false;
        }
        let duration = cfg.buildings.drone_center.module_demolish_time.max(0.1);
        match self.slots[slot] {
            DroneCenterModuleSlot::Active { category }
            | DroneCenterModuleSlot::Constructing { category, .. } => {
                self.slots[slot] = DroneCenterModuleSlot::Demolishing {
                    category,
                    progress: 0.0,
                    duration,
                };
                true
            }
            _ => false,
        }
    }
}

/// Authoritative list of active visual power wire segments (maintained in `SimSet::PowerNetwork`).
#[derive(Resource, Default, Clone, Debug)]
pub struct PowerWireGraph {
    pub segments: Vec<PowerWireSegment>,
    pub version: u64,
}
