use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

use crate::config::GameConfig;
use crate::types::*;

/// Compact, zero-HashMap snapshot of a completed building for logistics dispatch.
#[derive(Clone)]
pub struct BuildingSnap {
    pub entity: Entity,
    pub faction: Faction,
    pub kind: BuildingKind,
    pub pos: Vec2,
    pub radius: f32,
    pub half_extents: Vec2,
    pub service_radius: f32,
    pub health: f32,
    pub max_health: f32,
    pub power_eff: f32,
    pub amounts: [f32; ResourceKind::COUNT],
    pub free_space: f32,
    pub free_space_by: [f32; ResourceKind::COUNT],
    pub accepts_mask: ResourceMask,
    /// Resources manually marked by the player for removal from this building.
    pub removal_marks: ResourceMask,
    /// Resources whose routine OUTBOUND pickup from this building is serviced by an assigned
    /// Transport Line (a downstream connected entity accepts it and an assigned line drone carries it).
    pub transporter_serviced_out: ResourceMask,
    /// Resources whose routine INBOUND delivery to this building is serviced by an assigned
    /// Transport Line (an upstream connected entity supplies it and an assigned line drone carries it).
    pub transporter_serviced_in: ResourceMask,
    /// Resources currently stored in a storage building that are excluded by its whitelist filter,
    /// non-required leftover resources inside a Factory, manually marked for removal, or any
    /// stored resource inside a building queued for demolition that must be evacuated first.
    pub rejected_resources: Vec<(ResourceKind, f32)>,
    pub has_demo: bool,
    /// Remaining salvaged Metal to extract from this building during demolition.
    pub demolition_refund_remaining: f32,
    pub is_paused: bool,
    pub factory_recipe: Option<FactoryRecipe>,
    pub chemical_recipe: Option<ChemicalRecipe>,
    pub needs_metal: f32,
    pub needs_copper_wire: f32,
    pub needs_armor_plates: f32,
    pub needs_battery_packs: f32,
    pub needs_lead: f32,
    pub needs_gunpowder: f32,
    pub needs_sulfuric_acid: f32,
    pub needs_diesel: f32,
    pub fluid: Option<FluidKind>,
    pub fluid_amount: f32,
    pub fluid_capacity: f32,
    pub fluid_filter: Option<FluidKind>,
    pub fluid_producer_fed: bool,
    pub fluid_network_id: usize,
    pub refinery_crude_in: f32,
    pub refinery_crude_cap: f32,
    pub refinery_crude_piped: bool,
    pub refinery_crude_network_id: usize,
    pub chem_fluid_in: [f32; FluidKind::COUNT],
    pub chem_fluid_in_cap: f32,
    pub chem_fluid_piped: [bool; FluidKind::COUNT],
    pub chem_fluid_nets: [usize; FluidKind::COUNT],
    pub parking_free: bool,
    pub parking_allowed: Option<HashSet<DroneKind>>,
    pub recycling_decommission_busy: bool,
    pub recycling_decommission_needed: bool,
    pub dc_needs_metal: f32,
    pub dc_needs_copper_wire: f32,
}

impl BuildingSnap {
    #[inline]
    pub fn amount(&self, kind: ResourceKind) -> f32 {
        self.amounts[kind.index()]
    }

    #[inline]
    pub fn amount_mut(&mut self, kind: ResourceKind) -> &mut f32 {
        &mut self.amounts[kind.index()]
    }

    #[inline]
    pub fn free_space_for(&self, kind: ResourceKind) -> f32 {
        self.free_space_by[kind.index()]
    }

    #[inline]
    pub fn accepts(&self, kind: ResourceKind) -> bool {
        self.accepts_mask.contains(kind)
    }

    /// Bitmask of resources required as inputs by this Factory's current recipe
    /// (empty when idle or not a Factory).
    #[inline]
    pub fn factory_required_inputs(&self) -> ResourceMask {
        let mut mask = ResourceMask::EMPTY;
        if self.needs_metal > 0.0 {
            mask.insert(ResourceKind::Metal);
        }
        if self.needs_copper_wire > 0.0 {
            mask.insert(ResourceKind::CopperWire);
        }
        if self.needs_armor_plates > 0.0 {
            mask.insert(ResourceKind::ArmorPlate);
        }
        if self.needs_battery_packs > 0.0 {
            mask.insert(ResourceKind::BatteryPack);
        }
        if self.needs_lead > 0.0 {
            mask.insert(ResourceKind::Lead);
        }
        if self.needs_gunpowder > 0.0 {
            mask.insert(ResourceKind::SingleBaseGunpowder);
        }
        mask
    }

    #[inline]
    pub fn fluid_amount_of(&self, kind: FluidKind) -> f32 {
        if self.fluid == Some(kind) {
            self.fluid_amount.max(0.0)
        } else {
            0.0
        }
    }

    #[inline]
    pub fn fluid_free_space_for(&self, kind: FluidKind) -> f32 {
        if self.has_demo {
            return 0.0;
        }
        match self.kind {
            BuildingKind::StorageTank => {
                if let Some(f) = self.fluid_filter
                    && f != kind
                {
                    return 0.0;
                }
                if self.fluid.is_some_and(|cur| cur != kind) && self.fluid_amount > FLUID_EMPTY_EPS
                {
                    return 0.0;
                }
                (self.fluid_capacity - self.fluid_amount).max(0.0)
            }
            BuildingKind::Factory
                if kind == FluidKind::SulfuricAcid && self.needs_sulfuric_acid > 0.0 =>
            {
                (self.fluid_capacity - self.fluid_amount_of(FluidKind::SulfuricAcid)).max(0.0)
            }
            BuildingKind::Factory if kind == FluidKind::Diesel && self.needs_diesel > 0.0 => {
                (self.fluid_capacity - self.fluid_amount_of(FluidKind::Diesel)).max(0.0)
            }
            BuildingKind::FuelingStation if kind == FluidKind::Diesel => {
                (self.fluid_capacity - self.fluid_amount_of(FluidKind::Diesel)).max(0.0)
            }
            BuildingKind::OilRefinery if kind == FluidKind::CrudeOil => {
                (self.refinery_crude_cap - self.refinery_crude_in).max(0.0)
            }
            BuildingKind::ChemicalPlant
                if self.chemical_recipe.is_some_and(|r| r.requires_fluid(kind)) =>
            {
                (self.chem_fluid_in_cap - self.chem_fluid_in[kind.index()]).max(0.0)
            }
            _ => 0.0,
        }
    }

    /// Total stored resources currently inside this building.
    #[inline]
    pub fn total_stored(&self) -> f32 {
        self.amounts.iter().sum()
    }

    /// True if this building actively consumes `kind` as a production or storage input
    /// and currently has at least `min_space` free input capacity.
    pub fn accepts_as_input(&self, kind: ResourceKind, min_space: f32) -> bool {
        if self.has_demo || self.removal_marks.contains(kind) {
            return false;
        }
        match self.kind {
            BuildingKind::Smelter => {
                kind == ResourceKind::Ore && self.free_space_for(kind) >= min_space
            }
            BuildingKind::RecyclingPlant => {
                kind == ResourceKind::Scrap && self.free_space_for(kind) >= min_space
            }
            BuildingKind::Factory => {
                self.factory_required_inputs().contains(kind)
                    && self.free_space_for(kind) >= min_space
            }
            BuildingKind::RepairStation => {
                kind == ResourceKind::Metal && self.free_space_for(kind) >= min_space
            }
            BuildingKind::AmmoDepot => {
                kind.is_ammo() && self.accepts(kind) && self.free_space >= min_space
            }
            BuildingKind::SupplyCache => {
                self.free_space >= min_space
                    && (kind == ResourceKind::BatteryPack || kind.is_ammo())
                    && self.accepts(kind)
            }
            BuildingKind::Warehouse => self.free_space >= min_space && self.accepts(kind),
            BuildingKind::PowerPlant => {
                kind == ResourceKind::Wood && self.free_space_for(kind) >= min_space
            }
            BuildingKind::ChemicalPlant => {
                self.chemical_recipe
                    .is_some_and(|r| r.solid_input_mask().contains(kind))
                    && self.free_space_for(kind) >= min_space
            }
            BuildingKind::DroneCenter => {
                let want = match kind {
                    ResourceKind::Metal => self.dc_needs_metal,
                    ResourceKind::CopperWire => self.dc_needs_copper_wire,
                    _ => 0.0,
                };
                want > 0.01 && self.free_space_for(kind) >= min_space
            }
            BuildingKind::WaterPump
            | BuildingKind::Pipe
            | BuildingKind::PowerPole
            | BuildingKind::ParkingStation
            | BuildingKind::Trench
            | BuildingKind::TransportLine
            | BuildingKind::Pumpjack
            | BuildingKind::StorageTank
            | BuildingKind::OilRefinery
            | BuildingKind::FuelingStation
            | BuildingKind::LaunchStation
            | BuildingKind::Road => false,
        }
    }

    /// Structural check: true if this building can receive `kind` as an input or stored resource
    /// from an upstream Transport Line (ignoring temporary fullness).
    pub fn can_receive_for_line(&self, kind: ResourceKind) -> bool {
        if self.has_demo || self.removal_marks.contains(kind) {
            return false;
        }
        match self.kind {
            BuildingKind::Smelter => kind == ResourceKind::Ore,
            BuildingKind::RecyclingPlant => kind == ResourceKind::Scrap,
            BuildingKind::Factory => self.factory_required_inputs().contains(kind),
            BuildingKind::RepairStation => kind == ResourceKind::Metal,
            BuildingKind::AmmoDepot => kind.is_ammo() && self.accepts(kind),
            BuildingKind::SupplyCache => {
                (kind == ResourceKind::BatteryPack || kind.is_ammo()) && self.accepts(kind)
            }
            BuildingKind::Warehouse => self.accepts(kind),
            BuildingKind::PowerPlant => kind == ResourceKind::Wood,
            BuildingKind::ChemicalPlant => self
                .chemical_recipe
                .is_some_and(|r| r.solid_input_mask().contains(kind)),
            BuildingKind::DroneCenter => {
                (kind == ResourceKind::Metal && self.dc_needs_metal > 0.01)
                    || (kind == ResourceKind::CopperWire && self.dc_needs_copper_wire > 0.01)
            }
            BuildingKind::WaterPump
            | BuildingKind::Pipe
            | BuildingKind::PowerPole
            | BuildingKind::ParkingStation
            | BuildingKind::Trench
            | BuildingKind::TransportLine
            | BuildingKind::Pumpjack
            | BuildingKind::StorageTank
            | BuildingKind::OilRefinery
            | BuildingKind::FuelingStation
            | BuildingKind::LaunchStation
            | BuildingKind::Road => false,
        }
    }

    /// Structural check: true if this building can supply `kind` downstream on a Transport Line
    /// (ignoring whether stock is momentarily empty between production cycles).
    pub fn can_supply_for_line(&self, kind: ResourceKind) -> bool {
        if self.has_demo || self.removal_marks.contains(kind) {
            return self.amount(kind) >= 1.0;
        }
        match self.kind {
            BuildingKind::Smelter => kind == ResourceKind::Metal,
            BuildingKind::RecyclingPlant => {
                matches!(
                    kind,
                    ResourceKind::Metal
                        | ResourceKind::BatteryPack
                        | ResourceKind::LightAmmo
                        | ResourceKind::CopperWire
                        | ResourceKind::Lead
                ) || (kind != ResourceKind::Scrap && self.amount(kind) >= 1.0)
            }
            BuildingKind::OilRefinery => kind == ResourceKind::Sulfur,
            BuildingKind::ChemicalPlant => {
                self.chemical_recipe.and_then(|r| r.solid_output()) == Some(kind)
                    || self.offers_as_output(kind, 1.0)
            }
            BuildingKind::Factory => {
                let recipe_out = match self.factory_recipe {
                    Some(FactoryRecipe::Ammo(ak)) => Some(ak),
                    Some(FactoryRecipe::ArmorPlate) => Some(ResourceKind::ArmorPlate),
                    Some(FactoryRecipe::BatteryPack) => Some(ResourceKind::BatteryPack),
                    Some(FactoryRecipe::Drone(_)) | None => None,
                };
                recipe_out == Some(kind) || self.offers_as_output(kind, 1.0)
            }
            BuildingKind::Warehouse => self.accepts(kind) || self.amount(kind) >= 1.0,
            BuildingKind::AmmoDepot => {
                (kind.is_ammo() && self.accepts(kind)) || self.amount(kind) >= 1.0
            }
            BuildingKind::SupplyCache => {
                ((kind == ResourceKind::BatteryPack || kind.is_ammo()) && self.accepts(kind))
                    || self.amount(kind) >= 1.0
            }
            BuildingKind::PowerPlant
            | BuildingKind::WaterPump
            | BuildingKind::Pipe
            | BuildingKind::PowerPole
            | BuildingKind::RepairStation
            | BuildingKind::ParkingStation
            | BuildingKind::Trench
            | BuildingKind::TransportLine
            | BuildingKind::Pumpjack
            | BuildingKind::StorageTank
            | BuildingKind::FuelingStation
            | BuildingKind::LaunchStation
            | BuildingKind::DroneCenter
            | BuildingKind::Road => false,
        }
    }

    /// True if a generalist Worker is allowed to pull `kind` OUT of this building for routine transport.
    #[inline]
    pub fn worker_can_pull(&self, kind: ResourceKind, respect_transporter: bool) -> bool {
        !respect_transporter || !self.transporter_serviced_out.contains(kind)
    }

    /// True if a generalist Worker is allowed to deliver `kind` INTO this building for routine transport.
    #[inline]
    pub fn worker_can_deliver(&self, kind: ResourceKind, respect_transporter: bool) -> bool {
        !respect_transporter || !self.transporter_serviced_in.contains(kind)
    }

    /// True if `kind` is an output or storable stock that may be pulled OUT of this building.
    pub fn offers_as_output(&self, kind: ResourceKind, min_amount: f32) -> bool {
        if self.amount(kind) < min_amount {
            return false;
        }
        if self.has_demo || self.removal_marks.contains(kind) {
            return true;
        }
        match self.kind {
            BuildingKind::Smelter => kind == ResourceKind::Metal,
            BuildingKind::RecyclingPlant => kind != ResourceKind::Scrap,
            BuildingKind::OilRefinery => kind == ResourceKind::Sulfur,
            BuildingKind::ChemicalPlant => !self
                .chemical_recipe
                .is_some_and(|r| r.solid_input_mask().contains(kind)),
            BuildingKind::Factory => !self.factory_required_inputs().contains(kind),
            BuildingKind::Warehouse | BuildingKind::AmmoDepot | BuildingKind::SupplyCache => true,
            BuildingKind::PowerPlant
            | BuildingKind::WaterPump
            | BuildingKind::Pipe
            | BuildingKind::PowerPole
            | BuildingKind::RepairStation
            | BuildingKind::ParkingStation
            | BuildingKind::Trench
            | BuildingKind::TransportLine
            | BuildingKind::Pumpjack
            | BuildingKind::StorageTank
            | BuildingKind::FuelingStation
            | BuildingKind::LaunchStation
            | BuildingKind::DroneCenter
            | BuildingKind::Road => false,
        }
    }
}

#[derive(Clone)]
pub struct HubSnap {
    pub entity: Entity,
    pub faction: Faction,
    pub pos: Vec2,
    pub radius: f32,
    pub half_extents: Vec2,
    pub metal: f32,
    pub metal_incoming: f32,
    pub metal_outgoing: f32,
    pub free_space: f32,
    pub battery_free_space: f32,
    pub queued_metal_needed: f32,
    pub queued_battery_needed: f32,
    pub battery_incoming: f32,
    pub battery_outgoing: f32,
    pub removal_marks: ResourceMask,
    pub transporter_serviced_out: ResourceMask,
    pub transporter_serviced_in: ResourceMask,
    pub rejected_resources: Vec<(ResourceKind, f32)>,
    pub is_paused: bool,
    pub amounts: [f32; ResourceKind::COUNT],
}

impl HubSnap {
    #[inline]
    pub fn amount(&self, kind: ResourceKind) -> f32 {
        if kind == ResourceKind::Metal {
            self.metal
        } else {
            self.amounts[kind.index()]
        }
    }

    #[inline]
    pub fn free_space_for(&self, kind: ResourceKind) -> f32 {
        if self.removal_marks.contains(kind) {
            return 0.0;
        }
        if kind == ResourceKind::BatteryPack {
            self.battery_free_space
        } else {
            self.free_space
        }
    }

    /// Metal available to pull out of the Hub without touching its queued drone reserve.
    #[inline]
    pub fn metal_surplus(&self) -> f32 {
        (self.metal - self.queued_metal_needed - self.metal_outgoing).max(0.0)
    }

    /// Remaining Metal deficit needed for queued Hub drones (after counting incoming deliveries).
    #[inline]
    pub fn metal_deficit(&self) -> f32 {
        (self.queued_metal_needed - self.metal - self.metal_incoming).max(0.0)
    }

    /// Remaining Battery Pack deficit needed for queued Hub drones (after counting incoming deliveries).
    #[inline]
    pub fn battery_deficit(&self) -> f32 {
        (self.queued_battery_needed
            - self.amount(ResourceKind::BatteryPack)
            - self.battery_incoming)
            .max(0.0)
    }

    /// Battery Packs available to pull out of the Hub without touching its queued drone reserve.
    #[inline]
    pub fn battery_surplus(&self) -> f32 {
        (self.amount(ResourceKind::BatteryPack)
            - self.queued_battery_needed
            - self.battery_outgoing)
            .max(0.0)
    }

    /// Structural check: true if this Hub can receive `kind` from an upstream Transport Line.
    #[inline]
    pub fn can_receive_for_line(&self, kind: ResourceKind) -> bool {
        !self.removal_marks.contains(kind)
            && matches!(kind, ResourceKind::Metal | ResourceKind::BatteryPack)
    }

    /// Structural check: true if this Hub can supply `kind` downstream on a Transport Line.
    #[inline]
    pub fn can_supply_for_line(&self, kind: ResourceKind) -> bool {
        matches!(kind, ResourceKind::Metal | ResourceKind::BatteryPack) || self.amount(kind) >= 1.0
    }

    #[inline]
    pub fn worker_can_pull(&self, kind: ResourceKind, respect_transporter: bool) -> bool {
        !respect_transporter || !self.transporter_serviced_out.contains(kind)
    }

    #[inline]
    pub fn worker_can_deliver(&self, kind: ResourceKind, respect_transporter: bool) -> bool {
        !respect_transporter || !self.transporter_serviced_in.contains(kind)
    }
}

#[derive(Clone)]
pub struct SiteSnap {
    pub entity: Entity,
    pub faction: Faction,
    pub kind: BuildingKind,
    pub pos: Vec2,
    pub half_extents: Vec2,
    pub queue_order: u64,
    pub cancelled: bool,
    pub metal_delivered: f32,
    pub metal_outgoing: f32,
    pub metal_needed: f32,
    pub metal_incoming: f32,
    pub copper_wire_delivered: f32,
    pub copper_wire_outgoing: f32,
    pub copper_wire_needed: f32,
    pub copper_wire_incoming: f32,
}

impl SiteSnap {
    #[inline]
    pub fn uncovered_metal(&self) -> f32 {
        if self.cancelled {
            0.0
        } else {
            (self.metal_needed - self.metal_incoming).max(0.0)
        }
    }

    #[inline]
    pub fn evacuable_metal(&self) -> f32 {
        if self.cancelled {
            (self.metal_delivered - self.metal_outgoing).max(0.0)
        } else {
            0.0
        }
    }

    #[inline]
    pub fn uncovered_copper_wire(&self) -> f32 {
        if self.cancelled {
            0.0
        } else {
            (self.copper_wire_needed - self.copper_wire_incoming).max(0.0)
        }
    }

    #[inline]
    pub fn evacuable_copper_wire(&self) -> f32 {
        if self.cancelled {
            (self.copper_wire_delivered - self.copper_wire_outgoing).max(0.0)
        } else {
            0.0
        }
    }
}

#[derive(Clone)]
pub struct OreSnap {
    pub entity: Entity,
    pub pos: Vec2,
    pub remaining: f32,
    pub patch_id: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NodePatchKind {
    Ore,
    Scrap,
    Forest,
}

#[derive(Clone)]
pub struct ScrapSnap {
    pub entity: Entity,
    pub pos: Vec2,
    pub remaining: f32,
    pub patch_id: u32,
}

#[derive(Clone)]
pub struct ForestSnap {
    pub entity: Entity,
    pub pos: Vec2,
    pub remaining: f32,
    pub patch_id: u32,
}

#[derive(Clone)]
pub struct PileSnap {
    pub entity: Entity,
    pub amounts: [f32; ResourceKind::COUNT],
    pub pos: Vec2,
    pub radius: f32,
    pub cell: (i32, i32),
}

impl PileSnap {
    #[inline]
    pub fn amount(&self, kind: ResourceKind) -> f32 {
        self.amounts[kind.index()]
    }

    #[inline]
    pub fn total(&self) -> f32 {
        self.amounts.iter().sum()
    }
}

#[derive(Clone)]
pub struct UnitSnap {
    pub entity: Entity,
    pub faction: Faction,
    pub kind: DroneKind,
    pub pos: Vec2,
    pub health_frac: f32,
    pub health_tier: DamageTier,
    pub power_frac: f32,
    pub power_current: f32,
    pub power_max: f32,
    pub is_carried: bool,
    pub is_moving: bool,
    pub is_rail_snapped: bool,
    pub is_airborne: bool,
    pub marked_for_decommission: bool,
    pub is_offline: bool,
    pub over_cap_disabled: bool,
    /// Resources manually marked for removal on a drone that cannot drop them off itself.
    pub marked_removal_cargo: Vec<(ResourceKind, f32)>,
    pub ammo_kind: Option<ResourceKind>,
    pub ammo_frac: f32,
    pub ammo_current: f32,
    pub ammo_max: f32,
    pub ready_to_deploy: bool,
    pub battle_group: Option<u32>,
    pub awaiting_apc_pickup: bool,
}

#[derive(Default)]
pub struct ClaimSets {
    pub haul: HashSet<Entity>,
    pub refuel: HashSet<Entity>,
    pub repair: HashSet<Entity>,
    pub supply: HashSet<Entity>,
    pub worker_battery: HashSet<Entity>,
    pub drone_removal: HashSet<Entity>,
    pub harvest_workers: HashMap<Faction, usize>,
    pub wood_workers: HashMap<Faction, usize>,
    pub build_workers: HashMap<Faction, usize>,
    /// Tracks remaining passenger seats of APCs currently loading for `(faction, bg_id)`.
    pub apc_loading_capacity: HashMap<(Faction, u32), usize>,
    /// Tracks claimed 4-tile sorting-bay slots per `RecyclingPlant`.
    pub recycling_slots: HashMap<Entity, [Option<Entity>; BuildingKind::RECYCLING_MAX_SLOTS]>,
    /// Tracks claimed 4-bay refueling slots per `FuelingStation`.
    pub fuel_bays: HashMap<Entity, [Option<Entity>; BuildingKind::FUELING_BAY_COUNT]>,
}

impl ClaimSets {
    #[inline]
    pub fn first_free_fuel_bay(&self, station: Entity) -> Option<usize> {
        match self.fuel_bays.get(&station) {
            Some(slots) => slots.iter().position(|s| s.is_none()),
            None => Some(0),
        }
    }

    #[inline]
    pub fn claim_fuel_bay(&mut self, station: Entity, bay: usize, worker: Entity) {
        if bay < BuildingKind::FUELING_BAY_COUNT {
            let entry = self
                .fuel_bays
                .entry(station)
                .or_insert([None; BuildingKind::FUELING_BAY_COUNT]);
            entry[bay] = Some(worker);
        }
    }
    #[inline]
    pub fn recycling_slot_count(&self, plant: Entity) -> usize {
        self.recycling_slots
            .get(&plant)
            .map(|slots| slots.iter().filter(|s| s.is_some()).count())
            .unwrap_or(0)
    }

    #[inline]
    pub fn first_free_recycling_slot(&self, plant: Entity, max_workers: usize) -> Option<usize> {
        let cap = max_workers.min(BuildingKind::RECYCLING_MAX_SLOTS);
        match self.recycling_slots.get(&plant) {
            Some(slots) => slots.iter().take(cap).position(|s| s.is_none()),
            None if cap > 0 => Some(0),
            None => None,
        }
    }

    #[inline]
    pub fn claim_recycling_slot(&mut self, plant: Entity, slot: usize, worker: Entity) {
        if slot < BuildingKind::RECYCLING_MAX_SLOTS {
            let entry = self.recycling_slots.entry(plant).or_insert([None; 4]);
            entry[slot] = Some(worker);
        }
    }
}

/// Complete read-only world snapshot + live booking state for one worker logistics tick.
pub struct WorldSnapshot {
    pub bldgs: Vec<BuildingSnap>,
    pub hubs: Vec<HubSnap>,
    pub sites: Vec<SiteSnap>,
    pub lines: HashMap<(Faction, u64), crate::logistics::lines::TransportLineSnap>,
    pub pending_line_ids: HashSet<(Faction, u64)>,
    pub ores: Vec<OreSnap>,
    pub scraps: Vec<ScrapSnap>,
    pub forests: Vec<ForestSnap>,
    pub piles: Vec<PileSnap>,
    /// Maps every OreDeposit/ScrapHeap/ForestTile entity (including depleted tiles) to `(kind, patch_id)`.
    pub node_patches: HashMap<Entity, (NodePatchKind, u32)>,
    pub units: Vec<UnitSnap>,
    /// Delivery destination anchor (Commander pos or active Hold sector center) per `(faction, bg_id)`.
    pub bg_delivery_anchors: HashMap<(Faction, u32), Vec2>,
    /// Active Hold/Retreat sector cells per `(faction, bg_id)` for APC arrival detection.
    pub bg_hold_cells: HashMap<(Faction, u32), Vec<(usize, usize)>>,
    pub claims: ClaimSets,
}

impl WorldSnapshot {
    /// Returns `(pos, half_extents_or_radius, is_box)` for a building, deployed Hub,
    /// or cancelled construction site being evacuated.
    pub fn source_pos_and_shape(&self, entity: Entity) -> Option<(Vec2, Vec2, bool)> {
        self.bldgs
            .iter()
            .find(|b| b.entity == entity)
            .map(|b| (b.pos, b.half_extents, true))
            .or_else(|| {
                self.hubs
                    .iter()
                    .find(|h| h.entity == entity)
                    .map(|h| (h.pos, h.half_extents, true))
            })
            .or_else(|| {
                self.sites
                    .iter()
                    .find(|s| s.entity == entity && s.cancelled)
                    .map(|s| (s.pos, s.half_extents, true))
            })
            .or_else(|| {
                self.piles
                    .iter()
                    .find(|p| p.entity == entity)
                    .map(|p| (p.pos, Vec2::splat(p.radius), false))
            })
    }

    /// Immediately reflects a newly assigned worker trip in snapshots so multiple idle workers
    /// on the same tick do not double-book the same construction site or Hub reserve.
    pub fn record_new_booking(
        &mut self,
        job: &WorkerBehavior,
        inv: &Inventory,
        fluid_inv: Option<&FluidStorage>,
    ) {
        match job {
            WorkerBehavior::TransportPickup {
                source,
                dest,
                resource,
                amount,
            } => {
                if let Some(b) = self.bldgs.iter_mut().find(|b| b.entity == *source) {
                    for (res, avail) in b.rejected_resources.iter_mut() {
                        if *res == *resource {
                            *avail = (*avail - *amount).max(0.0);
                        }
                    }
                    b.rejected_resources.retain(|(r, avail)| {
                        let min_keep = if b.has_demo || b.removal_marks.contains(*r) {
                            0.05
                        } else {
                            1.0
                        };
                        *avail >= min_keep
                    });
                }
                if let Some(h) = self.hubs.iter_mut().find(|h| h.entity == *source) {
                    for (res, avail) in h.rejected_resources.iter_mut() {
                        if *res == *resource {
                            *avail = (*avail - *amount).max(0.0);
                        }
                    }
                    h.rejected_resources.retain(|(_, avail)| *avail >= 0.05);
                    if *resource == ResourceKind::BatteryPack {
                        h.battery_outgoing += *amount;
                    }
                }
                if let Some(p) = self.piles.iter_mut().find(|p| p.entity == *source) {
                    let slot = &mut p.amounts[resource.index()];
                    *slot = (*slot - *amount).max(0.0);
                }
                if *resource == ResourceKind::Metal {
                    if let Some(s) = self.sites.iter_mut().find(|s| s.entity == *source) {
                        s.metal_outgoing += *amount;
                    }
                    if let Some(s) = self.sites.iter_mut().find(|s| s.entity == *dest) {
                        s.metal_incoming += *amount + inv.amount(ResourceKind::Metal);
                    }
                    if let Some(h) = self.hubs.iter_mut().find(|h| h.entity == *source) {
                        h.metal_outgoing += *amount;
                    }
                } else if *resource == ResourceKind::CopperWire {
                    if let Some(s) = self.sites.iter_mut().find(|s| s.entity == *source) {
                        s.copper_wire_outgoing += *amount;
                    }
                    if let Some(s) = self.sites.iter_mut().find(|s| s.entity == *dest) {
                        s.copper_wire_incoming += *amount + inv.amount(ResourceKind::CopperWire);
                    }
                } else if *resource == ResourceKind::BatteryPack
                    && let Some(h) = self.hubs.iter_mut().find(|h| h.entity == *dest)
                {
                    h.battery_incoming += *amount + inv.amount(ResourceKind::BatteryPack);
                    h.battery_free_space = (h.battery_free_space - *amount).max(0.0);
                }
            }
            WorkerBehavior::PickupFromDrone { source_drone, .. } => {
                self.claims.drone_removal.insert(*source_drone);
            }
            WorkerBehavior::FetchingBatteryForWorker { source, target } => {
                self.claims.worker_battery.insert(*target);
                self.claims.supply.insert(*target);
                if let Some(h) = self.hubs.iter_mut().find(|h| h.entity == *source) {
                    h.battery_outgoing += 1.0;
                }
            }
            WorkerBehavior::DeliveringBatteryToWorker(target) => {
                self.claims.worker_battery.insert(*target);
                self.claims.supply.insert(*target);
            }
            WorkerBehavior::ResupplyingUnit(target) => {
                self.claims.supply.insert(*target);
                self.claims.worker_battery.insert(*target);
            }
            WorkerBehavior::TransportDeliver {
                dest,
                resource: ResourceKind::Metal,
            } => {
                if let Some(s) = self.sites.iter_mut().find(|s| s.entity == *dest) {
                    s.metal_incoming += inv.amount(ResourceKind::Metal);
                }
            }
            WorkerBehavior::TransportDeliver {
                dest,
                resource: ResourceKind::CopperWire,
            } => {
                if let Some(s) = self.sites.iter_mut().find(|s| s.entity == *dest) {
                    s.copper_wire_incoming += inv.amount(ResourceKind::CopperWire);
                }
            }
            WorkerBehavior::FetchingMetalForBuild { source, site } => {
                let src_wire = self
                    .bldgs
                    .iter()
                    .find(|b| b.entity == *source)
                    .map(|b| b.amount(ResourceKind::CopperWire))
                    .or_else(|| {
                        self.hubs
                            .iter()
                            .find(|h| h.entity == *source)
                            .map(|h| h.amount(ResourceKind::CopperWire))
                    })
                    .unwrap_or(0.0);
                let free = inv.free_space();
                let mut m_take = free;
                if let Some(s) = self.sites.iter_mut().find(|s| s.entity == *site) {
                    if s.copper_wire_needed > 0.01 {
                        m_take =
                            free.min((s.metal_needed - inv.amount(ResourceKind::Metal)).max(0.0));
                        let rem_free = (free - m_take).max(0.0);
                        if src_wire >= 0.5 && rem_free > 0.1 {
                            let w_take = rem_free
                                .min(
                                    (s.copper_wire_needed - inv.amount(ResourceKind::CopperWire))
                                        .max(0.0),
                                )
                                .min(src_wire);
                            s.copper_wire_incoming += inv.amount(ResourceKind::CopperWire) + w_take;
                        }
                    }
                    s.metal_incoming += inv.amount(ResourceKind::Metal) + m_take;
                }
                if let Some(h) = self.hubs.iter_mut().find(|h| h.entity == *source) {
                    h.metal_outgoing += m_take;
                }
                if let Some(p) = self.piles.iter_mut().find(|p| p.entity == *source) {
                    let slot = &mut p.amounts[ResourceKind::Metal.index()];
                    *slot = (*slot - m_take).max(0.0);
                }
            }
            WorkerBehavior::FetchingCopperWireForBuild { source, site } => {
                if let Some(s) = self.sites.iter_mut().find(|s| s.entity == *site) {
                    s.copper_wire_incoming +=
                        inv.amount(ResourceKind::CopperWire) + inv.free_space();
                }
                if let Some(p) = self.piles.iter_mut().find(|p| p.entity == *source) {
                    let slot = &mut p.amounts[ResourceKind::CopperWire.index()];
                    *slot = (*slot - inv.free_space()).max(0.0);
                }
            }
            WorkerBehavior::SortingScrap { plant, slot } => {
                self.claims
                    .claim_recycling_slot(*plant, *slot, Entity::PLACEHOLDER);
            }
            WorkerBehavior::SeekingFuel { station, bay } => {
                self.claims
                    .claim_fuel_bay(*station, *bay, Entity::PLACEHOLDER);
            }
            WorkerBehavior::TankerLoadFieldDiesel { source, target } => {
                self.claims.refuel.insert(*target);
                let free = fluid_inv
                    .map(|f| f.free_space_for(FluidKind::Diesel))
                    .unwrap_or(0.0);
                if free > 0.01
                    && let Some(b) = self.bldgs.iter_mut().find(|b| b.entity == *source)
                    && b.fluid == Some(FluidKind::Diesel)
                {
                    b.fluid_amount = (b.fluid_amount - free).max(0.0);
                }
            }
            WorkerBehavior::RefuelingUnit(u) => {
                self.claims.refuel.insert(*u);
            }
            WorkerBehavior::BuildingSite(site) => {
                let carry_m = inv.amount(ResourceKind::Metal);
                let carry_w = inv.amount(ResourceKind::CopperWire);
                if (carry_m > 0.01 || carry_w > 0.01)
                    && let Some(s) = self.sites.iter_mut().find(|s| s.entity == *site)
                {
                    s.metal_incoming += carry_m;
                    s.copper_wire_incoming += carry_w;
                }
            }
            WorkerBehavior::TankerPickup {
                source,
                dest,
                fluid,
                amount,
            } => {
                let already = fluid_inv.map(|f| f.amount_of(*fluid)).unwrap_or(0.0);
                if let Some(b) = self.bldgs.iter_mut().find(|b| b.entity == *source)
                    && b.fluid == Some(*fluid)
                {
                    b.fluid_amount = (b.fluid_amount - *amount).max(0.0);
                }
                if let Some(b) = self.bldgs.iter_mut().find(|b| b.entity == *dest) {
                    let incoming = *amount + already;
                    match b.kind {
                        BuildingKind::OilRefinery if *fluid == FluidKind::CrudeOil => {
                            b.refinery_crude_in =
                                (b.refinery_crude_in + incoming).min(b.refinery_crude_cap);
                        }
                        BuildingKind::ChemicalPlant
                            if b.chemical_recipe.is_some_and(|r| r.requires_fluid(*fluid)) =>
                        {
                            b.chem_fluid_in[fluid.index()] = (b.chem_fluid_in[fluid.index()]
                                + incoming)
                                .min(b.chem_fluid_in_cap);
                        }
                        BuildingKind::Factory | BuildingKind::StorageTank => {
                            b.fluid = Some(*fluid);
                            b.fluid_amount = (b.fluid_amount + incoming).min(b.fluid_capacity);
                        }
                        _ => {}
                    }
                }
            }
            WorkerBehavior::TankerDeliver { dest, fluid } => {
                let carried = fluid_inv.map(|f| f.amount_of(*fluid)).unwrap_or(0.0);
                if carried > 0.01
                    && let Some(b) = self.bldgs.iter_mut().find(|b| b.entity == *dest)
                {
                    match b.kind {
                        BuildingKind::OilRefinery if *fluid == FluidKind::CrudeOil => {
                            b.refinery_crude_in =
                                (b.refinery_crude_in + carried).min(b.refinery_crude_cap);
                        }
                        BuildingKind::ChemicalPlant
                            if b.chemical_recipe.is_some_and(|r| r.requires_fluid(*fluid)) =>
                        {
                            b.chem_fluid_in[fluid.index()] =
                                (b.chem_fluid_in[fluid.index()] + carried).min(b.chem_fluid_in_cap);
                        }
                        BuildingKind::Factory | BuildingKind::StorageTank => {
                            b.fluid = Some(*fluid);
                            b.fluid_amount = (b.fluid_amount + carried).min(b.fluid_capacity);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// Deferred cross-entity mutations applied cleanly after stepping all workers.
pub enum DeferredEffect {
    RefuelUnit {
        target: Entity,
        amount: f32,
    },
    RepairUnit {
        target: Entity,
        amount: f32,
    },
    RepairBuilding {
        target: Entity,
        amount: f32,
    },
    GiveAmmo {
        target: Entity,
        amount: f32,
    },
    GiveBatteryPack {
        target: Entity,
    },
    ParkAt {
        station: Entity,
        worker: Entity,
    },
    UnparkFrom {
        station: Entity,
        worker: Entity,
    },
    AttachCarry {
        unit: Entity,
        hauler: Entity,
    },
    DropCarry {
        unit: Entity,
        pos: Vec2,
    },
    DespawnDemolished {
        building: Entity,
    },
    GiveWorkerBatteryPack {
        target: Entity,
    },
    TakeFromDrone {
        source_drone: Entity,
        worker: Entity,
        resource: ResourceKind,
        amount: f32,
    },
    JettisonResource {
        cell: (i32, i32),
        kind: ResourceKind,
        amount: f32,
    },
    BoardApc {
        passenger: Entity,
        apc: Entity,
        pos: Vec2,
    },
    DismountApc {
        passenger: Entity,
        pos: Vec2,
    },
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_in_flight_reservations(
    bldgs: &mut [BuildingSnap],
    hubs: &mut [HubSnap],
    sites: &mut [SiteSnap],
    piles: &mut [PileSnap],
    in_flight_to_dest: &HashMap<(Entity, ResourceKind), f32>,
    in_flight_from_src: &HashMap<(Entity, ResourceKind), f32>,
    in_flight_fluid_to_dest: &HashMap<(Entity, FluidKind), f32>,
    in_flight_fluid_from_src: &HashMap<(Entity, FluidKind), f32>,
) {
    for b in bldgs.iter_mut() {
        for (&(dest, res), &amt) in in_flight_to_dest {
            if dest != b.entity {
                continue;
            }
            b.free_space = (b.free_space - amt).max(0.0);
            b.free_space_by[res.index()] = (b.free_space_by[res.index()] - amt).max(0.0);

            if b.kind == BuildingKind::Factory {
                if res == ResourceKind::ArmorPlate && b.needs_armor_plates > 0.0 {
                    *b.amount_mut(ResourceKind::ArmorPlate) += amt;
                } else if res == ResourceKind::CopperWire && b.needs_copper_wire > 0.0 {
                    *b.amount_mut(ResourceKind::CopperWire) += amt;
                } else if res == ResourceKind::BatteryPack && b.needs_battery_packs > 0.0 {
                    *b.amount_mut(ResourceKind::BatteryPack) += amt;
                }
            }
        }

        // Deduct in-flight pickups from rejected_resources so multiple workers don't double-evacuate
        for (res, avail) in b.rejected_resources.iter_mut() {
            if let Some(&amt) = in_flight_from_src.get(&(b.entity, *res)) {
                *avail = (*avail - amt).max(0.0);
            }
        }
        b.rejected_resources.retain(|(r, avail)| {
            let min_keep = if b.has_demo || b.removal_marks.contains(*r) {
                0.05
            } else {
                1.0
            };
            *avail >= min_keep
        });

        // Deduct in-flight pickups from producer outputs so multiple transports don't swarm one batch
        match b.kind {
            BuildingKind::Smelter => {
                if let Some(&amt) = in_flight_from_src.get(&(b.entity, ResourceKind::Metal)) {
                    let slot = b.amount_mut(ResourceKind::Metal);
                    *slot = (*slot - amt).max(0.0);
                }
            }
            BuildingKind::RecyclingPlant => {
                for &res in &ResourceKind::ALL {
                    if res != ResourceKind::Scrap
                        && let Some(&amt) = in_flight_from_src.get(&(b.entity, res))
                    {
                        let slot = b.amount_mut(res);
                        *slot = (*slot - amt).max(0.0);
                    }
                }
            }
            BuildingKind::OilRefinery => {
                if let Some(&amt) = in_flight_from_src.get(&(b.entity, ResourceKind::Sulfur)) {
                    let slot = b.amount_mut(ResourceKind::Sulfur);
                    *slot = (*slot - amt).max(0.0);
                }
            }
            BuildingKind::Factory => {
                let req = b.factory_required_inputs();
                for &rk in &ResourceKind::ALL {
                    if !req.contains(rk)
                        && let Some(&amt) = in_flight_from_src.get(&(b.entity, rk))
                    {
                        let slot = b.amount_mut(rk);
                        *slot = (*slot - amt).max(0.0);
                    }
                }
            }
            BuildingKind::ChemicalPlant => {
                let req = b
                    .chemical_recipe
                    .map(|r| r.solid_input_mask())
                    .unwrap_or(ResourceMask::EMPTY);
                for &rk in &ResourceKind::ALL {
                    if !req.contains(rk)
                        && let Some(&amt) = in_flight_from_src.get(&(b.entity, rk))
                    {
                        let slot = b.amount_mut(rk);
                        *slot = (*slot - amt).max(0.0);
                    }
                }
            }
            _ => {}
        }

        // Apply in-flight Tanker Drone fluid reservations
        for (&(src, fl), &amt) in in_flight_fluid_from_src {
            if src == b.entity && b.fluid == Some(fl) {
                b.fluid_amount = (b.fluid_amount - amt).max(0.0);
            }
        }
        for (&(dest, fl), &amt) in in_flight_fluid_to_dest {
            if dest == b.entity {
                match b.kind {
                    BuildingKind::OilRefinery if fl == FluidKind::CrudeOil => {
                        b.refinery_crude_in = (b.refinery_crude_in + amt).min(b.refinery_crude_cap);
                    }
                    BuildingKind::ChemicalPlant
                        if b.chemical_recipe.is_some_and(|r| r.requires_fluid(fl)) =>
                    {
                        b.chem_fluid_in[fl.index()] =
                            (b.chem_fluid_in[fl.index()] + amt).min(b.chem_fluid_in_cap);
                    }
                    BuildingKind::Factory | BuildingKind::StorageTank => {
                        b.fluid = Some(fl);
                        b.fluid_amount = (b.fluid_amount + amt).min(b.fluid_capacity);
                    }
                    _ => {}
                }
            }
        }
    }

    for h in hubs.iter_mut() {
        for (&(dest, res), &amt) in in_flight_to_dest {
            if dest == h.entity {
                if res == ResourceKind::BatteryPack {
                    h.battery_free_space = (h.battery_free_space - amt).max(0.0);
                    h.battery_incoming += amt;
                } else {
                    h.free_space = (h.free_space - amt).max(0.0);
                    if res == ResourceKind::Metal {
                        h.metal_incoming += amt;
                    }
                }
            }
        }
        if let Some(&amt) = in_flight_from_src.get(&(h.entity, ResourceKind::Metal)) {
            h.metal_outgoing += amt;
        }
        if let Some(&amt) = in_flight_from_src.get(&(h.entity, ResourceKind::BatteryPack)) {
            h.battery_outgoing += amt;
        }
        for (res, avail) in h.rejected_resources.iter_mut() {
            if let Some(&amt) = in_flight_from_src.get(&(h.entity, *res)) {
                *avail = (*avail - amt).max(0.0);
            }
        }
        h.rejected_resources.retain(|(_, avail)| *avail >= 0.05);
    }

    for s in sites.iter_mut() {
        if let Some(&amt) = in_flight_to_dest.get(&(s.entity, ResourceKind::Metal)) {
            s.metal_incoming += amt;
        }
        if let Some(&amt) = in_flight_from_src.get(&(s.entity, ResourceKind::Metal)) {
            s.metal_outgoing += amt;
        }
        if let Some(&amt) = in_flight_to_dest.get(&(s.entity, ResourceKind::CopperWire)) {
            s.copper_wire_incoming += amt;
        }
        if let Some(&amt) = in_flight_from_src.get(&(s.entity, ResourceKind::CopperWire)) {
            s.copper_wire_outgoing += amt;
        }
    }

    for p in piles.iter_mut() {
        for &rk in &ResourceKind::ALL {
            if let Some(&amt) = in_flight_from_src.get(&(p.entity, rk)) {
                p.amounts[rk.index()] = (p.amounts[rk.index()] - amt).max(0.0);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_building_snap(
    entity: Entity,
    faction: Faction,
    kind: BuildingKind,
    pos: Vec2,
    radius: f32,
    health: &Health,
    pstatus: &PowerStatus,
    inv: &Inventory,
    demo: Option<&DemolitionOrder>,
    is_paused: bool,
    factory_state: Option<&FactoryState>,
    chemical_state: Option<&ChemicalPlantState>,
    fluid_storage: Option<&FluidStorage>,
    tank_state: Option<&StorageTankState>,
    refinery_state: Option<&OilRefineryState>,
    recycling_state: Option<&RecyclingPlantState>,
    drone_center_state: Option<&DroneCenterState>,
    parking_free: bool,
    parking_allowed: Option<HashSet<DroneKind>>,
    cfg: &GameConfig,
) -> BuildingSnap {
    let stats = kind.stats(cfg);
    let has_demo = demo.is_some();
    let demolition_refund_remaining = demo
        .map(|d| {
            let metal_rem = (stats.metal_cost * cfg.health.demolition_refund_fraction
                - d.refund_extracted)
                .max(0.0);
            let wire_rem = (stats.copper_wire_cost * cfg.health.demolition_refund_fraction
                - d.copper_wire_refund_extracted)
                .max(0.0);
            metal_rem + wire_rem
        })
        .unwrap_or(0.0);
    let mut free_space_by = [0.0_f32; ResourceKind::COUNT];
    let mut rejected_resources = Vec::new();
    let is_storage = matches!(
        kind,
        BuildingKind::Warehouse | BuildingKind::AmmoDepot | BuildingKind::SupplyCache
    );
    let factory_recipe = factory_state.and_then(|fs| fs.effective_recipe());
    let chemical_recipe = chemical_state.and_then(|cs| cs.effective_recipe());
    let needs_metal = factory_recipe
        .map(|r| r.metal_input_needed(cfg))
        .unwrap_or(0.0);
    let needs_copper_wire = factory_recipe
        .map(|r| r.copper_wire_input_needed(cfg))
        .unwrap_or(0.0);
    let needs_armor_plates = factory_recipe
        .map(|r| r.armor_plate_input_needed(cfg))
        .unwrap_or(0.0);
    let needs_battery_packs = factory_recipe
        .map(|r| r.battery_pack_input_needed(cfg))
        .unwrap_or(0.0);
    let needs_lead = factory_recipe
        .map(|r| r.lead_input_needed(cfg))
        .unwrap_or(0.0);
    let needs_gunpowder = factory_recipe
        .map(|r| r.gunpowder_input_needed(cfg))
        .unwrap_or(0.0);
    let needs_sulfuric_acid = factory_recipe
        .map(|r| r.sulfuric_acid_input_needed(cfg))
        .unwrap_or(0.0);
    let needs_diesel = factory_recipe
        .map(|r| r.diesel_input_needed(cfg))
        .unwrap_or(0.0);
    let factory_required = factory_recipe
        .map(|r| r.required_inputs(cfg))
        .unwrap_or(ResourceMask::EMPTY);
    let factory_output = factory_recipe.and_then(|r| r.output_resource());
    let chem_required = chemical_recipe
        .map(|r| r.solid_input_mask())
        .unwrap_or(ResourceMask::EMPTY);
    let chem_output = chemical_recipe.and_then(|r| r.solid_output());
    let (dc_needs_metal, dc_needs_copper_wire) = drone_center_state
        .map(|dc| (dc.needed_metal(cfg), dc.needed_copper_wire(cfg)))
        .unwrap_or((0.0, 0.0));

    for &rk in &ResourceKind::ALL {
        let marked = inv.is_marked_for_removal(rk);
        free_space_by[rk.index()] = if has_demo || marked {
            0.0
        } else if kind == BuildingKind::DroneCenter {
            let need = match rk {
                ResourceKind::Metal => dc_needs_metal,
                ResourceKind::CopperWire => dc_needs_copper_wire,
                _ => 0.0,
            };
            (need - inv.amount(rk)).max(0.0).min(inv.free_space_for(rk))
        } else {
            inv.free_space_for(rk)
        };
        let amt = inv.amount(rk);
        if has_demo || marked {
            if amt > 0.05 {
                rejected_resources.push((rk, amt));
            }
        } else if amt >= 1.0 {
            let rejected_storage = is_storage && !inv.accepts(rk);
            let rejected_factory = kind == BuildingKind::Factory
                && !factory_required.contains(rk)
                && factory_output != Some(rk);
            let rejected_chem = kind == BuildingKind::ChemicalPlant
                && !chem_required.contains(rk)
                && chem_output != Some(rk);
            let rejected_dc = kind == BuildingKind::DroneCenter
                && !matches!(rk, ResourceKind::Metal | ResourceKind::CopperWire);
            if rejected_storage || rejected_factory || rejected_chem || rejected_dc {
                rejected_resources.push((rk, amt));
            }
        }
    }

    let (fluid, fluid_amount, fluid_capacity, fluid_filter) = fluid_storage
        .map(|fs| (fs.fluid, fs.amount, fs.capacity, fs.filter))
        .unwrap_or((None, 0.0, 0.0, None));
    let (fluid_producer_fed, fluid_network_id) = tank_state
        .map(|st| (st.producer_fed, st.connected_network_id))
        .unwrap_or((false, 0));
    let (refinery_crude_in, refinery_crude_cap, refinery_crude_piped, refinery_crude_network_id) =
        refinery_state
            .map(|rs| {
                (
                    rs.crude_in,
                    rs.crude_cap,
                    rs.crude_pipe_connected,
                    rs.crude_network_id,
                )
            })
            .unwrap_or((0.0, 0.0, false, 0));
    let (chem_fluid_in, chem_fluid_in_cap, chem_fluid_piped, chem_fluid_nets) = chemical_state
        .map(|cs| {
            (
                cs.fluid_in,
                cs.fluid_in_cap,
                cs.input_pipes_connected,
                cs.input_network_ids,
            )
        })
        .unwrap_or((
            [0.0; FluidKind::COUNT],
            0.0,
            [false; FluidKind::COUNT],
            [0; FluidKind::COUNT],
        ));

    BuildingSnap {
        entity,
        faction,
        kind,
        pos,
        radius,
        half_extents: kind.half_extents(cfg),
        service_radius: stats.service_radius,
        health: health.current,
        max_health: health.max,
        power_eff: pstatus.efficiency,
        amounts: inv.amounts_array(),
        free_space: if has_demo { 0.0 } else { inv.free_space() },
        free_space_by,
        accepts_mask: inv.effective_allowed_mask(),
        removal_marks: inv.removal_marks,
        transporter_serviced_out: ResourceMask::EMPTY,
        transporter_serviced_in: ResourceMask::EMPTY,
        rejected_resources,
        has_demo,
        demolition_refund_remaining,
        is_paused,
        factory_recipe,
        chemical_recipe,
        needs_metal,
        needs_copper_wire,
        needs_armor_plates,
        needs_battery_packs,
        needs_lead,
        needs_gunpowder,
        needs_sulfuric_acid,
        needs_diesel,
        fluid,
        fluid_amount,
        fluid_capacity,
        fluid_filter,
        fluid_producer_fed,
        fluid_network_id,
        refinery_crude_in,
        refinery_crude_cap,
        refinery_crude_piped,
        refinery_crude_network_id,
        chem_fluid_in,
        chem_fluid_in_cap,
        chem_fluid_piped,
        chem_fluid_nets,
        parking_free,
        parking_allowed,
        recycling_decommission_busy: recycling_state.is_some_and(|rs| rs.decommission_busy()),
        recycling_decommission_needed: recycling_state.is_some_and(|rs| rs.decommission_busy()),
        dc_needs_metal,
        dc_needs_copper_wire,
    }
}
