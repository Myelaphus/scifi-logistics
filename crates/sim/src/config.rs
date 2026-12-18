use bevy::prelude::*;
use serde::Deserialize;
use std::fs;
use std::path::Path;

#[derive(Resource, Deserialize, Clone, Debug)]
pub struct GameConfig {
    pub map: MapConfig,
    pub camera: CameraConfig,
    pub fog_of_war: FogConfig,
    pub territory: TerritoryConfig,
    #[serde(default)]
    pub terrain_speed: TerrainSpeedConfig,
    #[serde(default)]
    pub battle_groups: BattleGroupsConfig,
    pub logistics: LogisticsConfig,
    pub power: PowerConfig,
    pub health: HealthConfig,
    pub buildings: BuildingsConfig,
    #[serde(default)]
    pub drone_caps: DroneCapsConfig,
    pub drones: DronesConfig,
    pub weapons: WeaponsConfig,
    pub enemy_ai: EnemyAiConfig,
    #[serde(default)]
    pub perf: PerfConfig,
}

impl GameConfig {
    pub fn try_load_from_disk() -> Result<Self, String> {
        let local = Path::new("config.toml");
        let path = if local.exists() {
            local.to_path_buf()
        } else {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config.toml")
        };
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("Failed to read config.toml from {}: {e}", path.display()))?;
        toml::from_str(&raw).map_err(|e| format!("Failed to parse config.toml: {e}"))
    }

    pub fn load_from_disk() -> Self {
        Self::try_load_from_disk().unwrap_or_else(|e| panic!("{e}"))
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct MapConfig {
    pub width: f32,
    pub height: f32,
    pub ground_color: [f32; 3],
    pub start_x_offset: f32,
    pub starting_scrap_min_dist: f32,
    pub starting_scrap_max_dist: f32,
    pub starting_scrap_tiles_min: usize,
    pub starting_scrap_tiles_max: usize,
    pub starting_scrap_amount: f32,
    pub extra_scrap_heaps: usize,
    pub extra_scrap_tiles_min: usize,
    pub extra_scrap_tiles_max: usize,
    pub extra_scrap_amount: f32,
    pub scrap_heap_radius: f32,
    pub extra_ore_deposits: usize,
    pub extra_ore_tiles_min: usize,
    pub extra_ore_tiles_max: usize,
    pub extra_ore_amount: f32,
    pub ore_deposit_radius: f32,
    pub starting_forest_min_dist: f32,
    pub starting_forest_max_dist: f32,
    pub starting_forest_tiles_min: usize,
    pub starting_forest_tiles_max: usize,
    pub forest_patches: usize,
    pub forest_tiles_min: usize,
    pub forest_tiles_max: usize,
    pub forest_tile_wood: f32,
    pub forest_tile_radius: f32,
    pub starting_water_min_dist: f32,
    pub starting_water_max_dist: f32,
    pub starting_water_tiles_min: usize,
    pub starting_water_tiles_max: usize,
    pub starting_water_per_tile: f32,
    pub water_bodies: usize,
    pub water_tiles_min: usize,
    pub water_tiles_max: usize,
    pub water_per_tile: f32,
    #[serde(default = "default_rivers_enabled")]
    pub rivers_enabled: bool,
    #[serde(default = "default_river_spawn_chance")]
    pub river_spawn_chance: f32,
    #[serde(default = "default_rivers_min")]
    pub rivers_min: usize,
    #[serde(default = "default_rivers_max")]
    pub rivers_max: usize,
    #[serde(default = "default_river_half_width_min")]
    pub river_half_width_min: f32,
    #[serde(default = "default_river_half_width_max")]
    pub river_half_width_max: f32,
    #[serde(default = "default_river_crossings_min")]
    pub river_crossings_min: usize,
    #[serde(default = "default_river_crossings_max")]
    pub river_crossings_max: usize,
    #[serde(default = "default_river_crossing_length_tiles")]
    pub river_crossing_length_tiles: usize,
    #[serde(default = "default_river_water_per_tile")]
    pub river_water_per_tile: f32,
    #[serde(default = "default_cliffs_enabled")]
    pub cliffs_enabled: bool,
    #[serde(default = "default_cliff_spawn_chance")]
    pub cliff_spawn_chance: f32,
    #[serde(default = "default_cliff_max_tiers")]
    pub cliff_max_tiers: u8,
    #[serde(default = "default_cliff_coverage")]
    pub cliff_coverage: f32,
    #[serde(default = "default_cliff_ramp_width_tiles")]
    pub cliff_ramp_width_tiles: usize,
    #[serde(default = "default_cliff_ramps_per_plateau_min")]
    pub cliff_ramps_per_plateau_min: usize,
    #[serde(default = "default_cliff_ramps_per_plateau_max")]
    pub cliff_ramps_per_plateau_max: usize,
    #[serde(default = "default_cliff_min_hub_dist")]
    pub cliff_min_hub_dist: f32,
    pub oil_patches: usize,
    pub oil_min_start_dist: f32,
    pub oil_wells_per_patch_min: usize,
    pub oil_wells_per_patch_max: usize,
    pub oil_per_well: f32,
    pub oil_well_radius: f32,
    pub build_grid_size: f32,
}

fn default_rivers_enabled() -> bool {
    true
}
fn default_river_spawn_chance() -> f32 {
    0.75
}
fn default_rivers_min() -> usize {
    1
}
fn default_rivers_max() -> usize {
    2
}
fn default_river_half_width_min() -> f32 {
    0.85
}
fn default_river_half_width_max() -> f32 {
    2.3
}
fn default_river_crossings_min() -> usize {
    0
}
fn default_river_crossings_max() -> usize {
    2
}
fn default_river_crossing_length_tiles() -> usize {
    3
}
fn default_river_water_per_tile() -> f32 {
    500.0
}
fn default_cliffs_enabled() -> bool {
    true
}
fn default_cliff_spawn_chance() -> f32 {
    0.70
}
fn default_cliff_max_tiers() -> u8 {
    2
}
fn default_cliff_coverage() -> f32 {
    0.045
}
fn default_cliff_ramp_width_tiles() -> usize {
    3
}
fn default_cliff_ramps_per_plateau_min() -> usize {
    2
}
fn default_cliff_ramps_per_plateau_max() -> usize {
    5
}
fn default_cliff_min_hub_dist() -> f32 {
    1100.0
}

#[derive(Deserialize, Clone, Debug)]
pub struct CameraConfig {
    pub pan_speed: f32,
    pub zoom_speed: f32,
    pub pixel_scroll_divisor: f32,
    pub zoom_smoothing: f32,
    pub min_zoom: f32,
    pub max_zoom: f32,
    pub initial_zoom: f32,
}

#[derive(Deserialize, Clone, Debug)]
pub struct FogConfig {
    pub cell_size: f32,
    pub update_interval: f32,
}

#[derive(Deserialize, Clone, Debug)]
pub struct TerritoryConfig {
    pub cell_size: f32,
    pub update_interval: f32,
    pub hub_initial_radius: f32,
    #[allow(dead_code)]
    pub hub_exertion: f32,
    pub light_drone_exertion: f32,
    pub light_drone_exertion_radius: f32,
    pub light_perimeter_spacing: f32,
    #[serde(default = "default_ifv_offset_behind")]
    pub ifv_offset_behind: f32,
    pub heavy_offset_behind: f32,
    pub artillery_offset_behind: f32,
    #[serde(default = "default_commander_behind_artillery")]
    pub commander_behind_artillery: f32,
    pub retreat_pressure_ratio: f32,
    pub retreat_distance: f32,
    pub retreat_duration: f32,
    pub trench_search_radius: f32,
    pub pocket_decay_time: f32,
    #[serde(default = "default_sector_grid_cols")]
    pub sector_grid_cols: usize,
    #[serde(default = "default_sector_grid_rows")]
    pub sector_grid_rows: usize,
    #[serde(default = "default_bg_column_min_sectors")]
    pub bg_column_min_sectors: usize,
}

fn default_sector_grid_cols() -> usize {
    26
}
fn default_sector_grid_rows() -> usize {
    13
}
fn default_bg_column_min_sectors() -> usize {
    3
}
fn default_commander_behind_artillery() -> f32 {
    74.0
}
fn default_ifv_offset_behind() -> f32 {
    66.0
}

#[derive(Deserialize, Clone, Debug)]
pub struct TerrainSpeedConfig {
    pub default_mult: f32,
    pub road_mult: f32,
    pub cliff_ramp_mult: f32,
    pub river_crossing_mult: f32,
}

impl Default for TerrainSpeedConfig {
    fn default() -> Self {
        Self {
            default_mult: 0.75,
            road_mult: 1.00,
            cliff_ramp_mult: 0.50,
            river_crossing_mult: 0.25,
        }
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct LogisticsConfig {
    pub transfer_rate: f32,
}

#[derive(Deserialize, Clone, Debug)]
pub struct PowerConfig {
    pub worker_recharge_threshold: f32,
    pub return_power_safety_margin: f32,
    pub support_return_reserve_fraction: f32,
    pub hub_service_radius: f32,
}

#[derive(Deserialize, Clone, Debug)]
pub struct HealthConfig {
    pub minor_threshold: f32,
    pub moderate_threshold: f32,
    pub heavy_threshold: f32,
    pub minor_combat_mult: f32,
    pub minor_mobility_mult: f32,
    pub moderate_combat_mult: f32,
    pub moderate_mobility_mult: f32,
    pub building_heavy_damage_prod_mult: f32,
    pub demolition_refund_fraction: f32,
    pub demolition_time: f32,
    #[serde(default = "default_wreckage_metal_min")]
    pub wreckage_metal_min_frac: f32,
    #[serde(default = "default_wreckage_metal_max")]
    pub wreckage_metal_max_frac: f32,
    #[serde(default = "default_wreckage_battery_chance")]
    pub wreckage_battery_chance: f32,
    #[serde(default = "default_wreckage_other_chance")]
    pub wreckage_other_resource_chance: f32,
    #[serde(default = "default_wreckage_inv_keep")]
    pub wreckage_inventory_keep_chance: f32,
    #[serde(default = "default_wreckage_merge_radius")]
    pub wreckage_merge_radius: f32,
    #[serde(default = "default_wreckage_merge_threshold")]
    pub wreckage_merge_threshold: usize,
}

fn default_wreckage_metal_min() -> f32 {
    0.25
}
fn default_wreckage_metal_max() -> f32 {
    0.50
}
fn default_wreckage_battery_chance() -> f32 {
    0.22
}
fn default_wreckage_other_chance() -> f32 {
    0.35
}
fn default_wreckage_inv_keep() -> f32 {
    0.50
}
fn default_wreckage_merge_radius() -> f32 {
    40.0
}
fn default_wreckage_merge_threshold() -> usize {
    3
}

fn default_grid_dim() -> u32 {
    1
}

#[derive(Deserialize, Clone, Debug)]
pub struct BuildingStats {
    pub metal_cost: f32,
    #[serde(default)]
    pub copper_wire_cost: f32,
    pub build_time: f32,
    pub max_health: f32,
    pub storage_capacity: f32,
    #[serde(default)]
    pub input_capacity: f32,
    #[serde(default)]
    pub output_capacity: f32,
    pub power_draw: f32,
    #[serde(default = "default_grid_dim")]
    pub grid_w: u32,
    #[serde(default = "default_grid_dim")]
    pub grid_h: u32,
    pub radius: f32,
    pub vision_radius: f32,
    pub service_radius: f32,
    pub production_time: f32,
    #[serde(default)]
    pub ore_per_batch: f32,
    #[serde(default)]
    pub scrap_per_batch: f32,
    #[serde(default)]
    pub metal_chance: f32,
    #[serde(default)]
    pub battery_pack_chance: f32,
    #[serde(default)]
    pub light_ammo_chance: f32,
    #[serde(default)]
    pub copper_wire_chance: f32,
    #[serde(default)]
    pub lead_chance: f32,
    #[serde(default)]
    pub max_workers: usize,
    #[serde(default)]
    pub worker_sort_mult: f32,
    #[serde(default)]
    pub harvester_sort_mult: f32,
    #[serde(default)]
    pub sort_power_drain: f32,
    #[serde(default)]
    pub decommission_time: f32,
    #[serde(default)]
    pub decommission_healthy_recovery: f32,
    #[serde(default)]
    pub decommission_disabled_recovery: f32,
    #[serde(default)]
    pub decommission_enemy_recovery: f32,
    #[serde(default)]
    pub metal_per_batch: f32,
    #[serde(default)]
    pub light_ammo_gunpowder_per_batch: f32,
    #[serde(default)]
    pub ammo_per_batch: f32,
    #[serde(default)]
    pub armor_plate_time: f32,
    #[serde(default)]
    pub armor_plate_metal_per_batch: f32,
    #[serde(default)]
    pub armor_plate_per_batch: f32,
    #[serde(default)]
    pub fluid_capacity: f32,
    #[serde(default)]
    pub battery_pack_time: f32,
    #[serde(default)]
    pub battery_pack_lead_per_batch: f32,
    #[serde(default)]
    pub battery_pack_acid_per_batch: f32,
    #[serde(default)]
    pub battery_pack_per_batch: f32,
    #[serde(default)]
    pub crude_per_batch: f32,
    #[serde(default)]
    pub diesel_per_batch: f32,
    #[serde(default)]
    pub sulfur_per_batch: f32,
    #[serde(default)]
    pub water_per_batch: f32,
    #[serde(default)]
    pub sulfuric_acid_per_batch: f32,
    #[serde(default)]
    pub naoh_brine_per_batch: f32,
    #[serde(default)]
    pub naoh_per_batch: f32,
    #[serde(default)]
    pub wood_pulp_wood_per_batch: f32,
    #[serde(default)]
    pub wood_pulp_naoh_per_batch: f32,
    #[serde(default)]
    pub wood_pulp_per_batch: f32,
    #[serde(default)]
    pub ammonia_water_per_batch: f32,
    #[serde(default)]
    pub ammonia_acid_per_batch: f32,
    #[serde(default)]
    pub ammonia_per_batch: f32,
    #[serde(default)]
    pub nitric_acid_ammonia_per_batch: f32,
    #[serde(default)]
    pub nitric_acid_water_per_batch: f32,
    #[serde(default)]
    pub nitric_acid_per_batch: f32,
    #[serde(default)]
    pub gunpowder_pulp_per_batch: f32,
    #[serde(default)]
    pub gunpowder_nitric_per_batch: f32,
    #[serde(default)]
    pub gunpowder_sulfuric_per_batch: f32,
    #[serde(default)]
    pub gunpowder_per_batch: f32,
    #[serde(default)]
    pub switch_downtime: f32,
    #[serde(default)]
    pub section_switch_downtime: f32,
    #[serde(default)]
    pub power_output: f32,
    #[serde(default)]
    pub fuel_consumption_rate: f32,
    #[serde(default)]
    pub water_consumption_rate: f32,
    #[serde(default)]
    pub brine_output_rate: f32,
    #[serde(default)]
    pub pump_rate: f32,
    #[serde(default)]
    pub wire_max_distance: f32,
    #[serde(default)]
    pub recharge_rate: f32,
    #[serde(default)]
    pub repair_rate: f32,
    #[serde(default)]
    pub metal_per_hp: f32,
    #[serde(default)]
    pub transfer_rate: f32,
    #[serde(default)]
    pub max_simultaneous_drones: usize,
    #[serde(default)]
    pub parking_capacity: usize,
    #[serde(default)]
    pub max_occupancy: usize,
    #[serde(default)]
    pub direct_cover_reduction: f32,
    #[serde(default)]
    pub indirect_cover_reduction: f32,
    /// True if this structure/turret can target and hit aerial drones.
    #[serde(default)]
    pub anti_air: bool,
    /// Drone Center customizable module construction/demolition parameters.
    #[serde(default)]
    pub module_metal_cost: f32,
    #[serde(default)]
    pub module_copper_wire_cost: f32,
    #[serde(default)]
    pub module_build_time: f32,
    #[serde(default)]
    pub module_demolish_time: f32,
    #[serde(default)]
    pub module_refund_fraction: f32,
    #[serde(default)]
    pub module_power_draw: f32,
}

#[derive(Deserialize, Clone, Debug)]
pub struct DroneCapsConfig {
    pub hub_worker: usize,
    pub hub_combat: usize,
    pub hub_support: usize,
    pub hub_aerial: usize,
    pub module_worker_bonus: usize,
    pub module_support_bonus: usize,
    pub module_aerial_bonus: usize,
    pub module_combat_bonus: usize,
}

impl Default for DroneCapsConfig {
    fn default() -> Self {
        Self {
            hub_worker: 10,
            hub_combat: 20,
            hub_support: 5,
            hub_aerial: 6,
            module_worker_bonus: 10,
            module_support_bonus: 10,
            module_aerial_bonus: 10,
            module_combat_bonus: 20,
        }
    }
}

impl DroneCapsConfig {
    #[inline]
    pub fn hub_base(&self, category: crate::domain::DroneCategory) -> usize {
        match category {
            crate::domain::DroneCategory::Worker => self.hub_worker,
            crate::domain::DroneCategory::Combat => self.hub_combat,
            crate::domain::DroneCategory::Support => self.hub_support,
            crate::domain::DroneCategory::Aerial => self.hub_aerial,
        }
    }

    #[inline]
    pub fn module_bonus(&self, category: crate::domain::DroneCategory) -> usize {
        match category {
            crate::domain::DroneCategory::Worker => self.module_worker_bonus,
            crate::domain::DroneCategory::Combat => self.module_combat_bonus,
            crate::domain::DroneCategory::Support => self.module_support_bonus,
            crate::domain::DroneCategory::Aerial => self.module_aerial_bonus,
        }
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct BuildingsConfig {
    pub warehouse: BuildingStats,
    pub supply_cache: BuildingStats,
    pub smelter: BuildingStats,
    pub recycling_plant: BuildingStats,
    pub factory: BuildingStats,
    pub power_plant: BuildingStats,
    pub water_pump: BuildingStats,
    pub pipe: BuildingStats,
    pub power_pole: BuildingStats,
    pub repair_station: BuildingStats,
    pub ammo_depot: BuildingStats,
    pub parking_station: BuildingStats,
    pub trench: BuildingStats,
    pub transport_line: BuildingStats,
    pub pumpjack: BuildingStats,
    pub storage_tank: BuildingStats,
    pub oil_refinery: BuildingStats,
    pub chemical_plant: BuildingStats,
    pub fueling_station: BuildingStats,
    pub launch_station: BuildingStats,
    pub drone_center: BuildingStats,
    pub road: BuildingStats,
}

#[derive(Deserialize, Clone, Debug)]
pub struct DroneStats {
    pub speed: f32,
    pub max_health: f32,
    pub max_power: f32,
    pub move_power_drain: f32,
    pub idle_power_drain: f32,
    pub vision_radius: f32,
    pub metal_cost: f32,
    #[serde(default)]
    pub copper_wire_cost: f32,
    #[serde(default)]
    pub armor_plate_cost: f32,
    #[serde(default)]
    pub battery_pack_cost: f32,
    #[serde(default)]
    pub diesel_cost: f32,
    pub build_time: f32,
    pub storage_capacity: f32,
    #[serde(default)]
    pub fluid_capacity: f32,
    #[serde(default)]
    pub battery_pack_capacity: f32,
    #[serde(default)]
    pub grid_w: u32,
    #[serde(default)]
    pub grid_h: u32,
    pub body_radius: f32,
    #[serde(default)]
    pub starting_metal: f32,
    #[serde(default)]
    pub starting_battery_packs: f32,
    #[serde(default)]
    pub starting_light_ammo: f32,
    #[serde(default)]
    pub starting_copper_wire: f32,
    #[serde(default)]
    pub hub_build_time_mult: f32,
    #[serde(default)]
    pub build_power_drain: f32,
    #[serde(default)]
    pub build_speed_mult: f32,
    #[serde(default)]
    pub scrap_rate: f32,
    #[serde(default)]
    pub wood_rate: f32,
    #[serde(default)]
    pub mine_rate: f32,
    #[serde(default)]
    pub service_radius: f32,
    #[serde(default)]
    pub service_rate: f32,
    #[serde(default)]
    pub metal_per_hp: f32,
    #[serde(default)]
    pub power_per_hp: f32,
    #[serde(default)]
    pub max_simultaneous_targets: usize,
    #[serde(default)]
    pub carry_speed_mult: f32,
    #[serde(default)]
    pub surveil_orbit_radius: f32,
    /// True if this drone has the anti-air capability flag (can target and hit aerial drones).
    #[serde(default)]
    pub anti_air: bool,
    /// Maximum number of Light Combat Drones carried simultaneously (IFV / APC).
    #[serde(default)]
    pub troop_capacity: usize,
    /// Seconds an APC waits after boarding for additional LCDs destined for the same BG.
    #[serde(default = "default_apc_batch_wait_secs")]
    pub apc_batch_wait_secs: f32,
    /// Hard upper bound (seconds) an APC waits before departing with current passengers.
    #[serde(default = "default_apc_max_wait_secs")]
    pub apc_max_wait_secs: f32,
    /// Unit mass for collision push hierarchy (lighter units cannot push heavier units).
    #[serde(default = "default_drone_mass")]
    pub mass: f32,
    /// Seconds required to accelerate from standstill to top speed.
    #[serde(default = "default_drone_accel_time")]
    pub accel_time: f32,
    /// Maximum angular turn rate (radians/sec).
    #[serde(default = "default_drone_turn_rate")]
    pub turn_rate: f32,
    /// Minimum turning radius (world units) for Wheeled drones turning while moving.
    #[serde(default = "default_drone_min_turn_radius")]
    pub min_turn_radius: f32,
    /// Fraction of max forward speed when reversing (0.0..1.0).
    #[serde(default = "default_reverse_speed_mult")]
    pub reverse_speed_mult: f32,
    /// Fraction of max forward speed when Legged drones strafe sideways (0.0..1.0).
    #[serde(default = "default_strafe_speed_mult")]
    pub strafe_speed_mult: f32,
}

fn default_apc_batch_wait_secs() -> f32 {
    6.0
}
fn default_apc_max_wait_secs() -> f32 {
    16.0
}
fn default_drone_mass() -> f32 {
    1.5
}
fn default_drone_accel_time() -> f32 {
    0.75
}
fn default_drone_turn_rate() -> f32 {
    3.0
}
fn default_drone_min_turn_radius() -> f32 {
    24.0
}
fn default_reverse_speed_mult() -> f32 {
    0.55
}
fn default_strafe_speed_mult() -> f32 {
    0.75
}

#[derive(Deserialize, Clone, Debug)]
pub struct DronesConfig {
    pub hub: DroneStats,
    pub worker: DroneStats,
    pub constructor: DroneStats,
    pub harvester: DroneStats,
    pub miner: DroneStats,
    pub transport: DroneStats,
    pub repair: DroneStats,
    pub supply: DroneStats,
    pub hauler: DroneStats,
    pub tanker: DroneStats,
    pub apc: DroneStats,
    pub light_combat: DroneStats,
    pub ifv: DroneStats,
    pub heavy_combat: DroneStats,
    pub artillery: DroneStats,
    pub commander: DroneStats,
    pub surveillance: DroneStats,
}

#[derive(Deserialize, Clone, Debug)]
pub struct WeaponStats {
    pub damage: f32,
    pub range: f32,
    pub fire_rate: f32,
    pub accuracy: f32,
    pub projectile_speed: f32,
    pub projectile_size: f32,
    pub explosion_radius: f32,
    pub combat_wear_per_shot: f32,
    /// True if projectiles/targeting from this weapon can engage aerial drones.
    #[serde(default)]
    pub anti_air: bool,
}

#[derive(Deserialize, Clone, Debug)]
pub struct WeaponsConfig {
    pub light_gun: WeaponStats,
    #[allow(dead_code)]
    pub heavy_gun: WeaponStats,
    pub light_cannon: WeaponStats,
    pub heavy_cannon: WeaponStats,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum EnemyAiMode {
    Disabled,
    #[default]
    Spawner,
    FullEconomy,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum EnemyAiDifficulty {
    Easy,
    Medium,
    #[default]
    Hard,
}

impl EnemyAiDifficulty {
    pub fn label(self) -> &'static str {
        match self {
            Self::Easy => "Easy",
            Self::Medium => "Med",
            Self::Hard => "Hard",
        }
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct SpawnerPresetConfig {
    pub grace_period_secs: f32,
    #[serde(default = "default_commander_interval_secs")]
    pub commander_interval_secs: f32,
    pub light_interval_secs: f32,
    #[serde(default = "default_ifv_unlock_secs")]
    pub ifv_unlock_secs: f32,
    #[serde(default = "default_ifv_interval_secs")]
    pub ifv_interval_secs: f32,
    pub heavy_unlock_secs: f32,
    pub heavy_interval_secs: f32,
    pub artillery_unlock_secs: f32,
    pub artillery_interval_secs: f32,
    #[serde(default = "default_supply_interval_secs")]
    pub supply_interval_secs: f32,
    #[serde(default = "default_max_supply_drones")]
    pub max_supply_drones: usize,
    #[serde(default = "default_apc_interval_secs")]
    pub apc_interval_secs: f32,
    #[serde(default = "default_max_apc_drones")]
    pub max_apc_drones: usize,
    #[serde(default = "default_tanker_interval_secs")]
    pub tanker_interval_secs: f32,
    #[serde(default = "default_max_tanker_drones")]
    pub max_tanker_drones: usize,
    pub ramp_per_minute: f32,
    pub max_ramp_mult: f32,
    #[serde(default = "default_advance_cooldown_secs")]
    pub advance_cooldown_secs: f32,
    #[serde(default = "default_aggressiveness")]
    pub aggressiveness: f32,
}

fn default_commander_interval_secs() -> f32 {
    240.0
}

fn default_supply_interval_secs() -> f32 {
    120.0
}

fn default_max_supply_drones() -> usize {
    3
}

fn default_ifv_unlock_secs() -> f32 {
    280.0
}

fn default_ifv_interval_secs() -> f32 {
    65.0
}

fn default_apc_interval_secs() -> f32 {
    120.0
}

fn default_max_apc_drones() -> usize {
    4
}

fn default_tanker_interval_secs() -> f32 {
    120.0
}

fn default_max_tanker_drones() -> usize {
    4
}

fn default_advance_cooldown_secs() -> f32 {
    10.0
}

fn default_aggressiveness() -> f32 {
    0.55
}

#[derive(Deserialize, Clone, Debug)]
pub struct SpawnerAiConfig {
    #[serde(default = "default_true")]
    pub unlimited_ammo_and_power: bool,
    #[serde(default)]
    pub ammo_consumption_enabled: bool,
    #[serde(default)]
    pub blue_spawner_enabled: bool,
    pub easy: SpawnerPresetConfig,
    pub medium: SpawnerPresetConfig,
    pub hard: SpawnerPresetConfig,
}

impl SpawnerAiConfig {
    pub fn preset(&self, difficulty: EnemyAiDifficulty) -> &SpawnerPresetConfig {
        match difficulty {
            EnemyAiDifficulty::Easy => &self.easy,
            EnemyAiDifficulty::Medium => &self.medium,
            EnemyAiDifficulty::Hard => &self.hard,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize, Clone, Debug)]
pub struct EnemyAiConfig {
    #[serde(default)]
    pub mode: EnemyAiMode,
    #[serde(default)]
    pub difficulty: EnemyAiDifficulty,
    #[serde(default = "default_aggressiveness")]
    pub aggressiveness: f32,
    pub spawner: SpawnerAiConfig,
    pub decision_interval: f32,
    pub target_constructors: usize,
    pub target_harvesters: usize,
    pub target_miners: usize,
    pub target_transports: usize,
    pub target_recharge_drones: usize,
    pub target_repair_drones: usize,
    pub target_supply_drones: usize,
    pub target_haulers: usize,
    pub heavy_per_lights: usize,
    pub artillery_per_lights: usize,
}

impl EnemyAiConfig {
    /// Returns the active clamped AI aggressiveness in `0.0..=1.0` for the current mode & difficulty.
    #[inline]
    pub fn effective_aggressiveness(&self) -> f32 {
        match self.mode {
            EnemyAiMode::Spawner => self.spawner.preset(self.difficulty).aggressiveness,
            EnemyAiMode::FullEconomy | EnemyAiMode::Disabled => self.aggressiveness,
        }
        .clamp(0.0, 1.0)
    }
}

fn default_max_battle_groups() -> usize {
    8
}

fn default_max_commanders() -> usize {
    1
}

fn default_max_ifv() -> usize {
    4
}

fn default_light_squad_size() -> usize {
    8
}

#[derive(Deserialize, Clone, Debug)]
pub struct BattleGroupsConfig {
    #[serde(default = "default_max_battle_groups")]
    pub max_groups: usize,
    #[serde(default = "default_max_commanders")]
    pub max_commanders: usize,
    pub max_light_combat: usize,
    #[serde(default = "default_max_ifv")]
    pub max_ifv: usize,
    pub max_heavy_combat: usize,
    pub max_artillery: usize,
    #[serde(default = "default_light_squad_size")]
    pub light_squad_size: usize,
    pub spawn_new_group_threshold: f32,
    pub min_sectors_per_group: usize,
    pub max_sectors_per_group: usize,
}

impl Default for BattleGroupsConfig {
    fn default() -> Self {
        Self {
            max_groups: default_max_battle_groups(),
            max_commanders: default_max_commanders(),
            max_light_combat: 32,
            max_ifv: default_max_ifv(),
            max_heavy_combat: 5,
            max_artillery: 2,
            light_squad_size: default_light_squad_size(),
            spawn_new_group_threshold: 0.75,
            min_sectors_per_group: 1,
            max_sectors_per_group: 3,
        }
    }
}

impl BattleGroupsConfig {
    #[inline]
    pub fn total_capacity(&self) -> usize {
        self.max_commanders
            + self.max_light_combat
            + self.max_ifv
            + self.max_heavy_combat
            + self.max_artillery
    }

    /// Number of Light Combat squads supported per battle group (e.g. `32 / 8 = 4`).
    #[inline]
    pub fn light_squad_count(&self) -> usize {
        let sq = self.light_squad_size.max(1);
        self.max_light_combat.div_ceil(sq).max(1)
    }

    /// Number of Light Combat drones an existing battle group reaches before excess Lights
    /// create a new battle group (e.g. `20 * 0.75 = 15`).
    #[inline]
    pub fn light_threshold_count(&self) -> usize {
        ((self.max_light_combat as f32 * self.spawn_new_group_threshold).ceil() as usize)
            .clamp(1, self.max_light_combat.max(1))
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct PerfConfig {
    pub enabled: bool,
    pub write_log_file: bool,
    pub log_file: String,
    pub fps_drop_threshold: f32,
    pub spike_frame_ms: f32,
    pub min_cpu_ms_for_spike: f32,
    pub warmup_secs: f32,
    pub log_cooldown_secs: f32,
    pub rolling_window_frames: usize,
}

impl Default for PerfConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            write_log_file: true,
            log_file: "logs/perf.log".to_string(),
            fps_drop_threshold: 45.0,
            spike_frame_ms: 33.3,
            min_cpu_ms_for_spike: 5.0,
            warmup_secs: 3.0,
            log_cooldown_secs: 2.0,
            rolling_window_frames: 60,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        BuildingKind, DroneKind, Health, Inventory, PropulsionKind, ResourceKind, SizeClass,
    };

    #[test]
    fn config_toml_loads_and_satisfies_invariants() {
        let cfg = GameConfig::load_from_disk();
        // Guaranteed starting scrap patch spawns inside Hub's initial vision radius
        assert!(cfg.map.starting_scrap_max_dist < cfg.drones.hub.vision_radius);
        assert!(
            cfg.map.starting_scrap_tiles_min >= 1
                && cfg.map.starting_scrap_tiles_min <= cfg.map.starting_scrap_tiles_max
        );
        assert!(
            cfg.map.extra_scrap_tiles_min >= 1
                && cfg.map.extra_scrap_tiles_min <= cfg.map.extra_scrap_tiles_max
        );
        assert!(
            cfg.map.extra_ore_tiles_min >= 1
                && cfg.map.extra_ore_tiles_min <= cfg.map.extra_ore_tiles_max
        );
        assert!(cfg.map.scrap_heap_radius <= cfg.map.build_grid_size * 0.5);
        assert!(cfg.map.ore_deposit_radius <= cfg.map.build_grid_size * 0.5);
        // Damage tier thresholds are strictly ordered
        assert!(cfg.health.minor_threshold > cfg.health.moderate_threshold);
        assert!(cfg.health.moderate_threshold > cfg.health.heavy_threshold);
        assert!(cfg.health.heavy_threshold > 0.0);
        // Passive storage/parking structures do not require power (design.txt L32, L39, L40)
        assert!(!BuildingKind::Warehouse.requires_power());
        assert!(!BuildingKind::SupplyCache.requires_power());
        assert!(!BuildingKind::AmmoDepot.requires_power());
        assert!(!BuildingKind::ParkingStation.requires_power());
        assert!(!BuildingKind::WaterPump.requires_power());
        assert!(!BuildingKind::Pipe.requires_power());
        assert!(!BuildingKind::PowerPole.requires_power());
        assert!(!BuildingKind::RecyclingPlant.requires_power());
        assert!(BuildingKind::Smelter.requires_power());
        assert!(BuildingKind::Factory.requires_power());
        assert!(
            cfg.buildings.power_plant.fuel_consumption_rate > 0.0
                && cfg.buildings.power_plant.water_consumption_rate > 0.0
                && cfg.buildings.power_plant.storage_capacity > 0.0
                && cfg.buildings.power_plant.service_radius == 0.0,
            "Power Plant must require Wood fuel and Water and not emit power directly"
        );
        assert!(
            cfg.buildings.water_pump.pump_rate >= cfg.buildings.power_plant.water_consumption_rate
                && cfg.buildings.water_pump.grid_w * cfg.buildings.water_pump.grid_h == 2,
            "Water Pump must be 1x2 and pump enough water for at least one Power Plant"
        );
        assert!(
            cfg.buildings.power_pole.service_radius > 0.0
                && cfg.buildings.power_pole.wire_max_distance > cfg.map.build_grid_size,
            "Power Pole must have positive coverage radius and wire max span"
        );
        // Supply Cache footprint must be smaller than Warehouse
        let sc = &cfg.buildings.supply_cache;
        let wh = &cfg.buildings.warehouse;
        assert!(
            sc.grid_w * sc.grid_h < wh.grid_w * wh.grid_h,
            "Supply Cache footprint must be smaller than Warehouse"
        );
        assert!(
            cfg.buildings.factory.section_switch_downtime > cfg.buildings.factory.switch_downtime,
            "Cross-section factory retool penalty must exceed same-section penalty"
        );
        assert!(
            cfg.drones.heavy_combat.armor_plate_cost > 0.0,
            "Heavy Combat drones must require Armor Plates"
        );
        assert!(
            cfg.drones.supply.battery_pack_capacity >= 1.0,
            "Supply Drones must have dedicated Battery Pack storage capacity"
        );
        // Worker-class + LightCombat drones use Battery Packs; Support & Heavy/Artillery Combat drones use Diesel Fuel!
        assert!(
            DroneKind::LightCombat.uses_battery_packs() && !DroneKind::LightCombat.uses_diesel()
        );
        assert!(cfg.drones.light_combat.battery_pack_cost >= 1.0);
        assert_eq!(cfg.drones.light_combat.diesel_cost, 0.0);
        assert!(!DroneKind::HeavyCombat.uses_battery_packs());
        assert_eq!(cfg.battle_groups.max_groups, 8);
        assert_eq!(cfg.battle_groups.max_commanders, 1);
        assert!(cfg.battle_groups.max_light_combat > 0);
        assert!(cfg.battle_groups.max_heavy_combat > 0);
        assert!(cfg.battle_groups.max_artillery > 0);
        assert!(
            cfg.drones.commander.metal_cost > 0.0
                && cfg.drones.commander.copper_wire_cost > 0.0
                && cfg.drones.commander.diesel_cost > 0.0,
            "Commander drone must require Metal, Copper Wire, and initial Diesel"
        );
        assert_eq!(
            DroneKind::Commander.ammo_kind(),
            Some(ResourceKind::LightAmmo)
        );
        // IFV & APC drone invariants: Light Shell, Diesel, faster than Heavy Combat, 8-LCD troop capacity
        assert_eq!(cfg.battle_groups.max_ifv, 4);
        assert_eq!(cfg.battle_groups.light_squad_size, 8);
        assert_eq!(cfg.drones.ifv.troop_capacity, 8);
        assert_eq!(cfg.drones.apc.troop_capacity, 8);
        assert!(
            cfg.drones.ifv.speed > cfg.drones.heavy_combat.speed,
            "IFV must be faster than Heavy Combat ({} <= {})",
            cfg.drones.ifv.speed,
            cfg.drones.heavy_combat.speed
        );
        assert!(
            cfg.drones.apc.speed > cfg.drones.heavy_combat.speed,
            "APC must be faster than Heavy Combat ({} <= {})",
            cfg.drones.apc.speed,
            cfg.drones.heavy_combat.speed
        );
        assert!(DroneKind::Ifv.uses_diesel() && DroneKind::Ifv.is_combat());
        assert!(DroneKind::Apc.uses_diesel() && DroneKind::Apc.is_support_drone());
        assert_eq!(DroneKind::Ifv.ammo_kind(), Some(ResourceKind::LightShell));
        assert_eq!(DroneKind::Apc.ammo_kind(), Some(ResourceKind::LightShell));
        assert!(
            cfg.territory.ifv_offset_behind > 0.0
                && cfg.territory.ifv_offset_behind < cfg.territory.heavy_offset_behind,
            "IFV row must sit behind Light Combat and ahead of Heavy Combat"
        );
        assert!(
            cfg.battle_groups.spawn_new_group_threshold > 0.0
                && cfg.battle_groups.spawn_new_group_threshold <= 1.0
        );
        assert!(
            cfg.battle_groups.min_sectors_per_group >= 1
                && cfg.battle_groups.min_sectors_per_group
                    <= cfg.battle_groups.max_sectors_per_group
        );
        assert_eq!(
            EnemyAiDifficulty::default(),
            EnemyAiDifficulty::Hard,
            "Default EnemyAiDifficulty enum variant must be Hard"
        );
        assert_eq!(
            cfg.enemy_ai.difficulty,
            EnemyAiDifficulty::Hard,
            "Default config.toml enemy_ai.difficulty must be Hard"
        );
        assert!(
            (0.0..=1.0).contains(&cfg.enemy_ai.aggressiveness)
                && (0.0..=1.0).contains(&cfg.enemy_ai.spawner.easy.aggressiveness)
                && (0.0..=1.0).contains(&cfg.enemy_ai.spawner.medium.aggressiveness)
                && (0.0..=1.0).contains(&cfg.enemy_ai.spawner.hard.aggressiveness)
                && cfg.enemy_ai.spawner.easy.aggressiveness
                    < cfg.enemy_ai.spawner.medium.aggressiveness
                && cfg.enemy_ai.spawner.medium.aggressiveness
                    < cfg.enemy_ai.spawner.hard.aggressiveness,
            "Enemy AI aggressiveness must be in 0..=1 and scale monotonically easy < medium < hard"
        );
        assert!(!DroneKind::Artillery.uses_battery_packs());
        for &wk in &DroneKind::FACTORY_WORKER_DRONES {
            assert_eq!(
                wk.propulsion(),
                Some(PropulsionKind::Wheeled),
                "All worker-type drones must be Wheeled ({wk:?})"
            );
            assert!(
                wk.uses_battery_packs() && !wk.uses_diesel(),
                "{wk:?} must use Battery Packs instead of Diesel"
            );
            assert!(
                wk.stats(&cfg).battery_pack_cost >= 1.0,
                "{wk:?} must cost at least 1 Battery Pack to build"
            );
        }
        for &sk in &DroneKind::FACTORY_SUPPORT_DRONES {
            assert_eq!(
                sk.propulsion(),
                Some(PropulsionKind::Wheeled),
                "All support drones must be Wheeled ({sk:?})"
            );
        }
        assert_eq!(
            DroneKind::LightCombat.propulsion(),
            Some(PropulsionKind::Legged),
            "LightCombat must be Legged"
        );
        for tk in [
            DroneKind::Ifv,
            DroneKind::HeavyCombat,
            DroneKind::Artillery,
            DroneKind::Commander,
            DroneKind::Hub,
        ] {
            assert_eq!(
                tk.propulsion(),
                Some(PropulsionKind::Tracked),
                "{tk:?} must be Tracked"
            );
        }
        assert_eq!(DroneKind::Surveillance.propulsion(), None);
        for dk in [
            DroneKind::Hub,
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
        ] {
            let st = dk.stats(&cfg);
            assert!(st.mass > 0.0, "{dk:?} must have positive mass");
            assert!(st.accel_time > 0.0, "{dk:?} must have positive accel_time");
            assert!(st.turn_rate > 0.0, "{dk:?} must have positive turn_rate");
            assert!(
                st.reverse_speed_mult > 0.0 && st.reverse_speed_mult < 1.0,
                "{dk:?} must move strictly faster going forward than in reverse"
            );
            assert!(
                st.strafe_speed_mult > 0.0 && st.strafe_speed_mult < 1.0,
                "{dk:?} must move strictly faster going forward than strafing"
            );
            if dk.propulsion() == Some(PropulsionKind::Wheeled) {
                assert!(
                    st.min_turn_radius > 0.0,
                    "Wheeled drone {dk:?} must have positive min_turn_radius"
                );
            }
        }
        for dk in DroneKind::FACTORY_SUPPORT_DRONES.into_iter().chain([
            DroneKind::HeavyCombat,
            DroneKind::Artillery,
            DroneKind::Commander,
        ]) {
            assert!(
                dk.uses_diesel() && !dk.uses_battery_packs(),
                "{dk:?} must use Diesel fuel instead of electric/Battery Packs"
            );
            let st = dk.stats(&cfg);
            assert!(
                st.diesel_cost > 0.0 && st.diesel_cost <= st.max_power,
                "{dk:?} must require positive initial diesel_cost <= max_power"
            );
        }
        assert!(
            cfg.drones.tanker.fluid_capacity >= cfg.drones.tanker.max_power * 3.0,
            "Tanker cargo tank must be much larger than its own fuel tank"
        );
        assert!(
            cfg.buildings.fueling_station.grid_w == 4
                && cfg.buildings.fueling_station.grid_h == 2
                && cfg.buildings.fueling_station.fluid_capacity >= 100.0
                && cfg.buildings.fueling_station.transfer_rate > 0.0
                && !BuildingKind::FuelingStation.requires_power(),
            "FuelingStation must be a 4x2 passive Diesel refueling structure with 4 bays"
        );
        assert!(
            cfg.drones.transport.storage_capacity > cfg.drones.worker.storage_capacity,
            "Transport Drone must have larger cargo capacity than generalist Worker Drone"
        );
        assert!(
            cfg.buildings.recycling_plant.light_ammo_chance > 0.0,
            "Recycling Plant must have a positive chance to recover Light Ammo"
        );
        assert!(
            cfg.buildings.recycling_plant.lead_chance > 0.0
                && cfg.buildings.recycling_plant.lead_chance <= 0.25,
            "Recycling Plant must have a low positive chance to recover Lead"
        );
        assert!(!BuildingKind::StorageTank.requires_power());
        assert!(BuildingKind::Pumpjack.requires_power());
        assert!(BuildingKind::OilRefinery.requires_power());
        assert!(BuildingKind::ChemicalPlant.requires_power());
        assert!(
            cfg.map.oil_patches > 0
                && cfg.map.oil_min_start_dist > cfg.map.starting_water_max_dist
                && cfg.map.oil_wells_per_patch_min >= 2
                && cfg.map.oil_wells_per_patch_max >= cfg.map.oil_wells_per_patch_min
                && cfg.map.oil_per_well > 0.0
                && cfg.map.oil_well_radius <= cfg.map.build_grid_size * 0.5,
            "Oil well patches must be configured with positive clusters, a fair start distance, and valid tile radius"
        );
        assert!(
            cfg.buildings.pumpjack.grid_w == 1
                && cfg.buildings.pumpjack.grid_h == 1
                && cfg.buildings.pumpjack.pump_rate > 0.0,
            "Pumpjack must be 1x1 and extract Crude Oil"
        );
        assert!(
            cfg.buildings.storage_tank.fluid_capacity >= 400.0,
            "Storage Tank must hold large volumes of fluid"
        );
        assert!(
            cfg.buildings.power_plant.brine_output_rate > 0.0
                && cfg.buildings.power_plant.fluid_capacity > 0.0,
            "Power Plant must produce Brine byproduct fluid"
        );
        assert!(
            cfg.buildings.chemical_plant.switch_downtime
                > cfg.buildings.factory.section_switch_downtime,
            "Chemical Plant must require a long retooling period when switching recipes"
        );
        assert!(
            cfg.buildings.factory.light_ammo_gunpowder_per_batch > 0.0,
            "Light Ammo must require Single-Base Gunpowder alongside Metal"
        );
        assert_eq!(crate::types::ChemicalRecipe::ALL.len(), 6);
        assert!(
            cfg.buildings.oil_refinery.crude_per_batch > 0.0
                && cfg.buildings.oil_refinery.diesel_per_batch > 0.0
                && cfg.buildings.oil_refinery.sulfur_per_batch > 0.0,
            "Oil Refinery must consume Crude Oil and output Diesel + Sulfur"
        );
        assert!(
            cfg.buildings.chemical_plant.water_per_batch > 0.0
                && cfg.buildings.chemical_plant.sulfur_per_batch > 0.0
                && cfg.buildings.chemical_plant.sulfuric_acid_per_batch > 0.0,
            "Chemical Plant must consume Water + Sulfur and output Sulfuric Acid"
        );
        assert!(
            cfg.buildings.factory.fluid_capacity > 0.0
                && cfg.buildings.factory.battery_pack_lead_per_batch > 0.0
                && cfg.buildings.factory.battery_pack_acid_per_batch > 0.0
                && cfg.buildings.factory.battery_pack_per_batch > 0.0,
            "Factory must have internal fluid storage and Battery Pack recipe inputs"
        );
        assert!(
            DroneKind::FACTORY_SUPPORT_DRONES.contains(&DroneKind::Tanker)
                && cfg.drones.tanker.fluid_capacity > 0.0
                && !DroneKind::Tanker.uses_battery_packs(),
            "Tanker Drone must be classified as a Support Drone with positive fluid capacity"
        );
        assert!(
            cfg.buildings.transport_line.power_draw == 0.0
                && cfg.buildings.transport_line.recharge_rate == 0.0,
            "Default Transport Lines must be unpowered"
        );
        assert!(
            cfg.drones.hub.starting_battery_packs > 0.0
                && cfg.drones.hub.battery_pack_capacity >= cfg.drones.hub.starting_battery_packs,
            "Hub must start with dedicated Battery Pack storage"
        );
        assert!(
            cfg.drones.harvester.scrap_rate > cfg.drones.harvester.mine_rate
                && cfg.drones.harvester.mine_rate < cfg.drones.miner.mine_rate,
            "Harvester must harvest scrap efficiently and mine ore much slower than Miner"
        );
        assert!(
            cfg.map.forest_patches > 0
                && cfg.map.forest_tiles_min > cfg.map.extra_scrap_tiles_max
                && cfg.map.forest_tiles_max >= cfg.map.forest_tiles_min
                && cfg.map.forest_tile_wood > 0.0,
            "Forest patches must be configured as much larger multi-tile patches than scrap/ore"
        );
        assert!(
            cfg.drones.harvester.wood_rate > cfg.drones.worker.wood_rate
                && cfg.drones.worker.wood_rate > 0.0,
            "Harvester must gather wood faster than generalist Worker"
        );
        assert!(
            cfg.map.starting_water_min_dist > 0.0
                && cfg.map.starting_water_min_dist <= cfg.map.starting_water_max_dist
                && cfg.map.starting_water_max_dist < cfg.drones.hub.vision_radius
                && cfg.map.starting_water_tiles_min >= 4
                && cfg.map.starting_water_tiles_min <= cfg.map.starting_water_tiles_max
                && cfg.map.starting_water_tiles_max < cfg.map.water_tiles_min
                && cfg.map.starting_water_per_tile > 0.0,
            "Starting small lake must spawn inside Hub vision and be smaller than scattered lakes"
        );
        assert!(
            cfg.map.water_bodies > 0
                && cfg.map.water_tiles_min >= 4
                && cfg.map.water_tiles_max >= cfg.map.water_tiles_min
                && cfg.map.water_per_tile > 0.0,
            "Water bodies must be configured with positive counts, tile ranges, and volume per tile"
        );
        // Only generalist Worker is buildable at Hub; all non-Hub drones are buildable at Factory
        assert_eq!(DroneKind::HUB_BUILDABLE, [DroneKind::Worker]);
        for &fk in &DroneKind::FACTORY_BUILDABLE {
            assert_ne!(fk, DroneKind::Hub);
        }
        for &wk in &DroneKind::WORKER_TYPES {
            assert!(
                DroneKind::FACTORY_BUILDABLE.contains(&wk),
                "Factory must be able to build {wk:?}"
            );
        }
        for &sk in &[
            DroneKind::Repair,
            DroneKind::Supply,
            DroneKind::Hauler,
            DroneKind::Tanker,
            DroneKind::LightCombat,
            DroneKind::HeavyCombat,
            DroneKind::Artillery,
        ] {
            assert!(DroneKind::FACTORY_BUILDABLE.contains(&sk));
            assert!(!DroneKind::HUB_BUILDABLE.contains(&sk));
        }
        // Hauler size limits match design.txt L61-L66
        assert!(DroneKind::LightCombat.size_class() <= SizeClass::Medium);
        assert!(DroneKind::HeavyCombat.size_class() <= SizeClass::Medium);
        assert!(DroneKind::Artillery.size_class() <= SizeClass::Medium);
        assert!(DroneKind::Hub.size_class() > SizeClass::Medium);
        // Copper Wire recovery, unpowered RecyclingPlant staffing & Power Line construction requirements
        assert!(!BuildingKind::RecyclingPlant.requires_power());
        assert_eq!(cfg.buildings.recycling_plant.power_draw, 0.0);
        assert_eq!(cfg.buildings.recycling_plant.grid_w, 6);
        assert_eq!(cfg.buildings.recycling_plant.grid_h, 2);
        assert_eq!(cfg.buildings.recycling_plant.max_workers, 4);
        assert!(cfg.buildings.recycling_plant.metal_chance > 0.0);
        assert!(
            cfg.buildings.recycling_plant.decommission_time > 0.0
                && cfg.buildings.recycling_plant.decommission_healthy_recovery
                    > cfg.buildings.recycling_plant.decommission_enemy_recovery
                && cfg.buildings.recycling_plant.decommission_enemy_recovery > 0.0
        );
        assert!(
            cfg.buildings.recycling_plant.harvester_sort_mult
                > cfg.buildings.recycling_plant.worker_sort_mult
        );
        assert!(
            (cfg.buildings.recycling_plant.copper_wire_chance - 0.20).abs() < 1e-4,
            "Recycling plant copper_wire_chance should be 20%"
        );
        assert!(cfg.buildings.power_pole.copper_wire_cost > 0.0);
        assert_eq!(
            cfg.drones.hub.starting_copper_wire, 0.0,
            "Copper Wire is recovered via unpowered Recycling Plants instead of starting stock"
        );
        assert!(cfg.enemy_ai.spawner.easy.advance_cooldown_secs > 0.0);
        assert!(cfg.enemy_ai.spawner.medium.advance_cooldown_secs > 0.0);
        assert!(cfg.enemy_ai.spawner.hard.advance_cooldown_secs > 0.0);
        // Launch Station & Surveillance Drone invariants
        assert!(!BuildingKind::LaunchStation.requires_power());
        assert_eq!(cfg.buildings.launch_station.power_draw, 0.0);
        assert_eq!(cfg.buildings.warehouse.grid_w, 3);
        assert_eq!(cfg.buildings.warehouse.grid_h, 2);
        assert_eq!(cfg.buildings.power_plant.grid_w, 3);
        assert_eq!(cfg.buildings.power_plant.grid_h, 2);
        assert_eq!(cfg.buildings.launch_station.grid_w, 4);
        assert_eq!(cfg.buildings.launch_station.grid_h, 2);
        assert_eq!(
            (cfg.buildings.launch_station.grid_w - 1) * cfg.buildings.launch_station.grid_h,
            BuildingKind::LAUNCH_PAD_COUNT as u32
        );
        assert!(DroneKind::Surveillance.is_aerial());
        assert!(!DroneKind::Surveillance.is_ground_unit());
        assert!(DroneKind::Surveillance.uses_battery_packs());
        assert!(!DroneKind::Surveillance.uses_diesel());
        assert!(
            cfg.drones.surveillance.idle_power_drain > 0.0
                && cfg.drones.surveillance.idle_power_drain
                    < cfg.drones.surveillance.move_power_drain
        );
        assert!(cfg.drones.surveillance.metal_cost > 0.0);
        assert_eq!(cfg.drones.surveillance.battery_pack_cost, 1.0);
        assert!(cfg.drones.surveillance.speed > cfg.drones.light_combat.speed);
        assert!(cfg.drones.surveillance.surveil_orbit_radius > 0.0);
        assert!(!DroneKind::LightCombat.is_anti_air(&cfg));
        assert!(!DroneKind::HeavyCombat.is_anti_air(&cfg));
        assert!(!DroneKind::Artillery.is_anti_air(&cfg));
        // Drone cap defaults & Drone Center config invariants
        assert_eq!(cfg.drone_caps.hub_worker, 10);
        assert_eq!(cfg.drone_caps.hub_combat, 20);
        assert_eq!(cfg.drone_caps.hub_support, 5);
        assert_eq!(cfg.drone_caps.hub_aerial, 6);
        assert_eq!(cfg.drone_caps.module_worker_bonus, 10);
        assert_eq!(cfg.drone_caps.module_support_bonus, 10);
        assert_eq!(cfg.drone_caps.module_aerial_bonus, 10);
        assert_eq!(cfg.drone_caps.module_combat_bonus, 20);
        assert!(cfg.buildings.drone_center.metal_cost > 0.0);
        assert!(cfg.buildings.drone_center.copper_wire_cost > 0.0);
        assert!(cfg.buildings.drone_center.power_draw > 0.0);
        assert!(cfg.buildings.drone_center.module_power_draw > 0.0);
        assert!(cfg.buildings.drone_center.module_metal_cost > 0.0);
        assert!(cfg.buildings.drone_center.module_copper_wire_cost > 0.0);
        assert!(cfg.buildings.drone_center.module_build_time > 0.0);
        assert!(cfg.buildings.drone_center.module_demolish_time > 0.0);
        assert!(
            cfg.buildings.drone_center.module_refund_fraction > 0.0
                && cfg.buildings.drone_center.module_refund_fraction < 1.0
        );
        // Spawner AI presets must scale monotonically from Easy -> Medium -> Hard
        let sp = &cfg.enemy_ai.spawner;
        assert!(sp.ammo_consumption_enabled);
        assert!(sp.easy.light_interval_secs > sp.medium.light_interval_secs);
        assert!(sp.medium.light_interval_secs > sp.hard.light_interval_secs);
        assert!(sp.easy.supply_interval_secs > sp.medium.supply_interval_secs);
        assert!(sp.medium.supply_interval_secs > sp.hard.supply_interval_secs);
        assert!(sp.easy.max_supply_drones >= 1);
        assert!(sp.easy.max_supply_drones <= sp.medium.max_supply_drones);
        assert!(sp.medium.max_supply_drones <= sp.hard.max_supply_drones);
        assert!(cfg.health.wreckage_merge_radius > 0.0);
        assert!(cfg.health.wreckage_merge_threshold >= 2);
        assert!(cfg.perf.enabled);
        assert!(!cfg.perf.log_file.is_empty());
        assert!(cfg.perf.fps_drop_threshold > 0.0);
        assert!(cfg.perf.spike_frame_ms > 0.0);
        assert!(cfg.perf.min_cpu_ms_for_spike >= 0.0);
        assert!(cfg.perf.rolling_window_frames >= 5);
        // Procedural river config invariants
        assert!(
            (0.0..=1.0).contains(&cfg.map.river_spawn_chance),
            "river_spawn_chance must be in 0.0..=1.0"
        );
        assert!(cfg.map.rivers_max >= cfg.map.rivers_min);
        assert!(
            cfg.map.river_half_width_min > 0.0
                && cfg.map.river_half_width_max >= cfg.map.river_half_width_min
        );
        assert!(cfg.map.river_crossings_max >= cfg.map.river_crossings_min);
        assert!(cfg.map.river_crossing_length_tiles >= 2);
        assert!(cfg.map.river_water_per_tile > 0.0);

        // Both Hubs must spawn well inside a single strategic sector (never on a 4-sector vertex)
        // so Heavy Combat units holding the Hub's sector can comfortably target the Hub from their line.
        let sx = crate::map::effective_start_x_offset(&cfg);
        let sector_sz = crate::battle_groups::sector_cell_size(&cfg);
        let heavy_offset = cfg.territory.heavy_offset_behind;
        let heavy_range = cfg.weapons.light_cannon.range;
        for raw_hub in [Vec2::new(-sx, 0.0), Vec2::new(sx, 0.0)] {
            let hub = crate::map::snap_hub_to_grid(raw_hub, &cfg);
            let cell = crate::battle_groups::sector_cell_for_pos(hub, &cfg);
            let center = crate::battle_groups::sector_cell_center(cell, &cfg);
            let delta = (hub - center).abs();
            assert!(
                delta.x < sector_sz.x * 0.15 && delta.y < sector_sz.y * 0.15,
                "Hub at {hub:?} must sit near center {center:?} of sector {cell:?} (sector_sz={sector_sz:?})"
            );
            // Outermost centered Heavy on a full Hub-sector Hold line (centered `(i+0.5)/n` along 84% span)
            let n_heavy = cfg.battle_groups.max_heavy_combat.max(1) as f32;
            let outer_frac = ((n_heavy - 0.5) / n_heavy - 0.5) * 0.84;
            let worst_heavy =
                Vec2::new(center.x - heavy_offset, center.y + sector_sz.y * outer_frac);
            assert!(
                worst_heavy.distance(hub) < heavy_range,
                "Heavies holding the Hub sector must reach the Hub from their line (dist={:.1} >= range={:.1})",
                worst_heavy.distance(hub),
                heavy_range
            );
        }

        // Artillery deployed behind a 2-row Light Combat line must reach the far corner of the
        // entire next sector ahead of its Hold line.
        let arty_far_x = cfg.territory.artillery_offset_behind + 48.0 + sector_sz.x * 1.5;
        let arty_far_corner = Vec2::new(arty_far_x, sector_sz.y * 0.5).length();
        assert!(
            cfg.weapons.heavy_cannon.range >= arty_far_corner,
            "Artillery range ({:.1}) must cover the entirety of the next sector (far corner={:.1})",
            cfg.weapons.heavy_cannon.range,
            arty_far_corner
        );

        // Terrain speed & Road invariants
        assert!((0.05..=1.0).contains(&cfg.terrain_speed.default_mult));
        assert!((0.05..=1.5).contains(&cfg.terrain_speed.road_mult));
        assert!((0.05..=1.0).contains(&cfg.terrain_speed.cliff_ramp_mult));
        assert!((0.05..=1.0).contains(&cfg.terrain_speed.river_crossing_mult));
        assert!(cfg.terrain_speed.road_mult > cfg.terrain_speed.default_mult);
        assert!(cfg.terrain_speed.default_mult > cfg.terrain_speed.cliff_ramp_mult);
        assert!(cfg.terrain_speed.cliff_ramp_mult > cfg.terrain_speed.river_crossing_mult);
        assert!(cfg.buildings.road.metal_cost > 0.0);
        assert_eq!(cfg.buildings.road.grid_w, 1);
        assert_eq!(cfg.buildings.road.grid_h, 1);
        assert!(cfg.territory.bg_column_min_sectors >= 1);
    }

    #[test]
    fn health_damage_tiers_and_inventory_filters_work() {
        let cfg = GameConfig::load_from_disk();
        let mut h = Health::new(100.0);
        assert_eq!(h.tier(&cfg.health), crate::types::DamageTier::Nominal);
        h.current = 70.0;
        assert_eq!(h.tier(&cfg.health), crate::types::DamageTier::Minor);
        h.current = 40.0;
        assert_eq!(h.tier(&cfg.health), crate::types::DamageTier::Moderate);
        h.current = 15.0;
        assert_eq!(h.tier(&cfg.health), crate::types::DamageTier::Heavy);
        assert!(h.is_disabled(&cfg.health));
        h.current = 0.0;
        assert_eq!(h.tier(&cfg.health), crate::types::DamageTier::Catastrophic);
        assert!(h.is_destroyed());

        let mut inv = Inventory::new(50.0);
        // Empty storage must never be negative or format as "-0"
        assert_eq!(format!("{:.0}", inv.total()), "0");
        assert_eq!(inv.add(ResourceKind::Ore, -10.0), 0.0);
        assert_eq!(inv.add(ResourceKind::Ore, 30.0), 30.0);
        inv.toggle_filter(ResourceKind::Ore, &ResourceKind::ALL);
        assert!(!inv.accepts(ResourceKind::Ore));
        assert_eq!(inv.add(ResourceKind::Ore, 10.0), 0.0);
        assert_eq!(inv.add(ResourceKind::Metal, 30.0), 20.0);
        assert_eq!(inv.take(ResourceKind::Metal, 5.0), 5.0);
        assert_eq!(inv.take(ResourceKind::Metal, 999.0), 15.0);
        assert_eq!(inv.amount(ResourceKind::Metal), 0.0);
        assert_eq!(format!("{:.0}", inv.amount(ResourceKind::Metal)), "0");

        // Producer inventory enforces separate input and output caps
        let mut smelter_inv = Inventory::new_producer(ResourceKind::Ore, 60.0, 60.0);
        assert_eq!(format!("{:.0}", smelter_inv.total()), "0");
        assert_eq!(smelter_inv.add_unfiltered(ResourceKind::Ore, 100.0), 60.0);
        assert_eq!(smelter_inv.free_space_for(ResourceKind::Ore), 0.0);
        // Output still has its own independent 60 capacity even when input is full
        assert_eq!(smelter_inv.free_space_for(ResourceKind::Metal), 60.0);
        assert_eq!(smelter_inv.add_unfiltered(ResourceKind::Metal, 80.0), 60.0);
        assert_eq!(smelter_inv.free_space_for(ResourceKind::Metal), 0.0);

        // Dedicated storage compartment isolates BatteryPack space from general ammo cargo
        let mut supply_inv =
            Inventory::new_with_dedicated(120.0, &[(ResourceKind::BatteryPack, 12.0)]);
        supply_inv.set_allowed_slice(&ResourceKind::ACTIVE_SUPPLY_TYPES);
        assert_eq!(supply_inv.general_capacity(), 120.0);
        assert_eq!(
            supply_inv.dedicated_capacity(ResourceKind::BatteryPack),
            12.0
        );
        assert_eq!(supply_inv.capacity, 132.0);
        assert_eq!(supply_inv.add(ResourceKind::LightAmmo, 200.0), 120.0);
        assert_eq!(supply_inv.general_free_space(), 0.0);
        assert_eq!(supply_inv.free_space_for(ResourceKind::BatteryPack), 12.0);
        assert_eq!(supply_inv.add(ResourceKind::BatteryPack, 50.0), 12.0);
        assert_eq!(supply_inv.free_space_for(ResourceKind::BatteryPack), 0.0);
        assert_eq!(supply_inv.total(), 132.0);
        assert_eq!(supply_inv.take(ResourceKind::BatteryPack, 5.0), 5.0);
        assert_eq!(supply_inv.free_space_for(ResourceKind::BatteryPack), 5.0);
        assert_eq!(supply_inv.free_space_for(ResourceKind::LightAmmo), 0.0);
        assert_eq!(supply_inv.take(ResourceKind::LightAmmo, 20.0), 20.0);
        assert_eq!(supply_inv.free_space_for(ResourceKind::LightAmmo), 20.0);
        assert_eq!(supply_inv.free_space_for(ResourceKind::BatteryPack), 5.0);
    }
}
