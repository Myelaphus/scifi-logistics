use bevy::prelude::*;
use std::collections::{HashMap, HashSet, VecDeque};

use crate::config::{BuildingStats, DroneStats, GameConfig, HealthConfig, WeaponStats};

#[derive(Component, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Faction {
    Blue,
    Red,
}

impl Faction {
    pub fn enemy(self) -> Self {
        match self {
            Faction::Blue => Faction::Red,
            Faction::Red => Faction::Blue,
        }
    }

    pub fn base_color(self) -> Color {
        match self {
            Faction::Blue => Color::srgb(0.18, 0.48, 0.92),
            Faction::Red => Color::srgb(0.88, 0.22, 0.22),
        }
    }

    pub fn accent_color(self) -> Color {
        match self {
            Faction::Blue => Color::srgb(0.45, 0.72, 1.0),
            Faction::Red => Color::srgb(1.0, 0.48, 0.44),
        }
    }

    pub fn dark_color(self) -> Color {
        match self {
            Faction::Blue => Color::srgb(0.10, 0.28, 0.56),
            Faction::Red => Color::srgb(0.54, 0.12, 0.12),
        }
    }

    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Faction::Blue => "BLUE",
            Faction::Red => "RED",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ResourceKind {
    Ore,
    Scrap,
    ScrapMetal,
    Metal,
    ArmorPlate,
    BatteryPack,
    LightAmmo,
    HeavyAmmo,
    LightShell,
    HeavyShell,
    ExplodingShell,
}

impl ResourceKind {
    pub const ALL: [ResourceKind; 11] = [
        ResourceKind::Ore,
        ResourceKind::Scrap,
        ResourceKind::ScrapMetal,
        ResourceKind::Metal,
        ResourceKind::ArmorPlate,
        ResourceKind::BatteryPack,
        ResourceKind::LightAmmo,
        ResourceKind::HeavyAmmo,
        ResourceKind::LightShell,
        ResourceKind::HeavyShell,
        ResourceKind::ExplodingShell,
    ];

    pub const AMMO_TYPES: [ResourceKind; 5] = [
        ResourceKind::LightAmmo,
        ResourceKind::HeavyAmmo,
        ResourceKind::LightShell,
        ResourceKind::HeavyShell,
        ResourceKind::ExplodingShell,
    ];

    pub const ACTIVE_AMMO_TYPES: [ResourceKind; 3] = [
        ResourceKind::LightAmmo,
        ResourceKind::LightShell,
        ResourceKind::ExplodingShell,
    ];

    /// Resources accepted by Supply Caches (all ammo types + battery packs).
    pub const SUPPLY_CACHE_TYPES: [ResourceKind; 6] = [
        ResourceKind::BatteryPack,
        ResourceKind::LightAmmo,
        ResourceKind::HeavyAmmo,
        ResourceKind::LightShell,
        ResourceKind::HeavyShell,
        ResourceKind::ExplodingShell,
    ];

    /// Active supply types carried by Supply Drones (battery packs + active ammo types).
    pub const ACTIVE_SUPPLY_TYPES: [ResourceKind; 4] = [
        ResourceKind::BatteryPack,
        ResourceKind::LightAmmo,
        ResourceKind::LightShell,
        ResourceKind::ExplodingShell,
    ];

    pub fn is_ammo(self) -> bool {
        matches!(
            self,
            ResourceKind::LightAmmo
                | ResourceKind::HeavyAmmo
                | ResourceKind::LightShell
                | ResourceKind::HeavyShell
                | ResourceKind::ExplodingShell
        )
    }

    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            ResourceKind::Ore => "Ore",
            ResourceKind::Scrap => "Scrap",
            ResourceKind::ScrapMetal => "Scrap Metal",
            ResourceKind::Metal => "Metal",
            ResourceKind::ArmorPlate => "Armor Plate",
            ResourceKind::BatteryPack => "Battery Pack",
            ResourceKind::LightAmmo => "Light Ammo",
            ResourceKind::HeavyAmmo => "Heavy Ammo",
            ResourceKind::LightShell => "Light Shell",
            ResourceKind::HeavyShell => "Heavy Shell",
            ResourceKind::ExplodingShell => "Exploding Shell",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum SizeClass {
    Small,
    Medium,
    Large,
    VeryLarge,
}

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
}

impl BuildingKind {
    pub const ALL: [BuildingKind; 11] = [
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
    ];

    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            BuildingKind::Warehouse => "Warehouse",
            BuildingKind::SupplyCache => "Supply Cache",
            BuildingKind::Smelter => "Smelter",
            BuildingKind::Factory => "Factory",
            BuildingKind::PowerPlant => "Power Plant",
            BuildingKind::RechargeStation => "Recharge Stn",
            BuildingKind::RepairStation => "Repair Stn",
            BuildingKind::AmmoDepot => "Ammo Depot",
            BuildingKind::ParkingStation => "Parking Stn",
            BuildingKind::RecyclingPlant => "Recycling Plant",
            BuildingKind::Trench => "Trench",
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

    pub fn stats<'a>(self, cfg: &'a GameConfig) -> &'a BuildingStats {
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

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum DroneKind {
    Hub,
    Constructor,
    Harvester,
    Miner,
    Transport,
    Recharge,
    Repair,
    Supply,
    Hauler,
    LightCombat,
    HeavyCombat,
    Artillery,
}

impl DroneKind {
    pub const HUB_BUILDABLE: [DroneKind; 4] = [
        DroneKind::Constructor,
        DroneKind::Harvester,
        DroneKind::Miner,
        DroneKind::Transport,
    ];

    pub const FACTORY_BUILDABLE: [DroneKind; 7] = [
        DroneKind::Recharge,
        DroneKind::Repair,
        DroneKind::Supply,
        DroneKind::Hauler,
        DroneKind::LightCombat,
        DroneKind::HeavyCombat,
        DroneKind::Artillery,
    ];

    pub const WORKER_TYPES: [DroneKind; 8] = [
        DroneKind::Constructor,
        DroneKind::Harvester,
        DroneKind::Miner,
        DroneKind::Transport,
        DroneKind::Recharge,
        DroneKind::Repair,
        DroneKind::Supply,
        DroneKind::Hauler,
    ];

    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            DroneKind::Hub => "Hub Drone",
            DroneKind::Constructor => "Constructor",
            DroneKind::Harvester => "Harvester",
            DroneKind::Miner => "Miner",
            DroneKind::Transport => "Transport",
            DroneKind::Recharge => "Recharge Drone",
            DroneKind::Repair => "Repair Drone",
            DroneKind::Supply => "Supply Drone",
            DroneKind::Hauler => "Hauler",
            DroneKind::LightCombat => "Light Combat",
            DroneKind::HeavyCombat => "Heavy Combat",
            DroneKind::Artillery => "Artillery",
        }
    }

    pub fn size_class(self) -> SizeClass {
        match self {
            DroneKind::Constructor
            | DroneKind::Harvester
            | DroneKind::Miner
            | DroneKind::Transport
            | DroneKind::LightCombat => SizeClass::Small,
            DroneKind::HeavyCombat | DroneKind::Artillery => SizeClass::Medium,
            DroneKind::Recharge | DroneKind::Repair | DroneKind::Supply | DroneKind::Hauler => {
                SizeClass::Large
            }
            DroneKind::Hub => SizeClass::VeryLarge,
        }
    }

    /// True if this drone regains power by consuming Battery Packs instead of electric recharging.
    pub fn uses_battery_packs(self) -> bool {
        self == DroneKind::LightCombat
    }

    pub fn is_combat(self) -> bool {
        matches!(
            self,
            DroneKind::LightCombat | DroneKind::HeavyCombat | DroneKind::Artillery
        )
    }

    #[allow(dead_code)]
    pub fn is_worker(self) -> bool {
        !self.is_combat() && self != DroneKind::Hub
    }

    pub fn ammo_kind(self) -> Option<ResourceKind> {
        match self {
            DroneKind::LightCombat => Some(ResourceKind::LightAmmo),
            DroneKind::HeavyCombat => Some(ResourceKind::LightShell),
            DroneKind::Artillery => Some(ResourceKind::ExplodingShell),
            _ => None,
        }
    }

    pub fn weapon_stats<'a>(self, cfg: &'a GameConfig) -> Option<&'a WeaponStats> {
        match self {
            DroneKind::LightCombat => Some(&cfg.weapons.light_gun),
            DroneKind::HeavyCombat => Some(&cfg.weapons.light_cannon),
            DroneKind::Artillery => Some(&cfg.weapons.heavy_cannon),
            _ => None,
        }
    }

    pub fn stats<'a>(self, cfg: &'a GameConfig) -> &'a DroneStats {
        match self {
            DroneKind::Hub => &cfg.drones.hub,
            DroneKind::Constructor => &cfg.drones.constructor,
            DroneKind::Harvester => &cfg.drones.harvester,
            DroneKind::Miner => &cfg.drones.miner,
            DroneKind::Transport => &cfg.drones.transport,
            DroneKind::Recharge => &cfg.drones.recharge,
            DroneKind::Repair => &cfg.drones.repair,
            DroneKind::Supply => &cfg.drones.supply,
            DroneKind::Hauler => &cfg.drones.hauler,
            DroneKind::LightCombat => &cfg.drones.light_combat,
            DroneKind::HeavyCombat => &cfg.drones.heavy_combat,
            DroneKind::Artillery => &cfg.drones.artillery,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DamageTier {
    Nominal,
    Minor,
    Moderate,
    Heavy,
    Catastrophic,
}

impl DamageTier {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            DamageTier::Nominal => "Nominal",
            DamageTier::Minor => "Minor Dmg",
            DamageTier::Moderate => "Moderate Dmg",
            DamageTier::Heavy => "DISABLED",
            DamageTier::Catastrophic => "Destroyed",
        }
    }
}

#[derive(Component, Clone, Debug)]
pub struct Health {
    pub current: f32,
    pub max: f32,
}

impl Health {
    pub fn new(max: f32) -> Self {
        Self { current: max, max }
    }

    pub fn fraction(&self) -> f32 {
        if self.max <= 0.0 {
            0.0
        } else {
            (self.current / self.max).clamp(0.0, 1.0)
        }
    }

    pub fn tier(&self, cfg: &HealthConfig) -> DamageTier {
        let f = self.fraction();
        if self.current <= 0.0 {
            DamageTier::Catastrophic
        } else if f <= cfg.heavy_threshold {
            DamageTier::Heavy
        } else if f <= cfg.moderate_threshold {
            DamageTier::Moderate
        } else if f <= cfg.minor_threshold {
            DamageTier::Minor
        } else {
            DamageTier::Nominal
        }
    }

    pub fn combat_multiplier(&self, cfg: &HealthConfig) -> f32 {
        match self.tier(cfg) {
            DamageTier::Nominal => 1.0,
            DamageTier::Minor => cfg.minor_combat_mult,
            DamageTier::Moderate => cfg.moderate_combat_mult,
            DamageTier::Heavy | DamageTier::Catastrophic => 0.0,
        }
    }

    pub fn mobility_multiplier(&self, cfg: &HealthConfig) -> f32 {
        match self.tier(cfg) {
            DamageTier::Nominal => 1.0,
            DamageTier::Minor => cfg.minor_mobility_mult,
            DamageTier::Moderate => cfg.moderate_mobility_mult,
            DamageTier::Heavy | DamageTier::Catastrophic => 0.0,
        }
    }

    pub fn is_disabled(&self, cfg: &HealthConfig) -> bool {
        self.tier(cfg) == DamageTier::Heavy
    }

    pub fn is_destroyed(&self) -> bool {
        self.current <= 0.0
    }
}

#[derive(Component, Clone, Debug)]
pub struct Power {
    pub current: f32,
    pub max: f32,
}

impl Power {
    pub fn new(max: f32) -> Self {
        Self { current: max, max }
    }

    pub fn fraction(&self) -> f32 {
        if self.max <= 0.0 {
            0.0
        } else {
            (self.current / self.max).clamp(0.0, 1.0)
        }
    }

    pub fn is_offline(&self) -> bool {
        self.current <= 0.01
    }
}

/// Clamps negative values, `-0.0`, and NaN/inf to positive `0.0`.
#[inline]
pub fn sanitize_non_neg(v: f32) -> f32 {
    if !v.is_finite() || v <= 0.0 {
        0.0
    } else {
        v
    }
}

#[derive(Component, Clone, Debug)]
pub struct Inventory {
    pub capacity: f32,
    pub items: HashMap<ResourceKind, f32>,
    /// If Some, only resources in this set are accepted.
    pub allowed: Option<HashSet<ResourceKind>>,
    /// For resource-producing buildings: input resource kinds sharing `input_cap` and separate `output_cap`.
    pub input_kinds: Vec<ResourceKind>,
    pub input_cap: Option<f32>,
    pub output_cap: Option<f32>,
}

impl Inventory {
    pub fn new(capacity: f32) -> Self {
        Self {
            capacity: sanitize_non_neg(capacity),
            items: HashMap::new(),
            allowed: None,
            input_kinds: Vec::new(),
            input_cap: None,
            output_cap: None,
        }
    }

    pub fn new_producer(input_kind: ResourceKind, input_cap: f32, output_cap: f32) -> Self {
        Self::new_multi_input_producer(&[input_kind], input_cap, output_cap)
    }

    pub fn new_multi_input_producer(
        input_kinds: &[ResourceKind],
        input_cap: f32,
        output_cap: f32,
    ) -> Self {
        let ic = sanitize_non_neg(input_cap);
        let oc = sanitize_non_neg(output_cap);
        Self {
            capacity: ic + oc,
            items: HashMap::new(),
            allowed: None,
            input_kinds: input_kinds.to_vec(),
            input_cap: Some(ic),
            output_cap: Some(oc),
        }
    }

    pub fn is_input_kind(&self, kind: ResourceKind) -> bool {
        self.input_kinds.contains(&kind)
    }

    pub fn total(&self) -> f32 {
        // Use fold(0.0, ...) instead of Iterator::sum() which starts at -0.0_f32 in Rust stdlib!
        let sum = self
            .items
            .values()
            .copied()
            .filter(|v| *v > 0.0)
            .fold(0.0_f32, |acc, v| acc + v);
        sanitize_non_neg(sum)
    }

    pub fn free_space(&self) -> f32 {
        sanitize_non_neg(self.capacity - self.total())
    }

    pub fn amount(&self, kind: ResourceKind) -> f32 {
        sanitize_non_neg(self.items.get(&kind).copied().unwrap_or(0.0))
    }

    pub fn input_used(&self) -> f32 {
        if self.input_cap.is_some() {
            let sum = self
                .input_kinds
                .iter()
                .map(|k| self.amount(*k))
                .fold(0.0_f32, |acc, v| acc + v);
            sanitize_non_neg(sum)
        } else {
            self.total()
        }
    }

    pub fn output_used(&self) -> f32 {
        if self.input_cap.is_some() {
            let sum = self
                .items
                .iter()
                .filter(|(k, v)| !self.input_kinds.contains(k) && **v > 0.0)
                .fold(0.0_f32, |acc, (_, v)| acc + *v);
            sanitize_non_neg(sum)
        } else {
            0.0
        }
    }

    pub fn free_space_for(&self, kind: ResourceKind) -> f32 {
        if let Some(icap) = self.input_cap {
            if self.input_kinds.contains(&kind) {
                sanitize_non_neg(icap - self.input_used())
            } else {
                let ocap = self.output_cap.unwrap_or(self.capacity);
                sanitize_non_neg(ocap - self.output_used())
            }
        } else {
            self.free_space()
        }
    }

    pub fn accepts(&self, kind: ResourceKind) -> bool {
        match &self.allowed {
            None => true,
            Some(set) => set.contains(&kind),
        }
    }

    pub fn add(&mut self, kind: ResourceKind, amount: f32) -> f32 {
        let amt = sanitize_non_neg(amount);
        if amt <= 0.0 || !self.accepts(kind) {
            return 0.0;
        }
        let added = sanitize_non_neg(amt.min(self.free_space_for(kind)));
        if added > 0.0 {
            let entry = self.items.entry(kind).or_insert(0.0);
            *entry = sanitize_non_neg(*entry + added);
        }
        added
    }

    /// Force add ignoring whitelist (e.g., building outputs or starting resources),
    /// still respecting input/output/total capacity limits.
    pub fn add_unfiltered(&mut self, kind: ResourceKind, amount: f32) -> f32 {
        let amt = sanitize_non_neg(amount);
        if amt <= 0.0 {
            return 0.0;
        }
        let added = sanitize_non_neg(amt.min(self.free_space_for(kind)));
        if added > 0.0 {
            let entry = self.items.entry(kind).or_insert(0.0);
            *entry = sanitize_non_neg(*entry + added);
        }
        added
    }

    pub fn take(&mut self, kind: ResourceKind, amount: f32) -> f32 {
        let amt = sanitize_non_neg(amount);
        if amt <= 0.0 {
            return 0.0;
        }
        let avail = self.amount(kind);
        let taken = sanitize_non_neg(amt.min(avail));
        if taken > 0.0 {
            let entry = self.items.entry(kind).or_insert(0.0);
            *entry = sanitize_non_neg(*entry - taken);
            if *entry <= 0.001 {
                self.items.remove(&kind);
            }
        }
        taken
    }

    pub fn toggle_filter(&mut self, kind: ResourceKind, universe: &[ResourceKind]) {
        let set = self
            .allowed
            .get_or_insert_with(|| universe.iter().copied().collect());
        if set.contains(&kind) {
            set.remove(&kind);
        } else {
            set.insert(kind);
        }
    }
}

#[derive(Component, Clone, Copy, Debug)]
pub struct VisionRadius(pub f32);

#[derive(Component, Clone, Copy, Debug)]
pub struct BodyRadius(pub f32);

/// Axis-aligned rectangular footprint half-extents `(half_w, half_h)` for grid-aligned buildings.
#[derive(Component, Clone, Copy, Debug)]
pub struct BodyHalfExtents(pub Vec2);

/// Exact signed distance from `point` to an axis-aligned box centered at `center` with `half` extents.
/// Negative when inside the box, zero on the boundary, positive outside.
#[inline]
pub fn box_signed_distance(point: Vec2, center: Vec2, half: Vec2) -> f32 {
    let q = (point - center).abs() - half;
    q.max(Vec2::ZERO).length() + q.x.max(q.y).min(0.0)
}

#[derive(Component, Clone, Debug)]
pub struct OreDeposit {
    pub remaining: f32,
    pub max_ore: f32,
}

#[derive(Component, Clone, Debug)]
pub struct ScrapHeap {
    pub remaining: f32,
    pub max_scrap: f32,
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
}

#[derive(Component, Clone, Debug)]
pub struct DemolitionOrder {
    pub progress: f32,
    pub duration: f32,
}

/// Manual pause toggle for production structures (Hub, Smelter, Factory).
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct ProductionPaused(pub bool);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TransportFocus {
    Input,
    Output,
    Both,
}

impl TransportFocus {
    pub fn label(self) -> &'static str {
        match self {
            TransportFocus::Input => "Input",
            TransportFocus::Output => "Output",
            TransportFocus::Both => "Both",
        }
    }

    pub fn includes_input(self) -> bool {
        matches!(self, TransportFocus::Input | TransportFocus::Both)
    }

    pub fn includes_output(self) -> bool {
        matches!(self, TransportFocus::Output | TransportFocus::Both)
    }
}

/// Optional manual assignment pinning a Transport Drone exclusively to one building.
#[derive(Component, Clone, Copy, Debug)]
pub struct TransportAssignment {
    pub building: Entity,
    pub focus: TransportFocus,
}

/// Optional manual assignment pinning a Miner Drone to a specific OreDeposit.
#[derive(Component, Clone, Copy, Debug)]
pub struct MinerAssignment {
    pub ore_deposit: Entity,
}

/// Logical production sections inside the unified Factory building.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FactorySection {
    Drones,
    Ammo,
    Metals,
}

impl FactorySection {
    pub fn label(self) -> &'static str {
        match self {
            FactorySection::Drones => "Drones",
            FactorySection::Ammo => "Ammo",
            FactorySection::Metals => "Metals",
        }
    }
}

/// Recipe selectable inside a unified Factory (divided across Drones, Ammo, and Metals sections).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FactoryRecipe {
    Drone(DroneKind),
    Ammo(ResourceKind),
    ArmorPlate,
}

impl FactoryRecipe {
    pub fn section(self) -> FactorySection {
        match self {
            FactoryRecipe::Drone(_) => FactorySection::Drones,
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

    pub fn armor_plate_input_needed(self, cfg: &GameConfig) -> f32 {
        match self {
            FactoryRecipe::Drone(dk) => dk.stats(cfg).armor_plate_cost,
            _ => 0.0,
        }
    }

    pub fn battery_pack_input_needed(self, cfg: &GameConfig) -> f32 {
        match self {
            FactoryRecipe::Drone(dk) => dk.stats(cfg).battery_pack_cost,
            _ => 0.0,
        }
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
        stats: &crate::config::BuildingStats,
    ) -> f32 {
        if from == to || to.is_none() {
            return 0.0;
        }
        match (from, to) {
            (Some(a), Some(b)) if a.section() != b.section() => stats.section_switch_downtime,
            _ => stats.switch_downtime,
        }
    }

    /// The recipe this Factory is effectively working toward (selected if any, else active).
    pub fn effective_recipe(&self) -> Option<FactoryRecipe> {
        self.selected.or(self.active)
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

#[derive(Component, Clone, Debug)]
pub struct ParkingStationState {
    pub allowed: Option<HashSet<DroneKind>>,
    pub parked: Vec<Entity>,
}

impl Default for ParkingStationState {
    fn default() -> Self {
        Self {
            allowed: None,
            parked: Vec::new(),
        }
    }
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

#[derive(Component, Clone, Copy, Debug)]
pub struct Drone {
    pub kind: DroneKind,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HubMode {
    Vehicle,
    Building,
}

#[derive(Component, Clone, Debug)]
pub struct HubState {
    pub mode: HubMode,
    pub move_target: Option<Vec2>,
    /// Explicit FIFO build queue; Hub produces nothing unless items are queued from its menu.
    pub build_queue: VecDeque<DroneKind>,
    pub production_progress: f32,
}

impl Default for HubState {
    fn default() -> Self {
        Self {
            mode: HubMode::Vehicle,
            move_target: None,
            build_queue: VecDeque::new(),
            production_progress: 0.0,
        }
    }
}

#[derive(Component, Clone, Debug)]
pub struct WorkerTask {
    pub state: WorkerBehavior,
    pub parked_at: Option<Entity>,
    pub carrying_unit: Option<Entity>,
}

impl Default for WorkerTask {
    fn default() -> Self {
        Self {
            state: WorkerBehavior::Idle,
            parked_at: None,
            carrying_unit: None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum WorkerBehavior {
    Idle,
    MovingToPark(Entity),
    Parked(Entity),
    SeekingRecharge(Entity),
    // Constructor
    FetchingMetalForBuild {
        source: Entity,
        site: Entity,
    },
    BuildingSite(Entity),
    Demolishing(Entity),
    // Miner / Harvester
    Mining(Entity),
    DepositingOre(Entity),
    HarvestingScrap(Entity),
    DepositingScrap(Entity),
    // Transport
    TransportPickup {
        source: Entity,
        dest: Entity,
        resource: ResourceKind,
        amount: f32,
    },
    TransportDeliver {
        dest: Entity,
        resource: ResourceKind,
    },
    // Recharge drone
    RechargingUnit(Entity),
    // Repair drone
    RefillingRepairMetal(Entity),
    RepairingTarget(Entity),
    // Supply drone
    RefillingSupply(Entity),
    ResupplyingUnit(Entity),
    // Hauler drone
    FetchingDisabledUnit(Entity),
    DeliveringDisabledUnit {
        unit: Entity,
        station: Entity,
    },
}

#[derive(Component, Clone, Debug)]
pub struct CombatUnit {
    pub ammo_kind: ResourceKind,
    pub ammo: f32,
    pub max_ammo: f32,
    pub fire_cooldown: f32,
    pub ready_to_deploy: bool,
    pub move_target: Option<Vec2>,
    pub trench: Option<Entity>,
    pub continuous_fire: bool,
    pub artillery_sector_target: Option<Vec2>,
}

impl CombatUnit {
    pub fn new(kind: DroneKind, max_ammo: f32) -> Self {
        Self {
            ammo_kind: kind.ammo_kind().unwrap_or(ResourceKind::LightAmmo),
            ammo: 0.0, // Spawns with 0 ammo per design.txt L95
            max_ammo,
            fire_cooldown: 0.0,
            ready_to_deploy: false,
            move_target: None,
            trench: None,
            continuous_fire: false,
            artillery_sector_target: None,
        }
    }

    pub fn ammo_fraction(&self) -> f32 {
        if self.max_ammo <= 0.0 {
            1.0
        } else {
            (self.ammo / self.max_ammo).clamp(0.0, 1.0)
        }
    }
}

/// Marker placed on a disabled unit while a Hauler is carrying it.
#[derive(Component, Clone, Copy, Debug)]
pub struct CarriedBy(pub Entity);

/// Marker for units/entities that are moving this tick (used for power drain & passing slide).
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct MovementFlag {
    pub moved: bool,
    pub last_moved: bool,
}

#[derive(Component, Clone, Debug)]
pub struct Projectile {
    pub faction: Faction,
    pub velocity: Vec2,
    pub damage: f32,
    pub explosion_radius: f32,
    pub target_pos: Vec2,
    pub remaining_life: f32,
    pub can_hit_structures: bool,
    pub is_indirect: bool,
    pub size: f32,
}

#[derive(Component, Clone, Debug)]
pub struct ExplosionFx {
    pub radius: f32,
    pub timer: f32,
    pub max_time: f32,
}

#[derive(Resource, Default)]
pub struct BuildQueueCounter {
    pub next_order: u64,
}

impl BuildQueueCounter {
    pub fn next(&mut self) -> u64 {
        let id = self.next_order;
        self.next_order += 1;
        id
    }
}

#[derive(Resource, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum MatchOutcome {
    #[default]
    Playing,
    Victory(Faction),
}

#[derive(Resource)]
pub struct SimSpeed {
    pub paused: bool,
    pub multiplier: f32,
}

impl Default for SimSpeed {
    fn default() -> Self {
        Self {
            paused: false,
            multiplier: 1.0,
        }
    }
}

/// Perimeter shape used by a faction's combat drones around its Hub.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum PerimeterFormation {
    #[default]
    Circle,
    /// Half-circle (180 degrees) facing the enemy base.
    Arc,
    /// Shallow deformable front whose unobstructed wings continue advancing and curling
    /// inward around a stalled enemy center (emergent envelopment).
    Envelop,
}

impl PerimeterFormation {
    pub const ALL: [PerimeterFormation; 3] = [
        PerimeterFormation::Circle,
        PerimeterFormation::Arc,
        PerimeterFormation::Envelop,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Circle => "Circle",
            Self::Arc => "Arc (Front)",
            Self::Envelop => "Envelop",
        }
    }
}

/// Resource tracking what the player has selected and whether they are placing a building.
#[derive(Resource, Default)]
pub struct PlayerControl {
    pub selected: Option<Entity>,
    pub placing: Option<BuildingKind>,
    /// Start point (snapped to build grid) while drawing a custom trench line.
    pub trench_start: Option<Vec2>,
    /// If Some(transport_entity), the next left-click on a friendly building assigns that transport.
    pub assigning_transport: Option<Entity>,
    /// If Some(miner_entity), the next left-click on a revealed ore deposit assigns that miner.
    pub assigning_miner: Option<Entity>,
    pub cursor_world: Option<Vec2>,
    pub pointer_over_ui: bool,
}

/// Resource storing reusable mesh/material handles for simple 2D geometry.
#[derive(Resource, Clone)]
pub struct VisualAssets {
    pub circle: Handle<Mesh>,
    pub rect: Handle<Mesh>,
    pub triangle: Handle<Mesh>,
    pub diamond: Handle<Mesh>,
    pub hex: Handle<Mesh>,
    pub trench_rect: Handle<Mesh>,
    pub blue_mat: Handle<ColorMaterial>,
    pub blue_accent_mat: Handle<ColorMaterial>,
    pub blue_dark_mat: Handle<ColorMaterial>,
    pub red_mat: Handle<ColorMaterial>,
    pub red_accent_mat: Handle<ColorMaterial>,
    pub red_dark_mat: Handle<ColorMaterial>,
    pub ore_mat: Handle<ColorMaterial>,
    pub scrap_mat: Handle<ColorMaterial>,
    pub ghost_blue_mat: Handle<ColorMaterial>,
    pub ghost_red_mat: Handle<ColorMaterial>,
    pub trench_mat: Handle<ColorMaterial>,
    pub shrouded_red_mat: Handle<ColorMaterial>,
}
