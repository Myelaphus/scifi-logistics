use bevy::prelude::*;
use std::collections::HashSet;

use crate::config::GameConfig;
use crate::fog::FogOfWar;
use crate::logistics::snapshot::{BuildingSnap, HubSnap, OreSnap, ScrapSnap, SiteSnap, UnitSnap};
use crate::logistics::transport::{dest_free_space, find_best_delivery_dest};
use crate::types::*;

/// Picks the preferred recharge destination for a unit: always prefers the nearest
/// powered `RechargeStation` over the Hub when available (falling back to the deployed
/// Hub only if no powered RechargeStation exists or the drone lacks power to reach it).
#[allow(clippy::too_many_arguments)]
pub fn pick_preferred_charger(
    faction: Faction,
    from: Vec2,
    power_current: f32,
    speed: f32,
    move_power_drain: f32,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    cfg: &GameConfig,
) -> Option<(Entity, Vec2, f32)> {
    let best_station = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction && b.kind == BuildingKind::RechargeStation && b.power_eff > 0.05
        })
        .min_by(|a, b| from.distance(a.pos).total_cmp(&from.distance(b.pos)))
        .map(|b| (b.entity, b.pos, b.service_radius));

    let best_hub = hubs
        .iter()
        .filter(|h| h.faction == faction)
        .min_by(|a, b| from.distance(a.pos).total_cmp(&from.distance(b.pos)))
        .map(|h| (h.entity, h.pos, cfg.power.hub_service_radius));

    if let Some((se, spos, srad)) = best_station {
        let dist = from.distance(spos);
        let travel_cost = (dist / speed.max(1.0)) * move_power_drain;
        let hub_closer = best_hub.is_some_and(|(_, hpos, _)| from.distance(hpos) < dist);
        if !hub_closer || travel_cost <= power_current * 0.95 {
            return Some((se, spos, srad));
        }
    }
    best_hub
}

pub fn find_metal_source(
    faction: Faction,
    pos: Vec2,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    min_amount: f32,
) -> Option<Entity> {
    let mut best: Option<(Entity, f32)> = None;
    for b in bldgs {
        if b.faction == faction
            && b.kind == BuildingKind::Warehouse
            && b.amount(ResourceKind::Metal) >= min_amount
        {
            let d = pos.distance(b.pos);
            if best.is_none_or(|x| d < x.1) {
                best = Some((b.entity, d));
            }
        }
    }
    for h in hubs {
        if h.faction == faction && h.metal >= min_amount {
            let d = pos.distance(h.pos);
            if best.is_none_or(|x| d < x.1) {
                best = Some((h.entity, d));
            }
        }
    }
    best.map(|(e, _)| e)
}

/// Nearest valid storage dropoff for a Constructor's salvaged/leftover Metal:
/// prefers accepting Warehouses (not queued for demolition), falling back to a deployed Hub.
fn find_constructor_metal_dropoff(
    faction: Faction,
    pos: Vec2,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
) -> Option<Entity> {
    if let Some(wh) = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && !b.has_demo
                && b.kind == BuildingKind::Warehouse
                && b.accepts(ResourceKind::Metal)
                && b.free_space >= 0.5
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
    {
        return Some(wh.entity);
    }
    hubs.iter()
        .filter(|h| h.faction == faction && h.free_space >= 0.5)
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        .map(|h| h.entity)
}

pub fn pick_constructor_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    claimed_repair: &mut HashSet<Entity>,
) -> Option<WorkerBehavior> {
    // 0. Deliver any carried non-Metal resources first (e.g., evacuated from a demolishing structure)
    for &res in &ResourceKind::ALL {
        if res == ResourceKind::Metal || inv.amount(res) <= 0.05 {
            continue;
        }
        if let Some(dest) = find_best_delivery_dest(faction, pos, res, bldgs, hubs, sites, None) {
            return Some(WorkerBehavior::TransportDeliver {
                dest,
                resource: res,
            });
        }
    }

    // 1. Evacuate delivered Metal from cancelled partial constructions before they despawn
    let mut cancelled_sites: Vec<&SiteSnap> = sites
        .iter()
        .filter(|s| s.faction == faction && s.cancelled && s.evacuable_metal() > 0.05)
        .collect();
    cancelled_sites.sort_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));
    for site in cancelled_sites {
        if inv.free_space() <= 0.5 {
            if inv.amount(ResourceKind::Metal) > 0.05
                && let Some(dest) = find_constructor_metal_dropoff(faction, pos, bldgs, hubs)
            {
                return Some(WorkerBehavior::TransportDeliver {
                    dest,
                    resource: ResourceKind::Metal,
                });
            }
            break;
        }
        if let Some(dest) = find_best_delivery_dest(
            faction,
            pos,
            ResourceKind::Metal,
            bldgs,
            hubs,
            sites,
            Some(site.entity),
        ) {
            let space = dest_free_space(dest, ResourceKind::Metal, bldgs, hubs, sites);
            let amt = inv.free_space().min(site.evacuable_metal()).min(space);
            if amt > 0.05 {
                return Some(WorkerBehavior::TransportPickup {
                    source: site.entity,
                    dest,
                    resource: ResourceKind::Metal,
                    amount: amt,
                });
            }
        }
    }

    // 2. Demolition orders (Constructor-only): evacuate any stored resources first,
    //    then salvage building metal into Constructor inventory (depositing at Warehouse when full).
    let mut demo_bldgs: Vec<&BuildingSnap> = bldgs
        .iter()
        .filter(|b| b.faction == faction && b.has_demo)
        .collect();
    demo_bldgs.sort_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));
    for b in demo_bldgs {
        if b.total_stored() > 0.05 {
            // Building still has stored materials: must evacuate them before demolishing.
            if inv.free_space() <= 0.5 {
                if inv.amount(ResourceKind::Metal) > 0.05
                    && let Some(dest) = find_constructor_metal_dropoff(faction, pos, bldgs, hubs)
                {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest,
                        resource: ResourceKind::Metal,
                    });
                }
                continue;
            }
            for &(res, avail) in &b.rejected_resources {
                if avail <= 0.05 {
                    continue;
                }
                if let Some(dest) =
                    find_best_delivery_dest(faction, pos, res, bldgs, hubs, sites, Some(b.entity))
                {
                    let space = dest_free_space(dest, res, bldgs, hubs, sites);
                    let amt = inv.free_space().min(avail).min(space);
                    if amt > 0.05 {
                        return Some(WorkerBehavior::TransportPickup {
                            source: b.entity,
                            dest,
                            resource: res,
                            amount: amt,
                        });
                    }
                }
            }
            // Stored resources remain (in-flight evacuation or waiting for storage space): do not demolish yet.
            continue;
        }

        // Building is empty: ready to demolish. If inventory is full and demolition yields Metal,
        // deposit carried Metal at a Warehouse (or Hub) first.
        if b.demolition_refund_remaining > 0.01 && inv.free_space() <= 0.5 {
            if inv.amount(ResourceKind::Metal) > 0.05
                && let Some(dest) = find_constructor_metal_dropoff(faction, pos, bldgs, hubs)
            {
                return Some(WorkerBehavior::TransportDeliver {
                    dest,
                    resource: ResourceKind::Metal,
                });
            }
            continue;
        }
        return Some(WorkerBehavior::Demolishing(b.entity));
    }

    let find_ctor_metal = || {
        find_metal_source(faction, pos, bldgs, hubs, 1.0).or_else(|| {
            bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && b.kind == BuildingKind::Smelter
                        && b.amount(ResourceKind::Metal) >= 1.0
                })
                .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                .map(|b| b.entity)
        })
    };

    // 3. Strict FIFO order for active (non-cancelled) queued construction sites
    if let Some(site) = sites.iter().find(|s| s.faction == faction && !s.cancelled) {
        if site.metal_needed > 0.01 {
            if inv.amount(ResourceKind::Metal) > 0.1 || site.uncovered_metal() <= 0.01 {
                return Some(WorkerBehavior::BuildingSite(site.entity));
            }
            if let Some(src) = find_ctor_metal() {
                return Some(WorkerBehavior::FetchingMetalForBuild {
                    source: src,
                    site: site.entity,
                });
            }
            return None;
        }
        return Some(WorkerBehavior::BuildingSite(site.entity));
    }

    // 4. Repair damaged friendly buildings (Constructor-only; excluding trenches & demolition targets)
    if let Some(b) = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && b.kind != BuildingKind::Trench
                && !b.has_demo
                && b.health < b.max_health - 2.0
                && !claimed_repair.contains(&b.entity)
        })
        .min_by(|a, b| (a.health / a.max_health).total_cmp(&(b.health / b.max_health)))
    {
        if inv.amount(ResourceKind::Metal) < 1.0 {
            if let Some(src) = find_ctor_metal() {
                return Some(WorkerBehavior::RefillingRepairMetal(src));
            }
            return None;
        }
        claimed_repair.insert(b.entity);
        return Some(WorkerBehavior::RepairingTarget(b.entity));
    }

    // 5. Otherwise idle while holding salvaged/leftover Metal: deposit at Warehouse (or Hub)
    if inv.amount(ResourceKind::Metal) > 0.05
        && let Some(dest) = find_constructor_metal_dropoff(faction, pos, bldgs, hubs)
    {
        return Some(WorkerBehavior::TransportDeliver {
            dest,
            resource: ResourceKind::Metal,
        });
    }

    None
}

fn find_raw_dropoff(
    faction: Faction,
    pos: Vec2,
    bldgs: &[BuildingSnap],
    res: ResourceKind,
    processor_kind: BuildingKind,
) -> Option<Entity> {
    bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && !b.has_demo
                && b.kind == processor_kind
                && b.free_space_for(res) >= 1.0
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        .or_else(|| {
            bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && !b.has_demo
                        && b.kind == BuildingKind::Warehouse
                        && b.accepts(res)
                        && b.free_space_for(res) >= 1.0
                })
                .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })
        .map(|b| b.entity)
}

pub fn pick_miner_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    ores: &[OreSnap],
    fog: &FogOfWar,
    assigned_ore: Option<Entity>,
) -> Option<WorkerBehavior> {
    let carrying_ore = inv.amount(ResourceKind::Ore);
    let dropoff = find_raw_dropoff(
        faction,
        pos,
        bldgs,
        ResourceKind::Ore,
        BuildingKind::Smelter,
    );

    if inv.free_space() <= 0.5 && carrying_ore > 0.1 {
        return dropoff.map(WorkerBehavior::DepositingOre);
    }

    let deposit = if let Some(target_ore) = assigned_ore {
        ores.iter()
            .find(|o| o.entity == target_ore && o.remaining > 0.05)
    } else {
        ores.iter()
            .filter(|o| o.remaining > 0.05 && fog.is_revealed(faction, o.pos))
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
    };

    if let Some(d) = deposit
        && (dropoff.is_some() || inv.free_space() > 0.5)
    {
        return Some(WorkerBehavior::Mining(d.entity));
    }

    if carrying_ore > 0.1 {
        return dropoff.map(WorkerBehavior::DepositingOre);
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub fn pick_harvester_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    scraps: &[ScrapSnap],
    ores: &[OreSnap],
    fog: &FogOfWar,
    assigned_node: Option<Entity>,
) -> Option<WorkerBehavior> {
    let carrying_scrap = inv.amount(ResourceKind::Scrap);
    let carrying_ore = inv.amount(ResourceKind::Ore);

    let scrap_dropoff = find_raw_dropoff(
        faction,
        pos,
        bldgs,
        ResourceKind::Scrap,
        BuildingKind::RecyclingPlant,
    );
    let ore_dropoff = find_raw_dropoff(
        faction,
        pos,
        bldgs,
        ResourceKind::Ore,
        BuildingKind::Smelter,
    );

    if inv.free_space() <= 0.5 {
        if carrying_scrap > 0.1 {
            return scrap_dropoff.map(WorkerBehavior::DepositingScrap);
        }
        if carrying_ore > 0.1 {
            return ore_dropoff.map(WorkerBehavior::DepositingOre);
        }
    }

    if let Some(target) = assigned_node {
        if let Some(s) = scraps
            .iter()
            .find(|s| s.entity == target && s.remaining > 0.05)
        {
            if carrying_ore > 0.1
                && let Some(d) = ore_dropoff
            {
                return Some(WorkerBehavior::DepositingOre(d));
            }
            if scrap_dropoff.is_some() || inv.free_space() > 0.5 {
                return Some(WorkerBehavior::HarvestingScrap(s.entity));
            }
        } else if let Some(o) = ores
            .iter()
            .find(|o| o.entity == target && o.remaining > 0.05)
        {
            if carrying_scrap > 0.1
                && let Some(d) = scrap_dropoff
            {
                return Some(WorkerBehavior::DepositingScrap(d));
            }
            if ore_dropoff.is_some() || inv.free_space() > 0.5 {
                return Some(WorkerBehavior::Mining(o.entity));
            }
        }
    } else {
        let nearest_scrap = scraps
            .iter()
            .filter(|s| s.remaining > 0.05 && fog.is_revealed(faction, s.pos))
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));
        let nearest_ore = ores
            .iter()
            .filter(|o| o.remaining > 0.05 && fog.is_revealed(faction, o.pos))
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));

        if let Some(s) = nearest_scrap {
            if carrying_ore > 0.1
                && let Some(d) = ore_dropoff
            {
                return Some(WorkerBehavior::DepositingOre(d));
            }
            if scrap_dropoff.is_some() || inv.free_space() > 0.5 {
                return Some(WorkerBehavior::HarvestingScrap(s.entity));
            }
        }
        if let Some(o) = nearest_ore {
            if carrying_scrap > 0.1
                && let Some(d) = scrap_dropoff
            {
                return Some(WorkerBehavior::DepositingScrap(d));
            }
            if ore_dropoff.is_some() || inv.free_space() > 0.5 {
                return Some(WorkerBehavior::Mining(o.entity));
            }
        }
    }

    if carrying_scrap > 0.1 {
        return scrap_dropoff.map(WorkerBehavior::DepositingScrap);
    }
    if carrying_ore > 0.1 {
        return ore_dropoff.map(WorkerBehavior::DepositingOre);
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub fn pick_recharge_job(
    faction: Faction,
    pos: Vec2,
    power: &Power,
    speed: f32,
    move_power_drain: f32,
    cfg: &GameConfig,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    units: &[UnitSnap],
    claimed: &mut HashSet<Entity>,
) -> Option<WorkerBehavior> {
    if power.fraction() < 0.55
        && let Some((ch, _, _)) = pick_preferred_charger(
            faction,
            pos,
            power.current,
            speed,
            move_power_drain,
            bldgs,
            hubs,
            cfg,
        )
    {
        return Some(WorkerBehavior::SeekingRecharge(ch));
    }
    if power.fraction() <= cfg.power.support_return_reserve_fraction + 0.05 {
        return None;
    }

    let target = units
        .iter()
        .filter(|u| {
            u.faction == faction
                && u.kind != DroneKind::Hub
                && u.kind != DroneKind::Recharge
                && !u.kind.uses_battery_packs()
                && !u.is_carried
                && u.power_frac < 0.78
                && !claimed.contains(&u.entity)
        })
        .min_by(|a, b| {
            let a_prio = if a.kind.is_combat() { 0 } else { 1 };
            let b_prio = if b.kind.is_combat() { 0 } else { 1 };
            a_prio
                .cmp(&b_prio)
                .then_with(|| a.power_frac.total_cmp(&b.power_frac))
        });

    if let Some(u) = target {
        claimed.insert(u.entity);
        return Some(WorkerBehavior::RechargingUnit(u.entity));
    }
    None
}

pub fn pick_repair_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    units: &[UnitSnap],
    claimed: &mut HashSet<Entity>,
) -> Option<WorkerBehavior> {
    if inv.amount(ResourceKind::Metal) < 5.0 {
        return find_metal_source(faction, pos, bldgs, hubs, 5.0)
            .map(WorkerBehavior::RefillingRepairMetal);
    }

    let unit_target = units
        .iter()
        .filter(|u| {
            u.faction == faction
                && u.kind != DroneKind::Hub
                && !u.is_carried
                && matches!(u.health_tier, DamageTier::Minor | DamageTier::Moderate)
                && !claimed.contains(&u.entity)
        })
        .min_by(|a, b| {
            let a_prio = if a.kind.is_combat() { 0 } else { 1 };
            let b_prio = if b.kind.is_combat() { 0 } else { 1 };
            a_prio
                .cmp(&b_prio)
                .then_with(|| a.health_frac.total_cmp(&b.health_frac))
        });

    if let Some(u) = unit_target {
        claimed.insert(u.entity);
        return Some(WorkerBehavior::RepairingTarget(u.entity));
    }
    None
}

pub fn pick_supply_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    units: &[UnitSnap],
    claimed: &mut HashSet<Entity>,
) -> Option<WorkerBehavior> {
    let has_battery = inv.amount(ResourceKind::BatteryPack) >= 1.0;

    let unit_target = units
        .iter()
        .filter(|u| {
            let needs_battery = u.kind.uses_battery_packs() && u.power_frac < 0.45 && has_battery;
            let needs_ammo =
                u.ammo_frac < 0.85 && u.ammo_kind.is_some_and(|ak| inv.amount(ak) >= 1.0);
            u.faction == faction
                && u.kind.is_combat()
                && u.health_tier != DamageTier::Heavy
                && !u.is_carried
                && !claimed.contains(&u.entity)
                && (needs_battery || needs_ammo)
        })
        .min_by(|a, b| {
            let a_crit = a.kind.uses_battery_packs() && a.power_frac < 0.25 && has_battery;
            let b_crit = b.kind.uses_battery_packs() && b.power_frac < 0.25 && has_battery;
            (b_crit as u8).cmp(&(a_crit as u8)).then_with(|| {
                let af = if a.kind.uses_battery_packs() && has_battery {
                    a.ammo_frac.min(a.power_frac)
                } else {
                    a.ammo_frac
                };
                let bf = if b.kind.uses_battery_packs() && has_battery {
                    b.ammo_frac.min(b.power_frac)
                } else {
                    b.ammo_frac
                };
                af.total_cmp(&bf)
            })
        });

    if let Some(u) = unit_target {
        claimed.insert(u.entity);
        return Some(WorkerBehavior::ResupplyingUnit(u.entity));
    }

    let light_needs_battery = inv.accepts(ResourceKind::BatteryPack)
        && !has_battery
        && units.iter().any(|u| {
            u.faction == faction
                && u.kind.uses_battery_packs()
                && u.health_tier != DamageTier::Heavy
                && !u.is_carried
                && u.power_frac < 0.55
        });

    let pack_cap = inv.dedicated_capacity(ResourceKind::BatteryPack);
    let pack_free = inv.free_space_for(ResourceKind::BatteryPack);
    let wants_packs = inv.accepts(ResourceKind::BatteryPack)
        && pack_free >= 1.0
        && if light_needs_battery {
            true
        } else if pack_cap > 0.0 {
            pack_free >= (pack_cap / 3.0).max(1.0) || inv.amount(ResourceKind::BatteryPack) < 1.0
        } else {
            inv.amount(ResourceKind::BatteryPack) < 8.0
        };

    let ammo_free = inv.general_free_space();
    let ammo_threshold = 15.0_f32.min(inv.general_capacity() * 0.5).max(1.0);
    let wants_ammo = ammo_free >= ammo_threshold
        && ResourceKind::ACTIVE_AMMO_TYPES
            .iter()
            .any(|&ak| inv.accepts(ak));

    if light_needs_battery && wants_packs {
        let pack_src = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && matches!(
                        b.kind,
                        BuildingKind::SupplyCache
                            | BuildingKind::AmmoDepot
                            | BuildingKind::Warehouse
                            | BuildingKind::RecyclingPlant
                    )
                    && b.amount(ResourceKind::BatteryPack) >= 1.0
            })
            .min_by(|a, b| {
                let a_cache = matches!(a.kind, BuildingKind::SupplyCache) as u8;
                let b_cache = matches!(b.kind, BuildingKind::SupplyCache) as u8;
                b_cache
                    .cmp(&a_cache)
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            });
        if let Some(src) = pack_src {
            return Some(WorkerBehavior::RefillingSupply(src.entity));
        }
    }

    if wants_packs || wants_ammo {
        let depot = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && matches!(b.kind, BuildingKind::SupplyCache | BuildingKind::AmmoDepot)
                    && ((wants_packs && b.amount(ResourceKind::BatteryPack) >= 1.0)
                        || (wants_ammo
                            && ResourceKind::ACTIVE_AMMO_TYPES
                                .iter()
                                .any(|&ak| b.amount(ak) >= 5.0 && inv.accepts(ak))))
            })
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));
        if let Some(d) = depot {
            return Some(WorkerBehavior::RefillingSupply(d.entity));
        }

        if wants_packs {
            let pack_src = bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && matches!(
                            b.kind,
                            BuildingKind::Warehouse | BuildingKind::RecyclingPlant
                        )
                        && b.amount(ResourceKind::BatteryPack) >= 1.0
                })
                .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));
            if let Some(src) = pack_src {
                return Some(WorkerBehavior::RefillingSupply(src.entity));
            }
        }

        let hub = hubs.iter().find(|h| {
            h.faction == faction
                && ((wants_packs && h.amount(ResourceKind::BatteryPack) >= 1.0)
                    || (wants_ammo
                        && ResourceKind::ACTIVE_AMMO_TYPES
                            .iter()
                            .any(|&ak| h.amount(ak) >= 5.0 && inv.accepts(ak))))
        });
        if let Some(h) = hub {
            return Some(WorkerBehavior::RefillingSupply(h.entity));
        }
    }

    None
}

pub fn pick_hauler_job(
    faction: Faction,
    pos: Vec2,
    bldgs: &[BuildingSnap],
    units: &[UnitSnap],
    claimed: &mut HashSet<Entity>,
) -> Option<WorkerBehavior> {
    let has_repair_station = bldgs
        .iter()
        .any(|b| b.faction == faction && b.kind == BuildingKind::RepairStation);
    if !has_repair_station {
        return None;
    }

    let target = units
        .iter()
        .filter(|u| {
            let at_repair_station = bldgs.iter().any(|b| {
                b.faction == faction
                    && b.kind == BuildingKind::RepairStation
                    && u.pos.distance(b.pos) <= b.service_radius
            });
            u.faction == faction
                && u.kind.size_class() <= SizeClass::Medium
                && u.health_tier == DamageTier::Heavy
                && !u.is_carried
                && !at_repair_station
                && !claimed.contains(&u.entity)
        })
        .min_by(|a, b| {
            let a_prio = if a.kind.is_combat() { 0 } else { 1 };
            let b_prio = if b.kind.is_combat() { 0 } else { 1 };
            a_prio
                .cmp(&b_prio)
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        });

    if let Some(u) = target {
        claimed.insert(u.entity);
        return Some(WorkerBehavior::FetchingDisabledUnit(u.entity));
    }
    None
}
