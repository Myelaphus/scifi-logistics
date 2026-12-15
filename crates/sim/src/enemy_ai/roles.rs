use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

use crate::config::GameConfig;
use crate::enemy_ai::economy::AiWorldEval;
use crate::enemy_ai::{EnemyAiBuildingQuery, EnemyAiState};
use crate::types::*;

/// Dedicated lifetime role assigned to each Red AI Factory.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum AiFactoryRole {
    /// Dedicated Light Combat drone line.
    LightCombat,
    /// Dedicated Drones-section line that builds needed support drones, then Light Combat.
    SupportAndLight,
    /// Dedicated Light Ammo line.
    LightAmmo,
    /// Dedicated Armor Plate line.
    ArmorPlate,
    /// Dedicated Light Shell line for Heavy Combat drones.
    LightShell,
    /// Dedicated Heavy Combat drone line.
    HeavyCombat,
    /// Dedicated Exploding Shell line for Artillery drones.
    ExplodingShell,
    /// Dedicated Artillery drone line.
    Artillery,
}

/// Dedicated lifetime role assigned to each Red AI Warehouse.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum AiWarehouseRole {
    /// Stores refined Metal (also accepts BatteryPack/ArmorPlate while Red only has 1 Warehouse).
    Metal,
    /// Stores refined components (BatteryPack and ArmorPlate).
    Components,
}

pub fn prune_dead_roles(ai: &mut EnemyAiState, alive_red_bldgs: &HashSet<Entity>) {
    ai.factory_roles.retain(|e, _| alive_red_bldgs.contains(e));
    ai.ammo_depot_roles
        .retain(|e, _| alive_red_bldgs.contains(e));
    ai.warehouse_roles
        .retain(|e, _| alive_red_bldgs.contains(e));
}

pub fn count_factory_role(roles: &HashMap<Entity, AiFactoryRole>, role: AiFactoryRole) -> usize {
    roles.values().filter(|&&r| r == role).count()
}

pub fn count_depot_role(roles: &HashMap<Entity, ResourceKind>, kind: ResourceKind) -> usize {
    roles.values().filter(|&&r| r == kind).count()
}

pub fn count_warehouse_role(
    roles: &HashMap<Entity, AiWarehouseRole>,
    role: AiWarehouseRole,
) -> usize {
    roles.values().filter(|&&r| r == role).count()
}

fn pick_new_warehouse_role(ai: &EnemyAiState, eval: &AiWorldEval) -> AiWarehouseRole {
    let metal_wh = count_warehouse_role(&ai.warehouse_roles, AiWarehouseRole::Metal);
    let comp_wh = count_warehouse_role(&ai.warehouse_roles, AiWarehouseRole::Components);
    if metal_wh == 0 {
        AiWarehouseRole::Metal
    } else if comp_wh == 0 || (eval.comp_warehouses_full && !eval.metal_warehouses_full) {
        AiWarehouseRole::Components
    } else if metal_wh <= comp_wh * 2 {
        AiWarehouseRole::Metal
    } else {
        AiWarehouseRole::Components
    }
}

fn pick_new_ammo_depot_role(ai: &EnemyAiState, eval: &AiWorldEval) -> ResourceKind {
    let light_d = count_depot_role(&ai.ammo_depot_roles, ResourceKind::LightAmmo);
    let shell_d = count_depot_role(&ai.ammo_depot_roles, ResourceKind::LightShell);
    let exp_d = count_depot_role(&ai.ammo_depot_roles, ResourceKind::ExplodingShell);

    if light_d == 0 {
        return ResourceKind::LightAmmo;
    }
    if shell_d == 0 && (eval.lights >= 6 || eval.heavies > 0) {
        return ResourceKind::LightShell;
    }
    if exp_d == 0 && (eval.lights >= 10 || eval.artys > 0) {
        return ResourceKind::ExplodingShell;
    }

    // Scale additional depots strictly by combat demand per depot (matching pick_next_building).
    let light_pressure = eval.lights as f32 / (light_d.max(1) as f32 * 35.0);
    let shell_pressure = if shell_d > 0 {
        eval.heavies as f32 / (shell_d as f32 * 14.0)
    } else {
        0.0
    };
    let exp_pressure = if exp_d > 0 {
        eval.artys as f32 / (exp_d as f32 * 10.0)
    } else {
        0.0
    };

    if shell_pressure >= light_pressure && shell_pressure >= exp_pressure && shell_d > 0 {
        ResourceKind::LightShell
    } else if exp_pressure >= light_pressure && exp_d > 0 {
        ResourceKind::ExplodingShell
    } else {
        ResourceKind::LightAmmo
    }
}

fn pick_new_factory_role(ai: &EnemyAiState, eval: &AiWorldEval) -> AiFactoryRole {
    let f_light = count_factory_role(&ai.factory_roles, AiFactoryRole::LightCombat);
    let f_supp = count_factory_role(&ai.factory_roles, AiFactoryRole::SupportAndLight);
    let f_lammo = count_factory_role(&ai.factory_roles, AiFactoryRole::LightAmmo);
    let f_plate = count_factory_role(&ai.factory_roles, AiFactoryRole::ArmorPlate);
    let f_lshell = count_factory_role(&ai.factory_roles, AiFactoryRole::LightShell);
    let f_heavy = count_factory_role(&ai.factory_roles, AiFactoryRole::HeavyCombat);
    let f_eshell = count_factory_role(&ai.factory_roles, AiFactoryRole::ExplodingShell);
    let f_arty = count_factory_role(&ai.factory_roles, AiFactoryRole::Artillery);

    // Core specialized lineup: each Factory gets one dedicated permanent job.
    if f_light == 0 {
        return AiFactoryRole::LightCombat;
    }
    if f_lammo == 0 {
        return AiFactoryRole::LightAmmo;
    }
    if f_supp == 0 {
        return AiFactoryRole::SupportAndLight;
    }
    if f_plate == 0 {
        return AiFactoryRole::ArmorPlate;
    }
    if f_lshell == 0 {
        return AiFactoryRole::LightShell;
    }
    if f_heavy == 0 {
        return AiFactoryRole::HeavyCombat;
    }
    if f_eshell == 0 {
        return AiFactoryRole::ExplodingShell;
    }
    if f_arty == 0 {
        return AiFactoryRole::Artillery;
    }

    // Unbounded late-game scaling: reinforce bottlenecks first, then expand combat lines.
    if eval.waiting_light_ammo >= 3
        || (eval.light_ammo_stock < 140.0 && eval.lights >= 18 * f_lammo)
    {
        return AiFactoryRole::LightAmmo;
    }
    if eval.waiting_light_shell >= 2
        || (eval.light_shell_stock < 90.0 && eval.heavies >= 10 * f_lshell)
    {
        return AiFactoryRole::LightShell;
    }
    if eval.waiting_exp_shell >= 2 || (eval.exp_shell_stock < 70.0 && eval.artys >= 8 * f_eshell) {
        return AiFactoryRole::ExplodingShell;
    }
    if eval.red_armor_plates < 18.0 * f_heavy as f32 && f_plate < f_heavy {
        return AiFactoryRole::ArmorPlate;
    }

    let total_light_facs = f_light + f_supp;
    if total_light_facs >= (f_heavy + 1) * 2 {
        AiFactoryRole::HeavyCombat
    } else if total_light_facs >= (f_arty + 1) * 3 {
        AiFactoryRole::Artillery
    } else {
        AiFactoryRole::LightCombat
    }
}

fn desired_support_drone(eval: &AiWorldEval, cfg: &GameConfig) -> Option<DroneKind> {
    let total_combat = eval.lights + eval.heavies + eval.artys;
    let has_ammo_drop =
        eval.count_b(BuildingKind::AmmoDepot) > 0 || eval.count_b(BuildingKind::SupplyCache) > 0;

    // Upgrade economy with faster specialist Harvesters/Constructors/Miners once Factory #3 is online.
    // Only count patches within practical hauling distance of Red's Hub so far-away scouted patches
    // don't trigger Harvester/Miner spam into enemy territory.
    let nearby_scrap = eval
        .revealed_scrap_nodes
        .iter()
        .filter(|&&p| eval.hub_pos.distance(p) <= 1800.0)
        .count();
    let nearby_ore = eval
        .revealed_ore_nodes
        .iter()
        .filter(|&&p| eval.hub_pos.distance(p) <= 1800.0)
        .count();
    let target_harvesters = if nearby_scrap == 0 {
        0
    } else {
        (2 + nearby_scrap / 2).min(6)
    };
    let target_miners = if nearby_ore == 0 {
        0
    } else {
        (1 + nearby_ore / 2).min(4)
    };
    let target_constructors = 2 + eval.count_b(BuildingKind::Factory) / 4;

    if eval.count_d(DroneKind::Harvester) < target_harvesters.min(2) {
        return Some(DroneKind::Harvester);
    }
    if eval.count_d(DroneKind::Constructor) < 1 {
        return Some(DroneKind::Constructor);
    }

    let target_recharge =
        (1 + (eval.heavies + eval.artys) / 8).max(cfg.enemy_ai.target_recharge_drones.min(1));
    let target_supply = (1 + total_combat / 12).max(cfg.enemy_ai.target_supply_drones.min(1));
    let target_repair = (1 + total_combat / 18).max(cfg.enemy_ai.target_repair_drones.min(1));
    let target_haulers = (1 + total_combat / 25).max(cfg.enemy_ai.target_haulers);

    if eval.lights < 4 {
        return None;
    }
    if eval.count_d(DroneKind::Tanker) < 1 {
        return Some(DroneKind::Tanker);
    }
    if has_ammo_drop && eval.count_d(DroneKind::Supply) < 1 {
        return Some(DroneKind::Supply);
    }
    if eval.count_b(BuildingKind::LaunchStation) > 0
        && eval.count_d(DroneKind::Surveillance) < 2
        && eval.lights >= 8
    {
        return Some(DroneKind::Surveillance);
    }
    if eval.lights < 20 {
        return None;
    }
    if eval.count_d(DroneKind::Repair) < 1 {
        return Some(DroneKind::Repair);
    }
    if eval.lights >= 22 && eval.count_d(DroneKind::Harvester) < target_harvesters {
        return Some(DroneKind::Harvester);
    }
    if eval.lights >= 22 && eval.count_d(DroneKind::Constructor) < target_constructors {
        return Some(DroneKind::Constructor);
    }
    if eval.lights >= 22 && eval.count_d(DroneKind::Miner) < target_miners {
        return Some(DroneKind::Miner);
    }
    if eval.count_b(BuildingKind::RepairStation) > 0
        && eval.count_d(DroneKind::Hauler) < target_haulers
    {
        return Some(DroneKind::Hauler);
    }
    if eval.lights >= 8 && eval.count_d(DroneKind::Tanker) < target_recharge {
        return Some(DroneKind::Tanker);
    }
    if eval.lights >= 8 && has_ammo_drop && eval.count_d(DroneKind::Supply) < target_supply {
        return Some(DroneKind::Supply);
    }
    if eval.lights >= 10 && eval.count_d(DroneKind::Repair) < target_repair {
        return Some(DroneKind::Repair);
    }
    None
}

pub fn assign_and_configure_specialized_buildings(
    ai: &mut EnemyAiState,
    eval: &AiWorldEval,
    cfg: &GameConfig,
    bldgs_q: &mut EnemyAiBuildingQuery,
) {
    let built_warehouses = eval.built_warehouses;
    let support_pick = desired_support_drone(eval, cfg);

    // Pre-pass: assign permanent roles to any newly completed Red Warehouses, Ammo Depots, and Factories.
    let mut new_warehouses = Vec::new();
    let mut new_depots = Vec::new();
    let mut new_factories = Vec::new();
    for (e, f, b, _, _, _, _, _, _, _, _, _) in bldgs_q.iter() {
        if *f != Faction::Red {
            continue;
        }
        match b.kind {
            BuildingKind::Warehouse if !ai.warehouse_roles.contains_key(&e) => {
                new_warehouses.push(e);
            }
            BuildingKind::AmmoDepot if !ai.ammo_depot_roles.contains_key(&e) => {
                new_depots.push(e);
            }
            BuildingKind::Factory if !ai.factory_roles.contains_key(&e) => {
                new_factories.push(e);
            }
            _ => {}
        }
    }
    for e in new_warehouses {
        let role = pick_new_warehouse_role(ai, eval);
        ai.warehouse_roles.insert(e, role);
    }
    for e in new_depots {
        let role = pick_new_ammo_depot_role(ai, eval);
        ai.ammo_depot_roles.insert(e, role);
    }
    for e in new_factories {
        let role = pick_new_factory_role(ai, eval);
        ai.factory_roles.insert(e, role);
    }

    let light_ammo_depots = count_depot_role(&ai.ammo_depot_roles, ResourceKind::LightAmmo).max(1);
    let light_shell_depots = count_depot_role(&ai.ammo_depot_roles, ResourceKind::LightShell);
    let exp_shell_depots = count_depot_role(&ai.ammo_depot_roles, ResourceKind::ExplodingShell);
    let heavy_facs = count_factory_role(&ai.factory_roles, AiFactoryRole::HeavyCombat).max(1);

    // Apply filters, recipes, and per-line pausing to all built Red structures.
    for (e, f, b, _, _, mut inv, fac_state, prod_paused, _, _, _, _) in bldgs_q.iter_mut() {
        if *f != Faction::Red {
            continue;
        }
        match b.kind {
            BuildingKind::Warehouse => {
                let role = ai
                    .warehouse_roles
                    .get(&e)
                    .copied()
                    .unwrap_or(AiWarehouseRole::Metal);
                let mut mask = ResourceMask::EMPTY;
                match role {
                    AiWarehouseRole::Metal => {
                        mask.insert(ResourceKind::Metal);
                        // While Red only has 1 Warehouse, allow BatteryPack, ArmorPlate & CopperWire
                        // there too so early Recycling Plants don't back up before Warehouse #2 finishes.
                        if built_warehouses < 2 {
                            mask.insert(ResourceKind::BatteryPack);
                            mask.insert(ResourceKind::ArmorPlate);
                            mask.insert(ResourceKind::CopperWire);
                        }
                    }
                    AiWarehouseRole::Components => {
                        mask.insert(ResourceKind::BatteryPack);
                        mask.insert(ResourceKind::ArmorPlate);
                        mask.insert(ResourceKind::CopperWire);
                        // Overflow storage for RecyclingPlant's 5% LightAmmo byproduct when AmmoDepots are full
                        mask.insert(ResourceKind::LightAmmo);
                    }
                }
                if inv.allowed_mask != Some(mask) {
                    inv.allowed_mask = Some(mask);
                }
            }
            BuildingKind::AmmoDepot => {
                let kind = ai
                    .ammo_depot_roles
                    .get(&e)
                    .copied()
                    .unwrap_or(ResourceKind::LightAmmo);
                let mask = ResourceMask::from_kind(kind);
                if inv.allowed_mask != Some(mask) {
                    inv.allowed_mask = Some(mask);
                }
            }
            BuildingKind::SupplyCache => {
                // Dedicated BatteryPack staging cache so Supply Drones & Light Combat never starve for power.
                let mask = ResourceMask::from_kind(ResourceKind::BatteryPack);
                if inv.allowed_mask != Some(mask) {
                    inv.allowed_mask = Some(mask);
                }
            }
            BuildingKind::Factory => {
                let Some(mut fac) = fac_state else {
                    continue;
                };
                let role = ai
                    .factory_roles
                    .get(&e)
                    .copied()
                    .unwrap_or(AiFactoryRole::LightCombat);

                let (pick, should_pause, allow_mid_switch) = match role {
                    AiFactoryRole::LightCombat => (
                        FactoryRecipe::Drone(DroneKind::LightCombat),
                        eval.waiting_light_ammo >= 8,
                        true,
                    ),
                    AiFactoryRole::SupportAndLight => {
                        if let Some(sup) = support_pick {
                            (FactoryRecipe::Drone(sup), false, false)
                        } else {
                            (
                                FactoryRecipe::Drone(DroneKind::LightCombat),
                                eval.waiting_light_ammo >= 8,
                                false,
                            )
                        }
                    }
                    AiFactoryRole::LightAmmo => (
                        FactoryRecipe::Ammo(ResourceKind::LightAmmo),
                        eval.light_ammo_stock >= 300.0 * light_ammo_depots as f32,
                        true,
                    ),
                    AiFactoryRole::ArmorPlate => (
                        FactoryRecipe::ArmorPlate,
                        eval.red_armor_plates >= 48.0 * heavy_facs as f32,
                        true,
                    ),
                    AiFactoryRole::LightShell => (
                        FactoryRecipe::Ammo(ResourceKind::LightShell),
                        light_shell_depots > 0
                            && eval.light_shell_stock >= 300.0 * light_shell_depots as f32,
                        true,
                    ),
                    AiFactoryRole::HeavyCombat => (
                        FactoryRecipe::Drone(DroneKind::HeavyCombat),
                        eval.waiting_light_shell >= 4
                            || (light_shell_depots == 0 && eval.light_shell_stock < 24.0),
                        true,
                    ),
                    AiFactoryRole::ExplodingShell => (
                        FactoryRecipe::Ammo(ResourceKind::ExplodingShell),
                        exp_shell_depots > 0
                            && eval.exp_shell_stock >= 300.0 * exp_shell_depots as f32,
                        true,
                    ),
                    AiFactoryRole::Artillery => (
                        FactoryRecipe::Drone(DroneKind::Artillery),
                        eval.waiting_exp_shell >= 3
                            || (exp_shell_depots == 0 && eval.exp_shell_stock < 16.0),
                        true,
                    ),
                };

                if let Some(mut pp) = prod_paused {
                    pp.0 = should_pause;
                }

                if fac.selected != Some(pick) {
                    if allow_mid_switch {
                        // Dedicated permanent-role factory: lock onto its assigned recipe immediately.
                        fac.selected = Some(pick);
                    } else if fac.switch_timer <= 0.0
                        && (fac.progress <= 1.6 || fac.active.is_none())
                    {
                        fac.selected = Some(pick);
                    }
                }
            }
            _ => {}
        }
    }
}
