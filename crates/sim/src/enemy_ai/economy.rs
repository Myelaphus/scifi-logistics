use bevy::prelude::*;
use std::collections::HashMap;

use crate::config::GameConfig;
use crate::enemy_ai::EnemyAiState;
use crate::enemy_ai::roles::{
    AiFactoryRole, AiWarehouseRole, count_depot_role, count_factory_role, count_warehouse_role,
};
use crate::map::{clamp_to_map, snap_building_to_grid};
use crate::power::PowerSummary;
use crate::territory::TerritoryState;
use crate::types::*;

/// Snapshot of Red's economy, combat readiness, and spatial layout for one AI decision tick.
pub struct AiWorldEval {
    pub hub_pos: Vec2,
    pub drone_counts: HashMap<DroneKind, usize>,
    pub bldg_counts: HashMap<BuildingKind, usize>,
    pub built_factories: usize,
    pub built_warehouses: usize,
    pub red_queued_sites: usize,
    pub pending_power_plants: usize,
    pub pending_power_demand: f32,
    pub lights: usize,
    pub heavies: usize,
    pub artys: usize,
    pub total_workers: usize,
    pub waiting_light_ammo: usize,
    pub waiting_light_shell: usize,
    pub waiting_exp_shell: usize,
    pub light_ammo_stock: f32,
    pub light_shell_stock: f32,
    pub exp_shell_stock: f32,
    pub red_metal: f32,
    pub red_armor_plates: f32,
    pub metal_starved_factories: usize,
    pub saturated_smelters: usize,
    pub saturated_recyclers: usize,
    pub metal_warehouses_full: bool,
    pub comp_warehouses_full: bool,
    pub revealed_scrap_nodes: Vec<Vec2>,
    pub revealed_ore_nodes: Vec<Vec2>,
    pub nearest_resource_pos: Option<Vec2>,
    pub power_plants: Vec<Vec2>,
    pub ammo_depots: Vec<Vec2>,
    pub powered_bldg_positions: Vec<Vec2>,
    pub underpowered_positions: Vec<Vec2>,
    pub occupied_circles: Vec<(Vec2, f32)>,
    pub occupied_boxes: Vec<(Vec2, Vec2)>,
}

impl AiWorldEval {
    pub fn count_d(&self, kind: DroneKind) -> usize {
        self.drone_counts.get(&kind).copied().unwrap_or(0)
    }

    pub fn count_b(&self, kind: BuildingKind) -> usize {
        self.bldg_counts.get(&kind).copied().unwrap_or(0)
    }
}

/// Picks the next worker for Red's Hub build queue with dynamic, unbounded scaling.
pub fn pick_next_worker_for_hub(eval: &AiWorldEval, cfg: &GameConfig) -> Option<DroneKind> {
    let harvesters = eval.count_d(DroneKind::Harvester);
    let miners = eval.count_d(DroneKind::Miner);
    let transports = eval.count_d(DroneKind::Transport);
    let constructors = eval.count_d(DroneKind::Constructor);
    let gatherers = harvesters + miners;

    // Opening bootstrap: keep Metal available for the opening 3 LightCombat drones.
    if constructors < 1 {
        return Some(DroneKind::Constructor);
    }
    if harvesters < 1 {
        return Some(DroneKind::Harvester);
    }
    if transports < 2 {
        return Some(DroneKind::Transport);
    }
    if harvesters < 2 {
        return Some(DroneKind::Harvester);
    }
    if eval.lights < 3 {
        return None;
    }

    // Dynamic unbounded targets driven by active nodes & base size.
    let logistics_bldgs = eval.count_b(BuildingKind::Smelter)
        + eval.count_b(BuildingKind::RecyclingPlant)
        + eval.count_b(BuildingKind::Factory)
        + eval.count_b(BuildingKind::Warehouse)
        + eval.count_b(BuildingKind::AmmoDepot)
        + eval.count_b(BuildingKind::SupplyCache);

    let target_harvesters = if eval.revealed_scrap_nodes.is_empty() {
        0
    } else {
        (eval.revealed_scrap_nodes.len() * 3).max(cfg.enemy_ai.target_harvesters)
    };
    let target_miners = if eval.revealed_ore_nodes.is_empty() {
        0
    } else {
        (eval.revealed_ore_nodes.len() * 3).max(cfg.enemy_ai.target_miners)
    };
    let target_transports = (2 + logistics_bldgs / 2).max(cfg.enemy_ai.target_transports);
    let target_constructors = (2 + eval.built_factories / 4).max(cfg.enemy_ai.target_constructors);

    if transports < 3 {
        Some(DroneKind::Transport)
    } else if constructors < cfg.enemy_ai.target_constructors.max(2) {
        Some(DroneKind::Constructor)
    } else if transports < target_transports
        && (transports <= gatherers + 2
            || (harvesters >= target_harvesters && miners >= target_miners))
    {
        Some(DroneKind::Transport)
    } else if harvesters < target_harvesters {
        Some(DroneKind::Harvester)
    } else if miners < target_miners {
        Some(DroneKind::Miner)
    } else if constructors < target_constructors {
        Some(DroneKind::Constructor)
    } else {
        None
    }
}

/// Picks the next building for Red to queue (no upper caps; driven by specialization and demand).
pub fn pick_next_building(
    ai: &EnemyAiState,
    eval: &AiWorldEval,
    power_sum: &PowerSummary,
    cfg: &GameConfig,
) -> Option<BuildingKind> {
    let constructors = eval.count_d(DroneKind::Constructor);
    let max_concurrent_sites = 2 + constructors / 3;
    if eval.red_queued_sites >= max_concurrent_sites {
        return None;
    }

    let harvesters = eval.count_d(DroneKind::Harvester);
    let miners = eval.count_d(DroneKind::Miner);
    let transports = eval.count_d(DroneKind::Transport);
    let gatherers = harvesters + miners;
    let total_combat = eval.lights + eval.heavies + eval.artys;

    let has_bootstrap_econ = harvesters >= 1 && transports >= 1;
    let projected_supply = power_sum.red_supply
        + eval.pending_power_plants as f32 * cfg.buildings.power_plant.power_output;
    let projected_demand = power_sum.red_demand + eval.pending_power_demand;
    let needs_power = eval.pending_power_plants == 0
        && (projected_demand > projected_supply * 0.78 || !eval.underpowered_positions.is_empty());

    // 1. Opening bootstrap sequence
    if eval.count_b(BuildingKind::PowerPlant) == 0 {
        return Some(BuildingKind::PowerPlant);
    }
    if eval.count_b(BuildingKind::RecyclingPlant) == 0 {
        return Some(BuildingKind::RecyclingPlant);
    }
    if eval.count_b(BuildingKind::Smelter) == 0 {
        return Some(BuildingKind::Smelter);
    }
    if !has_bootstrap_econ {
        return None;
    }
    if needs_power {
        return Some(BuildingKind::PowerPlant);
    }
    if eval.count_b(BuildingKind::Factory) == 0 {
        // Factory #1: dedicated LightCombat
        return Some(BuildingKind::Factory);
    }
    if eval.lights < 2 {
        return None;
    }
    if eval.count_b(BuildingKind::Warehouse) == 0 {
        // Warehouse #1: Metal (+ early components until Warehouse #2 is built)
        return Some(BuildingKind::Warehouse);
    }
    if eval.lights < 3 {
        return None;
    }
    if eval.count_b(BuildingKind::Factory) < 2 {
        // Factory #2: dedicated LightAmmo
        return Some(BuildingKind::Factory);
    }
    if eval.count_b(BuildingKind::RechargeStation) == 0 {
        return Some(BuildingKind::RechargeStation);
    }
    if eval.count_b(BuildingKind::SupplyCache) == 0 {
        // Dedicated BatteryPack staging cache
        return Some(BuildingKind::SupplyCache);
    }
    if eval.count_b(BuildingKind::AmmoDepot) == 0 {
        // Depot #1: dedicated LightAmmo
        return Some(BuildingKind::AmmoDepot);
    }

    // 2. Dynamic processing & storage scaling (no caps)
    let recyclers = eval.count_b(BuildingKind::RecyclingPlant);
    let smelters = eval.count_b(BuildingKind::Smelter);
    let desired_recyclers = if eval.revealed_scrap_nodes.is_empty() {
        recyclers
    } else {
        let by_harv = harvesters.div_ceil(2).max(1);
        let extra = if eval.saturated_recyclers >= recyclers && eval.red_metal < 180.0 {
            1
        } else {
            0
        };
        by_harv + extra
    };
    if recyclers < desired_recyclers {
        return Some(BuildingKind::RecyclingPlant);
    }

    let desired_smelters = {
        let by_flow = (recyclers + miners.div_ceil(2)).max(1);
        let extra = if eval.saturated_smelters >= smelters && eval.red_metal < 180.0 {
            1
        } else {
            0
        };
        by_flow + extra
    };
    if smelters < desired_smelters {
        return Some(BuildingKind::Smelter);
    }

    if eval.count_b(BuildingKind::Warehouse) < 2 && gatherers >= 2 {
        // Warehouse #2: dedicated Components (BatteryPack + ArmorPlate)
        return Some(BuildingKind::Warehouse);
    }
    let metal_whs = count_warehouse_role(&ai.warehouse_roles, AiWarehouseRole::Metal);
    let comp_whs = count_warehouse_role(&ai.warehouse_roles, AiWarehouseRole::Components);
    if (metal_whs > 0 && eval.metal_warehouses_full) || (comp_whs > 0 && eval.comp_warehouses_full)
    {
        return Some(BuildingKind::Warehouse);
    }

    // 3. Support infrastructure & specialized Factory tech tree
    if eval.count_b(BuildingKind::Factory) < 3 && eval.lights >= 4 {
        // Factory #3: SupportAndLight (Recharge, Supply, Repair, Hauler -> LightCombat)
        return Some(BuildingKind::Factory);
    }
    if eval.count_b(BuildingKind::RepairStation) == 0 && eval.lights >= 6 {
        return Some(BuildingKind::RepairStation);
    }
    if eval.count_b(BuildingKind::ParkingStation) == 0 && eval.lights >= 7 {
        return Some(BuildingKind::ParkingStation);
    }

    // Heavy Combat branch: ArmorPlate Factory -> LightShell Depot -> LightShell Factory -> HeavyCombat Factory
    if eval.lights >= 6 {
        if count_factory_role(&ai.factory_roles, AiFactoryRole::ArmorPlate) == 0
            && eval.count_b(BuildingKind::Factory) < 4
        {
            return Some(BuildingKind::Factory);
        }
        if count_depot_role(&ai.ammo_depot_roles, ResourceKind::LightShell) == 0
            && eval.count_b(BuildingKind::AmmoDepot) < 2
        {
            return Some(BuildingKind::AmmoDepot);
        }
        if eval.count_b(BuildingKind::Factory) < 6 {
            return Some(BuildingKind::Factory);
        }
    }

    // Artillery branch: ExplodingShell Depot -> ExplodingShell Factory -> Artillery Factory
    if eval.lights >= 10 {
        if count_depot_role(&ai.ammo_depot_roles, ResourceKind::ExplodingShell) == 0
            && eval.count_b(BuildingKind::AmmoDepot) < 3
        {
            return Some(BuildingKind::AmmoDepot);
        }
        if eval.count_b(BuildingKind::Factory) < 8 {
            return Some(BuildingKind::Factory);
        }
    }

    // 4. Unbounded scaling of support stations, depots, trenches, and additional specialized Factories
    let electric_drones = eval.total_workers + eval.heavies + eval.artys;
    if eval.count_b(BuildingKind::RechargeStation) < 1 + electric_drones / 14 {
        return Some(BuildingKind::RechargeStation);
    }
    if eval.count_b(BuildingKind::SupplyCache) < 1 + eval.lights / 25 {
        return Some(BuildingKind::SupplyCache);
    }
    if eval.count_b(BuildingKind::RepairStation) < 1 + total_combat / 30 && eval.lights >= 6 {
        return Some(BuildingKind::RepairStation);
    }
    if eval.count_b(BuildingKind::ParkingStation) < 1 + eval.total_workers / 12 && eval.lights >= 7
    {
        return Some(BuildingKind::ParkingStation);
    }

    let light_d = count_depot_role(&ai.ammo_depot_roles, ResourceKind::LightAmmo);
    let shell_d = count_depot_role(&ai.ammo_depot_roles, ResourceKind::LightShell);
    let exp_d = count_depot_role(&ai.ammo_depot_roles, ResourceKind::ExplodingShell);
    let needs_extra_depot = (light_d > 0 && eval.lights > light_d * 35)
        || (shell_d > 0 && eval.heavies > shell_d * 14)
        || (exp_d > 0 && eval.artys > exp_d * 10);
    if needs_extra_depot {
        return Some(BuildingKind::AmmoDepot);
    }

    let target_trenches = if eval.lights >= 8 {
        6 + eval.lights / 20
    } else {
        0
    };
    if eval.count_b(BuildingKind::Trench) < target_trenches {
        return Some(BuildingKind::Trench);
    }

    // Unbounded Factory expansion whenever Metal is healthy, power is covered, and existing Factories are fed
    let ammo_bottleneck = eval.waiting_light_ammo >= 3
        || eval.waiting_light_shell >= 2
        || eval.waiting_exp_shell >= 2;
    if eval.lights >= 8
        && eval.underpowered_positions.is_empty()
        && ((eval.red_metal >= 160.0 && eval.metal_starved_factories <= 1)
            || (ammo_bottleneck && eval.red_metal >= 80.0))
    {
        return Some(BuildingKind::Factory);
    }

    None
}

pub fn pick_build_anchor(
    kind: BuildingKind,
    eval: &AiWorldEval,
    territory: &TerritoryState,
) -> Vec2 {
    let hub_pos = eval.hub_pos;
    match kind {
        BuildingKind::Trench => {
            let front = territory.front(Faction::Red);
            if !front.sectors.is_empty() {
                let trench_idx = eval.count_b(BuildingKind::Trench);
                let sector = (15 + (trench_idx % 7)) % front.sectors.len();
                front.sector_point(sector, -18.0)
            } else {
                hub_pos + Vec2::new(-240.0, 0.0)
            }
        }
        BuildingKind::PowerPlant => {
            if let Some(&first_underpowered) = eval.underpowered_positions.first() {
                // Anchor directly on an underpowered building so distant outliers always get covered.
                first_underpowered
            } else if !eval.powered_bldg_positions.is_empty() {
                let sum = eval
                    .powered_bldg_positions
                    .iter()
                    .copied()
                    .fold(Vec2::ZERO, |a, b| a + b);
                let centroid = sum / eval.powered_bldg_positions.len() as f32;
                // Slightly nudge new expansion PowerPlants toward revealed ore / west front
                if let Some(&ore) = eval.revealed_ore_nodes.first() {
                    centroid.lerp(ore, 0.25)
                } else {
                    centroid
                }
            } else if let Some(res_pos) = eval.nearest_resource_pos {
                res_pos.lerp(hub_pos, 0.5)
            } else {
                hub_pos + Vec2::new(-70.0, 110.0)
            }
        }
        BuildingKind::Smelter => {
            // Anchor additional Smelters toward revealed Ore Deposits when available.
            let res_anchor = if eval.count_b(BuildingKind::Smelter) >= 2
                && !eval.revealed_ore_nodes.is_empty()
            {
                let idx = eval.count_b(BuildingKind::Smelter) % eval.revealed_ore_nodes.len();
                eval.revealed_ore_nodes[idx].lerp(hub_pos, 0.35)
            } else if let Some(res_pos) = eval.nearest_resource_pos {
                res_pos.lerp(hub_pos, 0.45)
            } else {
                hub_pos + Vec2::new(-90.0, -90.0)
            };
            if let Some(near_pp) = eval
                .power_plants
                .iter()
                .copied()
                .min_by(|a, b| res_anchor.distance(*a).total_cmp(&res_anchor.distance(*b)))
            {
                res_anchor.lerp(near_pp, 0.45)
            } else {
                res_anchor
            }
        }
        BuildingKind::RecyclingPlant => {
            let econ_anchor = if let Some(res_pos) = eval.nearest_resource_pos {
                res_pos.lerp(hub_pos, 0.45)
            } else {
                hub_pos + Vec2::new(-90.0, -90.0)
            };
            if let Some(near_pp) = eval.power_plants.iter().copied().min_by(|a, b| {
                econ_anchor
                    .distance(*a)
                    .total_cmp(&econ_anchor.distance(*b))
            }) {
                econ_anchor.lerp(near_pp, 0.45)
            } else {
                econ_anchor
            }
        }
        BuildingKind::Warehouse => {
            if let Some(res_pos) = eval.nearest_resource_pos {
                res_pos.lerp(hub_pos, 0.45)
            } else {
                hub_pos + Vec2::new(-90.0, -90.0)
            }
        }
        BuildingKind::AmmoDepot | BuildingKind::SupplyCache => {
            let idx = eval.ammo_depots.len();
            let y_off = match idx % 3 {
                0 => 145.0,
                1 => -145.0,
                _ => 0.0,
            };
            let front = territory.front(Faction::Red);
            let x_push = if !front.sectors.is_empty() {
                let mid = front.sectors.len() / 2;
                let front_x = front.sector_point(mid, -160.0).x;
                (front_x - hub_pos.x).clamp(-900.0, -245.0)
            } else {
                -245.0
            };
            hub_pos + Vec2::new(x_push, y_off)
        }
        BuildingKind::Factory => {
            if eval.count_b(BuildingKind::Factory) == 1
                && let Some(&dp) = eval.ammo_depots.first()
            {
                let near_pp = eval
                    .power_plants
                    .iter()
                    .copied()
                    .min_by(|a, b| dp.distance(*a).total_cmp(&dp.distance(*b)))
                    .unwrap_or(hub_pos);
                dp.lerp(near_pp, 0.5)
            } else if !eval.power_plants.is_empty() {
                let idx = eval.count_b(BuildingKind::Factory) % eval.power_plants.len();
                eval.power_plants[idx]
            } else {
                hub_pos
            }
        }
        _ => eval
            .power_plants
            .iter()
            .copied()
            .min_by(|a, b| hub_pos.distance(*a).total_cmp(&hub_pos.distance(*b)))
            .unwrap_or(hub_pos),
    }
}

/// Searches expanding rings around `anchor` so Red's base can grow without hitting a hard footprint cap.
#[allow(clippy::too_many_arguments)]
pub fn find_build_spot(
    anchor: Vec2,
    kind: BuildingKind,
    min_r: f32,
    max_r: f32,
    occupied_circles: &[(Vec2, f32)],
    occupied_boxes: &[(Vec2, Vec2)],
    power_cover: Option<(&[Vec2], f32)>,
    cfg: &GameConfig,
) -> Option<Vec2> {
    let half = kind.half_extents(cfg);
    let edge_margin = half.x.max(half.y) + 64.0;
    let expanded_max_r = if kind == BuildingKind::Trench {
        max_r
    } else {
        (max_r * 3.0).min(1400.0)
    };

    for require_power in [true, false] {
        if require_power && power_cover.is_none() {
            continue;
        }
        for &road_clearance in &[48.0_f32, 34.0_f32] {
            let rings = if kind == BuildingKind::Trench { 8 } else { 18 };
            for ring in 0..rings {
                let t = ring as f32 / (rings - 1) as f32;
                let r = min_r + (expanded_max_r - min_r) * t;
                let steps = if r > max_r { 36 } else { 24 };
                for step in 0..steps {
                    let angle =
                        (step as f32 / steps as f32) * std::f32::consts::TAU + ring as f32 * 0.19;
                    let raw = anchor + Vec2::from_angle(angle) * r;
                    let cand =
                        snap_building_to_grid(clamp_to_map(raw, cfg, edge_margin), kind, cfg);
                    if cand.distance(raw) > cfg.map.build_grid_size * 1.5 + 12.0 {
                        continue;
                    }
                    if require_power
                        && let Some((plants, cover_r)) = power_cover
                        && !plants.iter().any(|p| p.distance(cand) <= cover_r)
                    {
                        continue;
                    }
                    let clear_circles = occupied_circles.iter().all(|&(op, or)| {
                        box_signed_distance(op, cand, half) >= or + road_clearance
                    });
                    let clear_boxes = occupied_boxes.iter().all(|&(bp, bhalf)| {
                        let dx = (cand.x - bp.x).abs() - (half.x + bhalf.x);
                        let dy = (cand.y - bp.y).abs() - (half.y + bhalf.y);
                        dx.max(dy) >= road_clearance
                    });
                    if clear_circles && clear_boxes {
                        return Some(cand);
                    }
                }
            }
        }
    }
    None
}
