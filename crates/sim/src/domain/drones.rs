use bevy::prelude::*;
use std::collections::VecDeque;

use crate::config::{DroneStats, GameConfig, WeaponStats};
use crate::domain::faction::{Faction, SizeClass};
use crate::domain::fluids::FluidKind;
use crate::domain::resources::ResourceKind;

/// Ground drone locomotion architecture governing turning and directional movement.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PropulsionKind {
    /// Drives forward and reverse only; can only turn while moving (minimum turning radius).
    Wheeled,
    /// Drives forward and reverse only; can pivot/turn in place.
    Tracked,
    /// Omnidirectional movement (fastest going forward) and can turn in place.
    Legged,
}

impl PropulsionKind {
    pub fn label(self) -> &'static str {
        match self {
            PropulsionKind::Wheeled => "Wheeled",
            PropulsionKind::Tracked => "Tracked",
            PropulsionKind::Legged => "Legged",
        }
    }
}

/// Per-ground-drone heading and velocity state for propulsion-constrained kinematics and
/// predictive unit-unit collision avoidance.
#[derive(Component, Clone, Copy, Debug)]
pub struct UnitKinematics {
    /// Current hull heading angle in radians (`0.0` = +X East).
    pub facing: f32,
    /// Current world-space velocity vector (units/sec).
    pub velocity: Vec2,
    /// Current signed speed along `facing` (positive = forward, negative = reverse;
    /// for Legged drones, stores `velocity.length()`).
    pub forward_speed: f32,
}

impl Default for UnitKinematics {
    fn default() -> Self {
        Self {
            facing: 0.0,
            velocity: Vec2::ZERO,
            forward_speed: 0.0,
        }
    }
}

impl UnitKinematics {
    pub fn facing_for_faction(faction: Faction) -> Self {
        Self {
            facing: match faction {
                Faction::Blue => 0.0,
                Faction::Red => std::f32::consts::PI,
            },
            velocity: Vec2::ZERO,
            forward_speed: 0.0,
        }
    }

    pub fn from_transform(tf: &Transform) -> Self {
        let dir = (tf.rotation * Vec3::X).truncate();
        let facing = if dir.length_squared() > 0.0001 {
            dir.y.atan2(dir.x)
        } else {
            0.0
        };
        Self {
            facing,
            velocity: Vec2::ZERO,
            forward_speed: 0.0,
        }
    }

    #[inline]
    pub fn heading_vec(&self) -> Vec2 {
        Vec2::from_angle(self.facing)
    }

    /// Smoothly brakes velocity toward zero when a unit has no active move target or halts.
    pub fn decelerate_to_stop(&mut self, max_speed: f32, accel_time: f32, dt: f32) {
        if dt <= 0.0 {
            return;
        }
        let decel = (max_speed / accel_time.max(0.05)) * 2.5;
        let step = decel * dt;
        let speed = self.velocity.length();
        if speed <= step {
            self.velocity = Vec2::ZERO;
            self.forward_speed = 0.0;
        } else {
            self.velocity *= (speed - step) / speed;
            if self.forward_speed.abs() <= step {
                self.forward_speed = 0.0;
            } else {
                self.forward_speed -= self.forward_speed.signum() * step;
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum DroneKind {
    Hub,
    Worker,
    Constructor,
    Harvester,
    Miner,
    Transport,
    Repair,
    Supply,
    Hauler,
    Tanker,
    Apc,
    LightCombat,
    Ifv,
    HeavyCombat,
    Artillery,
    Commander,
    Surveillance,
}

impl DroneKind {
    pub const HUB_BUILDABLE: [DroneKind; 1] = [DroneKind::Worker];

    pub const FACTORY_WORKER_DRONES: [DroneKind; 5] = [
        DroneKind::Worker,
        DroneKind::Constructor,
        DroneKind::Harvester,
        DroneKind::Miner,
        DroneKind::Transport,
    ];

    pub const FACTORY_SUPPORT_DRONES: [DroneKind; 5] = [
        DroneKind::Repair,
        DroneKind::Supply,
        DroneKind::Hauler,
        DroneKind::Tanker,
        DroneKind::Apc,
    ];

    pub const FACTORY_COMBAT_DRONES: [DroneKind; 5] = [
        DroneKind::LightCombat,
        DroneKind::Ifv,
        DroneKind::HeavyCombat,
        DroneKind::Artillery,
        DroneKind::Commander,
    ];

    pub const FACTORY_AERIAL_DRONES: [DroneKind; 1] = [DroneKind::Surveillance];

    pub const FACTORY_BUILDABLE: [DroneKind; 16] = [
        DroneKind::Worker,
        DroneKind::Constructor,
        DroneKind::Harvester,
        DroneKind::Miner,
        DroneKind::Transport,
        DroneKind::Repair,
        DroneKind::Supply,
        DroneKind::Hauler,
        DroneKind::Tanker,
        DroneKind::Apc,
        DroneKind::LightCombat,
        DroneKind::Ifv,
        DroneKind::HeavyCombat,
        DroneKind::Artillery,
        DroneKind::Commander,
        DroneKind::Surveillance,
    ];

    pub const WORKER_TYPES: [DroneKind; 10] = [
        DroneKind::Worker,
        DroneKind::Constructor,
        DroneKind::Harvester,
        DroneKind::Miner,
        DroneKind::Transport,
        DroneKind::Repair,
        DroneKind::Supply,
        DroneKind::Hauler,
        DroneKind::Tanker,
        DroneKind::Apc,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DroneKind::Hub => "Hub Drone",
            DroneKind::Worker => "Worker Drone",
            DroneKind::Constructor => "Constructor",
            DroneKind::Harvester => "Harvester",
            DroneKind::Miner => "Miner",
            DroneKind::Transport => "Transport",
            DroneKind::Repair => "Repair Drone",
            DroneKind::Supply => "Supply Drone",
            DroneKind::Hauler => "Hauler",
            DroneKind::Tanker => "Tanker Drone",
            DroneKind::Apc => "APC Drone",
            DroneKind::LightCombat => "Light Combat",
            DroneKind::Ifv => "IFV Drone",
            DroneKind::HeavyCombat => "Heavy Combat",
            DroneKind::Artillery => "Artillery",
            DroneKind::Commander => "Commander",
            DroneKind::Surveillance => "Surveillance Drone",
        }
    }

    pub fn size_class(self) -> SizeClass {
        match self {
            DroneKind::Worker
            | DroneKind::Constructor
            | DroneKind::Harvester
            | DroneKind::Miner
            | DroneKind::Transport
            | DroneKind::LightCombat
            | DroneKind::Surveillance => SizeClass::Small,
            DroneKind::Ifv
            | DroneKind::HeavyCombat
            | DroneKind::Artillery
            | DroneKind::Commander => SizeClass::Medium,
            DroneKind::Repair
            | DroneKind::Supply
            | DroneKind::Hauler
            | DroneKind::Tanker
            | DroneKind::Apc => SizeClass::Large,
            DroneKind::Hub => SizeClass::VeryLarge,
        }
    }

    /// True if this drone is one of the 5 worker-type drones (battery-pack powered).
    pub fn is_worker_class(self) -> bool {
        matches!(
            self,
            DroneKind::Worker
                | DroneKind::Constructor
                | DroneKind::Harvester
                | DroneKind::Miner
                | DroneKind::Transport
        )
    }

    /// Drone cap category for this drone kind (`None` for the Hub, which grants base caps).
    pub fn category(self) -> Option<DroneCategory> {
        match self {
            DroneKind::Hub => None,
            DroneKind::Worker
            | DroneKind::Constructor
            | DroneKind::Harvester
            | DroneKind::Miner
            | DroneKind::Transport => Some(DroneCategory::Worker),
            DroneKind::LightCombat
            | DroneKind::Ifv
            | DroneKind::HeavyCombat
            | DroneKind::Artillery
            | DroneKind::Commander => Some(DroneCategory::Combat),
            DroneKind::Repair
            | DroneKind::Supply
            | DroneKind::Hauler
            | DroneKind::Tanker
            | DroneKind::Apc => Some(DroneCategory::Support),
            DroneKind::Surveillance => Some(DroneCategory::Aerial),
        }
    }

    /// True if this drone is one of the 5 mobile support drones (Diesel-fueled).
    pub fn is_support_drone(self) -> bool {
        matches!(
            self,
            DroneKind::Repair
                | DroneKind::Supply
                | DroneKind::Hauler
                | DroneKind::Tanker
                | DroneKind::Apc
        )
    }

    /// True if this drone is an aerial drone (launches from Launch Stations, ignores obstacles in flight).
    pub fn is_aerial(self) -> bool {
        matches!(self, DroneKind::Surveillance)
    }

    /// True if this drone regains electric power by consuming Battery Packs
    /// (all Worker-class drones, Light Combat drones, and aerial battery-powered drones).
    pub fn uses_battery_packs(self) -> bool {
        self.is_worker_class() || self == DroneKind::LightCombat || self.is_aerial()
    }

    /// True if this drone runs on Diesel fuel (`Fuel` component) instead of electric `Power`:
    /// all Support units and non-light Combat drones (`Ifv`, `HeavyCombat`, `Artillery`, `Commander`).
    pub fn uses_diesel(self) -> bool {
        self.is_support_drone()
            || matches!(
                self,
                DroneKind::Ifv
                    | DroneKind::HeavyCombat
                    | DroneKind::Artillery
                    | DroneKind::Commander
            )
    }

    /// Ground propulsion type for this drone (`None` for aerial drones).
    /// - All worker-type and support drones are `Wheeled`.
    /// - `LightCombat` is `Legged`.
    /// - All other combat drones (and mobile `Hub`) are `Tracked`.
    pub fn propulsion(self) -> Option<PropulsionKind> {
        match self {
            DroneKind::Worker
            | DroneKind::Constructor
            | DroneKind::Harvester
            | DroneKind::Miner
            | DroneKind::Transport
            | DroneKind::Repair
            | DroneKind::Supply
            | DroneKind::Hauler
            | DroneKind::Tanker
            | DroneKind::Apc => Some(PropulsionKind::Wheeled),
            DroneKind::LightCombat => Some(PropulsionKind::Legged),
            DroneKind::Ifv
            | DroneKind::HeavyCombat
            | DroneKind::Artillery
            | DroneKind::Commander
            | DroneKind::Hub => Some(PropulsionKind::Tracked),
            DroneKind::Surveillance => None,
        }
    }

    /// True if this drone is a ground unit (cannot traverse active water tiles).
    pub fn is_ground_unit(self) -> bool {
        match self {
            DroneKind::Hub
            | DroneKind::Worker
            | DroneKind::Constructor
            | DroneKind::Harvester
            | DroneKind::Miner
            | DroneKind::Transport
            | DroneKind::Repair
            | DroneKind::Supply
            | DroneKind::Hauler
            | DroneKind::Tanker
            | DroneKind::Apc
            | DroneKind::LightCombat
            | DroneKind::Ifv
            | DroneKind::HeavyCombat
            | DroneKind::Artillery
            | DroneKind::Commander => true,
            DroneKind::Surveillance => false,
        }
    }

    pub fn is_combat(self) -> bool {
        matches!(
            self,
            DroneKind::LightCombat
                | DroneKind::Ifv
                | DroneKind::HeavyCombat
                | DroneKind::Artillery
                | DroneKind::Commander
        )
    }

    pub fn is_worker(self) -> bool {
        !self.is_combat() && !self.is_aerial() && self != DroneKind::Hub
    }

    pub fn ammo_kind(self) -> Option<ResourceKind> {
        match self {
            DroneKind::LightCombat | DroneKind::Commander => Some(ResourceKind::LightAmmo),
            DroneKind::Ifv | DroneKind::HeavyCombat | DroneKind::Apc => {
                Some(ResourceKind::LightShell)
            }
            DroneKind::Artillery => Some(ResourceKind::ExplodingShell),
            DroneKind::Hub
            | DroneKind::Worker
            | DroneKind::Constructor
            | DroneKind::Harvester
            | DroneKind::Miner
            | DroneKind::Transport
            | DroneKind::Repair
            | DroneKind::Supply
            | DroneKind::Hauler
            | DroneKind::Tanker
            | DroneKind::Surveillance => None,
        }
    }

    pub fn weapon_stats(self, cfg: &GameConfig) -> Option<&WeaponStats> {
        match self {
            DroneKind::LightCombat | DroneKind::Commander => Some(&cfg.weapons.light_gun),
            DroneKind::Ifv | DroneKind::HeavyCombat | DroneKind::Apc => {
                Some(&cfg.weapons.light_cannon)
            }
            DroneKind::Artillery => Some(&cfg.weapons.heavy_cannon),
            DroneKind::Hub
            | DroneKind::Worker
            | DroneKind::Constructor
            | DroneKind::Harvester
            | DroneKind::Miner
            | DroneKind::Transport
            | DroneKind::Repair
            | DroneKind::Supply
            | DroneKind::Hauler
            | DroneKind::Tanker
            | DroneKind::Surveillance => None,
        }
    }

    /// True if this drone kind has the anti-air flag (either on its drone stats or its weapon).
    pub fn is_anti_air(self, cfg: &GameConfig) -> bool {
        self.stats(cfg).anti_air || self.weapon_stats(cfg).is_some_and(|w| w.anti_air)
    }

    pub fn stats(self, cfg: &GameConfig) -> &DroneStats {
        match self {
            DroneKind::Hub => &cfg.drones.hub,
            DroneKind::Worker => &cfg.drones.worker,
            DroneKind::Constructor => &cfg.drones.constructor,
            DroneKind::Harvester => &cfg.drones.harvester,
            DroneKind::Miner => &cfg.drones.miner,
            DroneKind::Transport => &cfg.drones.transport,
            DroneKind::Repair => &cfg.drones.repair,
            DroneKind::Supply => &cfg.drones.supply,
            DroneKind::Hauler => &cfg.drones.hauler,
            DroneKind::Tanker => &cfg.drones.tanker,
            DroneKind::Apc => &cfg.drones.apc,
            DroneKind::LightCombat => &cfg.drones.light_combat,
            DroneKind::Ifv => &cfg.drones.ifv,
            DroneKind::HeavyCombat => &cfg.drones.heavy_combat,
            DroneKind::Artillery => &cfg.drones.artillery,
            DroneKind::Commander => &cfg.drones.commander,
            DroneKind::Surveillance => &cfg.drones.surveillance,
        }
    }
}

/// Manual assignment binding a Transport Drone exclusively to one Transport Line.
/// Only one Transport Drone may be assigned to a given `line_id` at a time.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportAssignment {
    pub line_id: u64,
}

/// Marker present on a Transport Drone while it is physically snapped onto its Transport Line.
/// Rail-snapped drones are unpushable (`inv_mass = 0`) and treated as solid obstacles in `NavGrid`
/// so other drones route smoothly around them instead of ramming and oscillating.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct RailSnapped;

/// Optional manual assignment pinning a Miner or Harvester Drone to a specific resource node.
#[derive(Component, Clone, Copy, Debug)]
pub struct MinerAssignment {
    pub ore_deposit: Entity,
}

/// Optional manual assignment pinning a Worker or Harvester Drone to sort scrap at a specific
/// `BuildingKind::RecyclingPlant` (up to `max_workers` drones per plant).
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecyclingAssignment {
    pub plant: Entity,
}

/// Marker granting unlimited ammo and power (used by the temporary preset-rate spawner AI
/// so enemy combat units operate independently of logistics while economy systems iterate).
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct UnlimitedSupplies;

/// Marker granting unlimited power/fuel (no power or diesel drain and exempt from drone caps),
/// while still consuming ammo normally when attached to combat units.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct UnlimitedPower;

/// Marker exempting spawner-mode drones from Hub/DroneCenter drone caps even when they
/// consume ammo and Diesel fuel normally.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct ExemptFromDroneCap;

/// Optional focus filter for generalist `DroneKind::Worker` drones.
/// When no focus flags are selected (all `false`), all tasks are allowed;
/// selecting one or more flags restricts the Worker to only those categories.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkerFocus {
    pub harvest: bool,
    pub transport: bool,
    pub construction: bool,
}

impl WorkerFocus {
    #[inline]
    pub fn is_all_allowed(&self) -> bool {
        !self.harvest && !self.transport && !self.construction
    }

    #[inline]
    pub fn allows_harvest(&self) -> bool {
        self.is_all_allowed() || self.harvest
    }

    #[inline]
    pub fn allows_transport(&self) -> bool {
        self.is_all_allowed() || self.transport
    }

    #[inline]
    pub fn allows_construction(&self) -> bool {
        self.is_all_allowed() || self.construction
    }
}

#[derive(Component, Clone, Copy, Debug)]
pub struct Drone {
    pub kind: DroneKind,
}

/// World-space half-extents `(half_w, half_h)` for the deployed Hub's tile-aligned footprint.
pub fn hub_half_extents(cfg: &GameConfig) -> Vec2 {
    let g = cfg.map.build_grid_size.max(8.0);
    let gw = cfg.drones.hub.grid_w.max(2);
    let gh = cfg.drones.hub.grid_h.max(2);
    Vec2::new(gw as f32 * g * 0.5, gh as f32 * g * 0.5)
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
            mode: HubMode::Building,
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
    /// Battle group currently being serviced by a Supply Drone so it tops off all eligible
    /// units in that group before leaving or returning to refill.
    pub servicing_bg: Option<u32>,
    /// Last combat unit position serviced by a Supply Drone (local sweep fallback when ungrouped).
    pub last_resupply_pos: Option<Vec2>,
}

impl Default for WorkerTask {
    fn default() -> Self {
        Self {
            state: WorkerBehavior::Idle,
            parked_at: None,
            carrying_unit: None,
            servicing_bg: None,
            last_resupply_pos: None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum WorkerBehavior {
    Idle,
    MovingToPark(Entity),
    Parked(Entity),
    SeekingRecharge(Entity),
    /// Diesel-powered Support drone heading to / occupying one of the 4 refueling bays of a FuelingStation.
    SeekingFuel {
        station: Entity,
        bay: usize,
    },
    // Constructor
    FetchingMetalForBuild {
        source: Entity,
        site: Entity,
    },
    FetchingCopperWireForBuild {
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
    HarvestingWood(Entity),
    DepositingWood(Entity),
    /// Worker or Harvester physically occupying one of the 4 sorting-bay tiles inside a RecyclingPlant.
    SortingScrap {
        plant: Entity,
        slot: usize,
    },
    // Transport & Worker pickup/delivery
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
    /// Free-roaming worker-type drone jettisoning marked-for-removal cargo onto an unoccupied map tile.
    JettisoningCargo {
        cell: (i32, i32),
        pos: Vec2,
        resource: ResourceKind,
    },
    /// Worker Drone pulling manually marked cargo directly out of another drone (e.g. line-bound Transport).
    PickupFromDrone {
        source_drone: Entity,
        dest: Entity,
        resource: ResourceKind,
        amount: f32,
    },
    /// Worker Drone fetching 1 Battery Pack from a storage source to deliver to a low-power worker-type unit.
    FetchingBatteryForWorker {
        source: Entity,
        target: Entity,
    },
    /// Worker Drone carrying a Battery Pack to resupply a low-power worker-type unit (including line Transports).
    DeliveringBatteryToWorker(Entity),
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
    // Tanker drone
    TankerPickup {
        source: Entity,
        dest: Entity,
        fluid: FluidKind,
        amount: f32,
    },
    TankerDeliver {
        dest: Entity,
        fluid: FluidKind,
    },
    /// Tanker drone loading Diesel from a StorageTank to refuel Support/Combat drones in the field.
    TankerLoadFieldDiesel {
        source: Entity,
        target: Entity,
    },
    /// Tanker drone refueling a friendly Diesel-powered Support or Combat unit in the field.
    RefuelingUnit(Entity),
    // APC support drone
    /// APC topping off its defensive Light Shell cannon from a friendly Ammo Depot / Hub.
    ApcRefillAmmo(Entity),
    /// APC staging at base to embark newly produced/spawned Light Combat drones for one BG.
    ApcLoading {
        bg_id: u32,
        pickup_pos: Vec2,
    },
    /// APC ferrying embarked Light Combat drones to their target Battle Group's sector.
    ApcDelivering {
        bg_id: u32,
    },
    /// APC returning to its friendly Hub's general area after dropping off troops.
    ApcReturningToHub,
}

#[derive(Component, Clone, Debug)]
pub struct CombatUnit {
    pub ammo_kind: ResourceKind,
    pub ammo: f32,
    pub max_ammo: f32,
    pub fire_cooldown: f32,
    pub ready_to_deploy: bool,
    /// True once this unit has physically arrived at the active frontline (or its support band).
    /// Newly created / en-route units march toward the frontline without causing existing
    /// frontline units to re-space or shift until they arrive.
    pub on_frontline: bool,
    /// True once this unit has rallied to its Battle Group's Commander and moves as part of the
    /// group formation (newly deployed units rally to the Commander first before joining the formation).
    pub joined_bg_formation: bool,
    /// Squad index (`0..light_squad_count`, up to 8 LCDs per squad) assigned when a Light Combat
    /// drone joins a Battle Group. Squad members hold, march, and mount IFVs together.
    pub squad_id: Option<u8>,
    /// True when a newly deployed Light Combat drone's assigned BG is farther than
    /// `bg_column_min_sectors` away, so it queues for APC ferry pickup instead of walking alone.
    pub awaiting_apc_pickup: bool,
    /// True while this unit is holding position to replenish ammo, battery packs, or power.
    pub resupplying: bool,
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
            on_frontline: false,
            joined_bg_formation: false,
            squad_id: None,
            awaiting_apc_pickup: false,
            resupplying: false,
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

/// Bevy 0.20 Relationship placed on a Light Combat drone while embarked inside an IFV or APC.
/// Automatically maintains the inverse `EmbarkedTroops` component on the carrier entity.
#[derive(Component, Clone, Copy, Debug)]
#[relationship(relationship_target = EmbarkedTroops)]
pub struct EmbarkedIn(pub Entity);

/// Automatically maintained relationship target on an IFV or APC carrying Light Combat drones.
#[derive(Component, Debug, Default)]
#[relationship_target(relationship = EmbarkedIn)]
pub struct EmbarkedTroops(Vec<Entity>);

impl EmbarkedTroops {
    pub fn entities(&self) -> &[Entity] {
        &self.0
    }
}

/// Troop transport metadata attached to `DroneKind::Ifv` and `DroneKind::Apc` carriers.
#[derive(Component, Clone, Debug)]
pub struct TroopCarrier {
    pub capacity: usize,
    /// For IFVs: which BG squad (`0..4`) is paired to mount this IFV during column march.
    pub assigned_squad: Option<u8>,
    /// For APCs: target battle group ID being serviced on the current ferry trip.
    pub ferry_bg: Option<u32>,
    /// For APCs: seconds elapsed since the last passenger boarded while batch-waiting.
    pub load_wait_timer: f32,
    /// For APCs: total seconds spent waiting on the current loading stop (hard timeout cap).
    pub total_wait_timer: f32,
}

impl TroopCarrier {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            assigned_squad: None,
            ferry_bg: None,
            load_wait_timer: 0.0,
            total_wait_timer: 0.0,
        }
    }
}

/// Defensive weapon state for armed Support drones (`DroneKind::Apc`) so they can fire and
/// resupply ammo without being queried as Battle Group `CombatUnit`s.
#[derive(Component, Clone, Debug)]
pub struct MountedWeapon {
    pub ammo_kind: ResourceKind,
    pub ammo: f32,
    pub max_ammo: f32,
    pub fire_cooldown: f32,
}

impl MountedWeapon {
    pub fn new(ammo_kind: ResourceKind, max_ammo: f32) -> Self {
        Self {
            ammo_kind,
            ammo: 0.0,
            max_ammo,
            fire_cooldown: 0.0,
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

/// Bevy 0.20 Relationship placed on a disabled unit while a Hauler is carrying it.
/// Automatically maintains the inverse `Carrying` component on the Hauler entity.
#[derive(Component, Clone, Copy, Debug)]
#[relationship(relationship_target = Carrying)]
pub struct CarriedBy(pub Entity);

/// Automatically maintained relationship target on a Hauler carrying disabled unit(s).
#[derive(Component, Debug, Default)]
#[relationship_target(relationship = CarriedBy)]
pub struct Carrying(Vec<Entity>);

impl Carrying {
    pub fn entities(&self) -> &[Entity] {
        &self.0
    }
}

/// Marker for units/entities that are moving this tick (used for power drain & passing slide).
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct MovementFlag {
    pub moved: bool,
    pub last_moved: bool,
}

impl MovementFlag {
    /// True if the entity moved on this tick or the previous tick (safe across all `SimSet` stages).
    #[inline]
    pub fn is_moving(&self) -> bool {
        self.moved || self.last_moved
    }
}

/// Marker flag indicating a drone or turret is equipped to target and hit aerial drones.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct AntiAir;

/// Marker flag indicating a friendly drone has been ordered to decommission itself at a
/// friendly Recycling Plant's 2x2 decommissioning bay (self-driving if able, otherwise hauled).
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct MarkedForDecommission;

/// True if a drone is healthy, powered/fueled, and uncarried so it can move itself to a
/// Recycling Plant's decommissioning bay without needing a Hauler.
#[inline]
pub fn drone_can_self_decommission(
    health: &crate::domain::health::Health,
    power: Option<&crate::domain::health::Power>,
    fuel: Option<&crate::domain::health::Fuel>,
    carried: Option<&CarriedBy>,
    cfg: &GameConfig,
) -> bool {
    carried.is_none()
        && !health.is_destroyed()
        && !health.is_disabled(&cfg.health)
        && !crate::domain::health::drone_is_offline(power, fuel)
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
    pub can_hit_air: bool,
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
    pub fn next_id(&mut self) -> u64 {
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

/// High-level drone category for independent per-category drone caps and Drone Center modules.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum DroneCategory {
    Worker = 0,
    Combat = 1,
    Support = 2,
    Aerial = 3,
}

impl DroneCategory {
    pub const COUNT: usize = 4;

    pub const ALL: [DroneCategory; Self::COUNT] = [
        DroneCategory::Worker,
        DroneCategory::Combat,
        DroneCategory::Support,
        DroneCategory::Aerial,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    pub fn label(self) -> &'static str {
        match self {
            DroneCategory::Worker => "Worker",
            DroneCategory::Combat => "Combat",
            DroneCategory::Support => "Support",
            DroneCategory::Aerial => "Aerial",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            DroneCategory::Worker => "W",
            DroneCategory::Combat => "C",
            DroneCategory::Support => "S",
            DroneCategory::Aerial => "A",
        }
    }
}

/// Marker component attached to drones that are currently rendered disabled because their faction
/// exceeds the drone cap for their category. Automatically cleared once the cap is raised again.
#[derive(Component, Clone, Copy, Default, Debug)]
pub struct OverCapDisabled;

/// Dynamic per-faction, per-category drone cap & count tracker.
/// Caps can be expanded or reduced dynamically via Hubs, Drone Center modules, or explicit modifiers.
#[derive(Resource, Clone, Debug, Default)]
pub struct DroneCapState {
    pub blue_used: [usize; DroneCategory::COUNT],
    pub blue_active: [usize; DroneCategory::COUNT],
    pub blue_cap: [usize; DroneCategory::COUNT],
    pub blue_modifier: [i32; DroneCategory::COUNT],
    pub red_used: [usize; DroneCategory::COUNT],
    pub red_active: [usize; DroneCategory::COUNT],
    pub red_cap: [usize; DroneCategory::COUNT],
    pub red_modifier: [i32; DroneCategory::COUNT],
}

impl DroneCapState {
    #[inline]
    pub fn used(&self, faction: crate::domain::Faction, cat: DroneCategory) -> usize {
        match faction {
            crate::domain::Faction::Blue => self.blue_used[cat.index()],
            crate::domain::Faction::Red => self.red_used[cat.index()],
        }
    }

    #[inline]
    pub fn active(&self, faction: crate::domain::Faction, cat: DroneCategory) -> usize {
        match faction {
            crate::domain::Faction::Blue => self.blue_active[cat.index()],
            crate::domain::Faction::Red => self.red_active[cat.index()],
        }
    }

    #[inline]
    pub fn cap(&self, faction: crate::domain::Faction, cat: DroneCategory) -> usize {
        match faction {
            crate::domain::Faction::Blue => self.blue_cap[cat.index()],
            crate::domain::Faction::Red => self.red_cap[cat.index()],
        }
    }

    #[inline]
    pub fn has_room(&self, faction: crate::domain::Faction, cat: DroneCategory) -> bool {
        self.used(faction, cat) < self.cap(faction, cat)
    }

    #[inline]
    pub fn has_room_for_kind(&self, faction: crate::domain::Faction, kind: DroneKind) -> bool {
        match kind.category() {
            Some(cat) => self.has_room(faction, cat),
            None => true,
        }
    }

    #[inline]
    pub fn is_over_cap(&self, faction: crate::domain::Faction, cat: DroneCategory) -> bool {
        self.used(faction, cat) > self.cap(faction, cat)
    }

    /// Dynamically adds or subtracts from a faction's category cap (takes effect immediately and
    /// persists across recalculations until reversed or match reset).
    pub fn add_modifier(
        &mut self,
        faction: crate::domain::Faction,
        cat: DroneCategory,
        delta: i32,
    ) {
        let slot = match faction {
            crate::domain::Faction::Blue => &mut self.blue_modifier[cat.index()],
            crate::domain::Faction::Red => &mut self.red_modifier[cat.index()],
        };
        *slot = slot.saturating_add(delta);
        let cap_slot = match faction {
            crate::domain::Faction::Blue => &mut self.blue_cap[cat.index()],
            crate::domain::Faction::Red => &mut self.red_cap[cat.index()],
        };
        *cap_slot = (*cap_slot as i32 + delta).max(0) as usize;
    }

    /// Immediately increments `used` when a Hub or Factory spawns a drone mid-tick so multiple
    /// producers cannot exceed the cap simultaneously on the same tick.
    pub fn reserve_spawn(&mut self, faction: crate::domain::Faction, kind: DroneKind) {
        if let Some(cat) = kind.category() {
            match faction {
                crate::domain::Faction::Blue => self.blue_used[cat.index()] += 1,
                crate::domain::Faction::Red => self.red_used[cat.index()] += 1,
            }
        }
    }
}

/// Per-battle-group movement stance controlling whether a battle group holds its assigned
/// Hold sector line or retreats to its Retreat line / Hub. Advancing is performed by choosing
/// a new Hold sector line.
#[derive(serde::Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum MovementStance {
    /// Hold the assigned Hold sector line (or Hub defense perimeter if unset).
    #[default]
    Hold,
    /// Coordinated withdrawal to the Retreat sector line (or back to Hub if unset).
    Retreat,
}

impl MovementStance {
    pub const ALL: [MovementStance; 2] = [MovementStance::Hold, MovementStance::Retreat];

    pub fn label(self) -> &'static str {
        match self {
            Self::Hold => "Hold",
            Self::Retreat => "Retreat",
        }
    }
}
