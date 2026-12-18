use bevy::prelude::*;
use std::collections::HashMap;

use crate::config::BuildingStats;
use crate::domain::health::sanitize_non_neg;
use crate::domain::resources::{ResourceKind, ResourceMask};

/// Threshold below which a fluid volume or oil reservoir is considered empty.
pub const FLUID_EMPTY_EPS: f32 = 0.05;

/// Fluid types carried through Pipes, stored in Storage Tanks / internal fluid tanks,
/// and (for non-water industrial fluids) hauled by Tanker Drones.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum FluidKind {
    Water = 0,
    CrudeOil = 1,
    Diesel = 2,
    SulfuricAcid = 3,
    Brine = 4,
    Ammonia = 5,
    NitricAcid = 6,
}

impl FluidKind {
    pub const COUNT: usize = 7;

    pub const ALL: [FluidKind; Self::COUNT] = [
        FluidKind::Water,
        FluidKind::CrudeOil,
        FluidKind::Diesel,
        FluidKind::SulfuricAcid,
        FluidKind::Brine,
        FluidKind::Ammonia,
        FluidKind::NitricAcid,
    ];

    /// Fluids that a Tanker Drone is capable of transporting (one fluid type at a time).
    pub const TANKER_FLUIDS: [FluidKind; 6] = [
        FluidKind::CrudeOil,
        FluidKind::Diesel,
        FluidKind::SulfuricAcid,
        FluidKind::Brine,
        FluidKind::Ammonia,
        FluidKind::NitricAcid,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    pub fn is_tanker_fluid(self) -> bool {
        matches!(
            self,
            FluidKind::CrudeOil
                | FluidKind::Diesel
                | FluidKind::SulfuricAcid
                | FluidKind::Brine
                | FluidKind::Ammonia
                | FluidKind::NitricAcid
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            FluidKind::Water => "Water",
            FluidKind::CrudeOil => "Crude Oil",
            FluidKind::Diesel => "Diesel",
            FluidKind::SulfuricAcid => "Sulfuric Acid",
            FluidKind::Brine => "Brine",
            FluidKind::Ammonia => "Ammonia",
            FluidKind::NitricAcid => "Nitric Acid",
        }
    }
}

/// Single-fluid storage component used by Storage Tanks, Tanker Drones, and
/// Factory internal fluid storage. Enforces at most one fluid type stored at a time.
#[derive(Component, Clone, Copy, Debug)]
pub struct FluidStorage {
    /// Currently stored fluid type (`None` when empty).
    pub fluid: Option<FluidKind>,
    /// Current volume stored.
    pub amount: f32,
    /// Maximum fluid volume capacity.
    pub capacity: f32,
    /// Optional fluid type filter (`Some(f)` restricts intake exclusively to `f`).
    pub filter: Option<FluidKind>,
    /// When true (spawner test tanks), pulling fluid via `take()` returns the requested amount
    /// without depleting stored volume.
    pub infinite_supply: bool,
}

impl FluidStorage {
    pub fn new(capacity: f32) -> Self {
        Self {
            fluid: None,
            amount: 0.0,
            capacity: sanitize_non_neg(capacity),
            filter: None,
            infinite_supply: false,
        }
    }

    pub fn new_filtered(capacity: f32, filter: Option<FluidKind>) -> Self {
        Self {
            fluid: None,
            amount: 0.0,
            capacity: sanitize_non_neg(capacity),
            filter,
            infinite_supply: false,
        }
    }

    /// The single fluid kind this tank is currently bound to (either by contents or by filter).
    #[inline]
    pub fn bound_fluid(&self) -> Option<FluidKind> {
        if self.amount > FLUID_EMPTY_EPS {
            self.fluid
        } else {
            self.filter
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.amount <= FLUID_EMPTY_EPS || self.fluid.is_none()
    }

    #[inline]
    pub fn amount_of(&self, kind: FluidKind) -> f32 {
        if self.fluid == Some(kind) {
            sanitize_non_neg(self.amount)
        } else {
            0.0
        }
    }

    /// True if this storage can accept `kind` right now (respecting filter and single-fluid rule).
    #[inline]
    pub fn accepts(&self, kind: FluidKind) -> bool {
        if let Some(f) = self.filter
            && f != kind
        {
            return false;
        }
        match self.fluid {
            None => true,
            Some(cur) => cur == kind || self.amount <= FLUID_EMPTY_EPS,
        }
    }

    #[inline]
    pub fn free_space(&self) -> f32 {
        sanitize_non_neg(self.capacity - sanitize_non_neg(self.amount))
    }

    #[inline]
    pub fn free_space_for(&self, kind: FluidKind) -> f32 {
        if self.accepts(kind) {
            self.free_space()
        } else {
            0.0
        }
    }

    /// Adds up to `amount` units of `kind`, respecting filter and single-fluid occupancy.
    pub fn add(&mut self, kind: FluidKind, amount: f32) -> f32 {
        let amt = sanitize_non_neg(amount);
        if amt <= 0.0 || !self.accepts(kind) {
            return 0.0;
        }
        if self.fluid != Some(kind) && self.amount <= FLUID_EMPTY_EPS {
            self.amount = 0.0;
            self.fluid = Some(kind);
        }
        let added = sanitize_non_neg(amt.min(self.free_space()));
        if added > 0.0 {
            self.fluid = Some(kind);
            self.amount = sanitize_non_neg(self.amount + added);
        } else if self.amount <= FLUID_EMPTY_EPS {
            self.fluid = None;
            self.amount = 0.0;
        }
        added
    }

    /// Takes up to `amount` units of `kind`. Clears `fluid` when fully drained
    /// (unless `infinite_supply` is enabled, in which case stored volume does not deplete).
    pub fn take(&mut self, kind: FluidKind, amount: f32) -> f32 {
        let amt = sanitize_non_neg(amount);
        if amt <= 0.0 || self.fluid != Some(kind) {
            return 0.0;
        }
        let avail = sanitize_non_neg(self.amount);
        let taken = sanitize_non_neg(amt.min(avail));
        if taken > 0.0 && !self.infinite_supply {
            self.amount = sanitize_non_neg(avail - taken);
            if self.amount <= 0.001 {
                self.amount = 0.0;
                self.fluid = None;
            }
        }
        taken
    }

    /// Empties all fluid currently stored in this tank.
    pub fn flush(&mut self) {
        self.amount = 0.0;
        self.fluid = None;
    }
}

/// Per-tile component for a 1x1 Oil Well belonging to a clustered, non-contiguous oil field.
/// All `OilWell` tiles with the same `reservoir_id` draw from the same shared `OilReservoir`.
#[derive(Component, Clone, Copy, Debug)]
pub struct OilWell {
    pub reservoir_id: u32,
    pub cell: (i32, i32),
}

/// Shared underground crude oil reservoir tapped by all `OilWell` tiles in a cluster.
#[derive(Clone, Debug)]
pub struct OilReservoir {
    pub id: u32,
    pub remaining: f32,
    pub max_oil: f32,
    pub well_count: usize,
}

impl OilReservoir {
    #[inline]
    pub fn fill_fraction(&self) -> f32 {
        if self.max_oil <= 0.0 {
            0.0
        } else {
            (self.remaining / self.max_oil).clamp(0.0, 1.0)
        }
    }

    #[inline]
    pub fn is_depleted(&self) -> bool {
        self.remaining <= FLUID_EMPTY_EPS
    }

    pub fn extract(&mut self, amount: f32) -> f32 {
        if amount <= 0.0 || self.remaining <= FLUID_EMPTY_EPS {
            return 0.0;
        }
        let taken = amount.min(self.remaining);
        self.remaining = (self.remaining - taken).max(0.0);
        if self.remaining <= FLUID_EMPTY_EPS {
            self.remaining = 0.0;
        }
        taken
    }
}

/// Global registry tracking every shared underground oil reservoir in the current match.
#[derive(Resource, Default, Clone, Debug)]
pub struct OilReservoirs {
    pub reservoirs: HashMap<u32, OilReservoir>,
    pub next_id: u32,
}

impl OilReservoirs {
    pub fn allocate_id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id
    }

    pub fn register(&mut self, reservoir: OilReservoir) {
        self.reservoirs.insert(reservoir.id, reservoir);
    }

    pub fn get(&self, id: u32) -> Option<&OilReservoir> {
        self.reservoirs.get(&id)
    }

    pub fn get_mut(&mut self, id: u32) -> Option<&mut OilReservoir> {
        self.reservoirs.get_mut(&id)
    }

    pub fn extract(&mut self, id: u32, amount: f32) -> f32 {
        self.reservoirs
            .get_mut(&id)
            .map(|r| r.extract(amount))
            .unwrap_or(0.0)
    }

    pub fn total_remaining(&self) -> f32 {
        self.reservoirs.values().map(|r| r.remaining).sum()
    }

    pub fn reset(&mut self) {
        self.reservoirs.clear();
        self.next_id = 0;
    }
}

/// State attached to a `BuildingKind::Pumpjack` (both `ConstructionSite` and completed `Building`).
#[derive(Component, Clone, Copy, Debug)]
pub struct PumpjackState {
    pub cell: (i32, i32),
    pub reservoir_id: u32,
    pub has_oil: bool,
    pub last_pumped_rate: f32,
}

impl PumpjackState {
    pub fn new(cell: (i32, i32), reservoir_id: u32) -> Self {
        Self {
            cell,
            reservoir_id,
            has_oil: true,
            last_pumped_rate: 0.0,
        }
    }
}

/// Live state attached to a completed `BuildingKind::StorageTank`.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct StorageTankState {
    /// True if this tank is currently receiving fluid via pipe from an active producer
    /// (Pumpjack, OilRefinery, ChemicalPlant, or WaterPump) so Tankers treat it as a supply source.
    pub producer_fed: bool,
    /// Pipe network ID(s) touching this tank during the most recent fluid tick (0 if unconnected).
    pub connected_network_id: usize,
}

/// Live fluid & production state attached to a completed `BuildingKind::OilRefinery`.
#[derive(Component, Clone, Copy, Debug)]
pub struct OilRefineryState {
    pub progress: f32,
    /// Internal crude oil input buffer (supplied by Crude Oil pipes or Tanker Drones).
    pub crude_in: f32,
    pub crude_cap: f32,
    /// Internal diesel output manifold (pumped out via separate Diesel pipes into Storage Tanks).
    pub diesel_out: f32,
    pub diesel_cap: f32,
    pub crude_pipe_connected: bool,
    pub diesel_pipe_connected: bool,
    /// Pipe network ID supplying crude oil (0 if none), used so Tankers don't shuttle from the same pipe.
    pub crude_network_id: usize,
}

impl OilRefineryState {
    pub fn new(crude_cap: f32, diesel_cap: f32) -> Self {
        Self {
            progress: 0.0,
            crude_in: 0.0,
            crude_cap: sanitize_non_neg(crude_cap),
            diesel_out: 0.0,
            diesel_cap: sanitize_non_neg(diesel_cap),
            crude_pipe_connected: false,
            diesel_pipe_connected: false,
            crude_network_id: 0,
        }
    }

    #[inline]
    pub fn crude_free_space(&self) -> f32 {
        sanitize_non_neg(self.crude_cap - sanitize_non_neg(self.crude_in))
    }

    pub fn add_crude(&mut self, amount: f32) -> f32 {
        let amt = sanitize_non_neg(amount);
        let added = amt.min(self.crude_free_space());
        if added > 0.0 {
            self.crude_in = sanitize_non_neg(self.crude_in + added);
        }
        added
    }

    pub fn take_diesel(&mut self, amount: f32) -> f32 {
        let amt = sanitize_non_neg(amount);
        let taken = amt.min(sanitize_non_neg(self.diesel_out));
        if taken > 0.0 {
            self.diesel_out = sanitize_non_neg(self.diesel_out - taken);
            if self.diesel_out <= 0.001 {
                self.diesel_out = 0.0;
            }
        }
        taken
    }
}

/// Selectable production recipes inside a `BuildingKind::ChemicalPlant`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ChemicalRecipe {
    SulfuricAcid,
    SodiumHydroxide,
    WoodPulp,
    Ammonia,
    NitricAcid,
    SingleBaseGunpowder,
}

impl ChemicalRecipe {
    pub const ALL: [ChemicalRecipe; 6] = [
        ChemicalRecipe::SulfuricAcid,
        ChemicalRecipe::SodiumHydroxide,
        ChemicalRecipe::WoodPulp,
        ChemicalRecipe::Ammonia,
        ChemicalRecipe::NitricAcid,
        ChemicalRecipe::SingleBaseGunpowder,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ChemicalRecipe::SulfuricAcid => "Sulfuric Acid",
            ChemicalRecipe::SodiumHydroxide => "Sodium Hydroxide",
            ChemicalRecipe::WoodPulp => "Wood Pulp",
            ChemicalRecipe::Ammonia => "Ammonia",
            ChemicalRecipe::NitricAcid => "Nitric Acid",
            ChemicalRecipe::SingleBaseGunpowder => "Single-Base Gunpowder",
        }
    }

    /// Up to 2 fluid inputs required by this chemical recipe.
    pub fn fluid_inputs(self) -> &'static [FluidKind] {
        match self {
            ChemicalRecipe::SulfuricAcid => &[FluidKind::Water],
            ChemicalRecipe::SodiumHydroxide => &[FluidKind::Brine],
            ChemicalRecipe::WoodPulp => &[],
            ChemicalRecipe::Ammonia => &[FluidKind::Water, FluidKind::SulfuricAcid],
            ChemicalRecipe::NitricAcid => &[FluidKind::Ammonia, FluidKind::Water],
            ChemicalRecipe::SingleBaseGunpowder => {
                &[FluidKind::NitricAcid, FluidKind::SulfuricAcid]
            }
        }
    }

    /// Primary fluid input, if any (convenience helper).
    pub fn fluid_input(self) -> Option<FluidKind> {
        self.fluid_inputs().first().copied()
    }

    pub fn requires_fluid(self, kind: FluidKind) -> bool {
        self.fluid_inputs().contains(&kind)
    }

    /// Fluid output produced into connected output pipe / Storage Tank, if any.
    pub fn fluid_output(self) -> Option<FluidKind> {
        match self {
            ChemicalRecipe::SulfuricAcid => Some(FluidKind::SulfuricAcid),
            ChemicalRecipe::Ammonia => Some(FluidKind::Ammonia),
            ChemicalRecipe::NitricAcid => Some(FluidKind::NitricAcid),
            ChemicalRecipe::SodiumHydroxide
            | ChemicalRecipe::WoodPulp
            | ChemicalRecipe::SingleBaseGunpowder => None,
        }
    }

    /// Solid inputs required by this chemical recipe.
    pub fn solid_inputs(self) -> &'static [ResourceKind] {
        match self {
            ChemicalRecipe::SulfuricAcid => &[ResourceKind::Sulfur],
            ChemicalRecipe::SodiumHydroxide => &[],
            ChemicalRecipe::WoodPulp => &[ResourceKind::Wood, ResourceKind::SodiumHydroxide],
            ChemicalRecipe::Ammonia => &[],
            ChemicalRecipe::NitricAcid => &[],
            ChemicalRecipe::SingleBaseGunpowder => &[ResourceKind::WoodPulp],
        }
    }

    /// Bitmask of all solid inputs required by this recipe.
    pub fn solid_input_mask(self) -> ResourceMask {
        ResourceMask::from_slice(self.solid_inputs())
    }

    /// Primary solid input, if any.
    pub fn solid_input(self) -> Option<ResourceKind> {
        self.solid_inputs().first().copied()
    }

    /// Solid output placed into the Chemical Plant's output inventory, if any.
    pub fn solid_output(self) -> Option<ResourceKind> {
        match self {
            ChemicalRecipe::SodiumHydroxide => Some(ResourceKind::SodiumHydroxide),
            ChemicalRecipe::WoodPulp => Some(ResourceKind::WoodPulp),
            ChemicalRecipe::SingleBaseGunpowder => Some(ResourceKind::SingleBaseGunpowder),
            ChemicalRecipe::SulfuricAcid | ChemicalRecipe::Ammonia | ChemicalRecipe::NitricAcid => {
                None
            }
        }
    }
}

/// Live recipe, retooling, and multi-fluid buffer state attached to a completed `BuildingKind::ChemicalPlant`.
#[derive(Component, Clone, Copy, Debug)]
pub struct ChemicalPlantState {
    pub selected: Option<ChemicalRecipe>,
    pub active: Option<ChemicalRecipe>,
    /// Target recipe currently being retooled toward (used to recalc timer if selection changes mid-retool).
    pub switching_to: Option<ChemicalRecipe>,
    /// Remaining retooling downtime (seconds) before `active` switches to `selected`.
    pub switch_timer: f32,
    pub progress: f32,
    /// Per-fluid internal input buffers (indexed by `FluidKind::index()`).
    pub fluid_in: [f32; FluidKind::COUNT],
    pub fluid_in_cap: f32,
    /// Internal output fluid manifold (pumped out via pipe into a Storage Tank).
    pub fluid_out: f32,
    pub fluid_out_kind: Option<FluidKind>,
    pub fluid_out_cap: f32,
    /// Per-fluid pipe connectivity flags for input fluids.
    pub input_pipes_connected: [bool; FluidKind::COUNT],
    /// Per-fluid input pipe network IDs (0 if none), used so Tankers don't shuttle from the same pipe.
    pub input_network_ids: [usize; FluidKind::COUNT],
    pub output_pipe_connected: bool,
}

impl ChemicalPlantState {
    pub fn new(fluid_in_cap: f32, fluid_out_cap: f32) -> Self {
        Self {
            selected: Some(ChemicalRecipe::SulfuricAcid),
            active: Some(ChemicalRecipe::SulfuricAcid),
            switching_to: None,
            switch_timer: 0.0,
            progress: 0.0,
            fluid_in: [0.0; FluidKind::COUNT],
            fluid_in_cap: sanitize_non_neg(fluid_in_cap),
            fluid_out: 0.0,
            fluid_out_kind: Some(FluidKind::SulfuricAcid),
            fluid_out_cap: sanitize_non_neg(fluid_out_cap),
            input_pipes_connected: [false; FluidKind::COUNT],
            input_network_ids: [0; FluidKind::COUNT],
            output_pipe_connected: false,
        }
    }

    pub fn switch_downtime_for(
        from: Option<ChemicalRecipe>,
        to: Option<ChemicalRecipe>,
        stats: &BuildingStats,
    ) -> f32 {
        if from == to || to.is_none() {
            return 0.0;
        }
        stats.switch_downtime.max(0.0)
    }

    #[inline]
    pub fn effective_recipe(&self) -> Option<ChemicalRecipe> {
        self.selected
    }

    #[inline]
    pub fn fluid_in_amount(&self, kind: FluidKind) -> f32 {
        sanitize_non_neg(self.fluid_in[kind.index()])
    }

    #[inline]
    pub fn fluid_in_free_space(&self, kind: FluidKind) -> f32 {
        sanitize_non_neg(self.fluid_in_cap - self.fluid_in_amount(kind))
    }

    pub fn add_fluid_in(&mut self, kind: FluidKind, amount: f32) -> f32 {
        let amt = sanitize_non_neg(amount);
        let added = amt.min(self.fluid_in_free_space(kind));
        if added > 0.0 {
            self.fluid_in[kind.index()] = sanitize_non_neg(self.fluid_in[kind.index()] + added);
        }
        added
    }

    pub fn take_fluid_in(&mut self, kind: FluidKind, amount: f32) -> f32 {
        let amt = sanitize_non_neg(amount);
        let avail = self.fluid_in_amount(kind);
        let taken = amt.min(avail);
        if taken > 0.0 {
            let rem = sanitize_non_neg(avail - taken);
            self.fluid_in[kind.index()] = if rem <= 0.001 { 0.0 } else { rem };
        }
        taken
    }

    /// Clears input fluid buffers not required by `recipe` and flushes output fluid if incompatible.
    pub fn sync_buffers_for_recipe(&mut self, recipe: Option<ChemicalRecipe>) {
        for &fk in &FluidKind::ALL {
            if !recipe.is_some_and(|r| r.requires_fluid(fk)) {
                self.fluid_in[fk.index()] = 0.0;
            }
        }
        let desired_out = recipe.and_then(|r| r.fluid_output());
        if self.fluid_out_kind != desired_out {
            self.fluid_out = 0.0;
            self.fluid_out_kind = desired_out;
        }
    }

    pub fn take_fluid_out(&mut self, amount: f32) -> f32 {
        let amt = sanitize_non_neg(amount);
        let taken = amt.min(sanitize_non_neg(self.fluid_out));
        if taken > 0.0 {
            self.fluid_out = sanitize_non_neg(self.fluid_out - taken);
            if self.fluid_out <= 0.001 {
                self.fluid_out = 0.0;
            }
        }
        taken
    }
}

/// Live state attached to a completed `BuildingKind::FuelingStation`.
/// Tracks the 4 traversable refueling bay slots and Diesel pipe connectivity.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct FuelingStationState {
    /// Up to 4 diesel-powered drones currently occupying the 4 refueling bays.
    pub slots: [Option<Entity>; 4],
    /// True when connected to a Diesel pipe network or adjacent Diesel StorageTank / OilRefinery.
    pub diesel_pipe_connected: bool,
    /// Pipe network ID supplying Diesel (0 if unconnected).
    pub diesel_network_id: usize,
    /// Number of drones actively refueling across the 4 bays during the most recent tick.
    pub active_refueling: usize,
}

impl FuelingStationState {
    pub fn occupied_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }
}
