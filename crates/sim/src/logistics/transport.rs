use bevy::prelude::*;

use crate::logistics::snapshot::{BuildingSnap, HubSnap, SiteSnap};
use crate::types::*;

/// Unified transport job dispatcher for BOTH unassigned (`assign: None`) and manually assigned
/// (`assign: Some(TransportAssignment)`) Transport Drones.
///
/// Replaces the previous 2,350-line split between `pick_transport_job` and
/// `pick_assigned_transport_job` with a single declarative supply/demand priority matcher.
pub fn pick_transport_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    assign: Option<TransportAssignment>,
) -> Option<WorkerBehavior> {
    // -------------------------------------------------------------------------
    // 0. Deliver any already-carried cargo to a valid destination first
    // -------------------------------------------------------------------------
    if let Some(job) = pick_carried_delivery(faction, pos, inv, bldgs, hubs, sites, assign) {
        return Some(job);
    }

    let cap = inv.free_space();
    if cap < 1.0 {
        return None;
    }

    // -------------------------------------------------------------------------
    // 1. Scoped mode: manually assigned Transport Drone
    // -------------------------------------------------------------------------
    if let Some(asgn) = assign {
        return pick_scoped_transfer(faction, pos, cap, bldgs, hubs, sites, asgn);
    }

    // -------------------------------------------------------------------------
    // 2. Unassigned autonomous network priority waterfall
    // -------------------------------------------------------------------------
    // 2.1 Highest priority: feed active Hub with queued drone Metal deficit
    if let Some(job) = feed_hub_metal_deficit(faction, pos, cap, bldgs, hubs, false) {
        return Some(job);
    }

    // 2.2 Evacuate excluded resources from filtered storage buildings and non-required resources from Factories
    if let Some(job) = evacuate_rejected_storage(faction, pos, cap, bldgs, hubs, sites, None) {
        return Some(job);
    }

    // 2.3 Critically low active (unpaused) Factory inputs so production never stalls
    if let Some(job) = feed_factory_battery_packs(faction, pos, cap, bldgs, false, true, None) {
        return Some(job);
    }
    if let Some(job) = feed_factory_armor_plates(faction, pos, cap, bldgs, false, None) {
        return Some(job);
    }
    if let Some(job) = feed_metal_consumers(faction, pos, cap, bldgs, hubs, false, true, None) {
        return Some(job);
    }

    // 2.4 Urgent producer output unload when nearly full (including Ammo Factories so depots never starve)
    if let Some(job) = unload_smelter_metal(faction, pos, cap, bldgs, 45.0, None) {
        return Some(job);
    }
    if let Some(job) = unload_factory_ammo(faction, pos, cap, bldgs, 20.0, true, None) {
        return Some(job);
    }
    if let Some(job) = unload_recycling_outputs(faction, pos, cap, bldgs, 25.0, None) {
        return Some(job);
    }

    // 2.5 Feed active (unpaused) Smelters & Recycling Plants
    if let Some(job) = feed_smelter(faction, pos, cap, bldgs, false, None) {
        return Some(job);
    }
    if let Some(job) = feed_recycling_plant(faction, pos, cap, bldgs, false, None) {
        return Some(job);
    }

    // 2.6 Deliver Metal to queued construction sites in FIFO order
    if let Some(job) = feed_construction_sites(faction, pos, cap, bldgs, hubs, sites, None) {
        return Some(job);
    }

    // 2.7 Top off remaining active Battery Pack & Metal consumer buffers
    if let Some(job) = feed_factory_battery_packs(faction, pos, cap, bldgs, false, false, None) {
        return Some(job);
    }
    if let Some(job) = feed_metal_consumers(faction, pos, cap, bldgs, hubs, false, false, None) {
        return Some(job);
    }

    // 2.8 Routine producer output unload -> Warehouse
    if let Some(job) = unload_smelter_metal(faction, pos, cap, bldgs, 1.0, None) {
        return Some(job);
    }
    if let Some(job) = unload_recycling_outputs(faction, pos, cap, bldgs, 1.0, None) {
        return Some(job);
    }

    // 2.9 Unload Factory Ammo & ArmorPlate outputs
    if let Some(job) = unload_factory_ammo(faction, pos, cap, bldgs, 1.0, false, None) {
        return Some(job);
    }
    if let Some(job) = unload_factory_armor_plates(faction, pos, cap, bldgs, None) {
        return Some(job);
    }

    // 2.10 Move Ammo & Battery Packs from Warehouse -> AmmoDepot / SupplyCache
    if let Some(job) = stock_depots_from_warehouses(faction, pos, cap, bldgs, None, None) {
        return Some(job);
    }

    // 2.11 Lowest priority: feed paused buildings only when active production needs nothing
    if let Some(job) = feed_hub_metal_deficit(faction, pos, cap, bldgs, hubs, true) {
        return Some(job);
    }
    if let Some(job) = feed_factory_battery_packs(faction, pos, cap, bldgs, true, false, None) {
        return Some(job);
    }
    if let Some(job) = feed_factory_armor_plates(faction, pos, cap, bldgs, true, None) {
        return Some(job);
    }
    if let Some(job) = feed_metal_consumers(faction, pos, cap, bldgs, hubs, true, false, None) {
        return Some(job);
    }
    if let Some(job) = feed_smelter(faction, pos, cap, bldgs, true, None) {
        return Some(job);
    }
    if let Some(job) = feed_recycling_plant(faction, pos, cap, bldgs, true, None) {
        return Some(job);
    }

    None
}

// =============================================================================
// Carried Cargo Delivery (Shared by Assigned & Unassigned Transports)
// =============================================================================

fn pick_carried_delivery(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    assign: Option<TransportAssignment>,
) -> Option<WorkerBehavior> {
    for &res in &ResourceKind::ALL {
        if inv.amount(res) <= 0.1 {
            continue;
        }
        if let Some(asgn) = assign {
            // Assigned input delivery to the pinned target
            if asgn.focus.includes_input() {
                if let Some(tb) = bldgs
                    .iter()
                    .find(|b| b.entity == asgn.building && b.faction == faction)
                    && tb.accepts_as_input(res, 1.0)
                {
                    return Some(WorkerBehavior::TransportDeliver {
                        dest: tb.entity,
                        resource: res,
                    });
                }
                if res == ResourceKind::Metal {
                    if let Some(th) = hubs
                        .iter()
                        .find(|h| h.entity == asgn.building && h.faction == faction)
                        && th.free_space >= 1.0
                    {
                        return Some(WorkerBehavior::TransportDeliver {
                            dest: th.entity,
                            resource: res,
                        });
                    }
                    if let Some(ts) = sites
                        .iter()
                        .find(|s| s.entity == asgn.building && s.faction == faction)
                        && ts.metal_needed > 0.01
                    {
                        return Some(WorkerBehavior::TransportDeliver {
                            dest: ts.entity,
                            resource: res,
                        });
                    }
                }
            }
            if asgn.focus.includes_output()
                && let Some(dest) = find_best_delivery_dest(
                    faction,
                    pos,
                    res,
                    bldgs,
                    hubs,
                    sites,
                    Some(asgn.building),
                )
            {
                return Some(WorkerBehavior::TransportDeliver {
                    dest,
                    resource: res,
                });
            }
        } else if let Some(dest) =
            find_best_delivery_dest(faction, pos, res, bldgs, hubs, sites, None)
        {
            return Some(WorkerBehavior::TransportDeliver {
                dest,
                resource: res,
            });
        }
    }
    None
}

fn find_best_delivery_dest(
    faction: Faction,
    pos: Vec2,
    res: ResourceKind,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    exclude: Option<Entity>,
) -> Option<Entity> {
    let not_excluded = |e: Entity| exclude != Some(e);

    if res == ResourceKind::Metal {
        if let Some(hub) = hubs.iter().find(|h| {
            h.faction == faction
                && not_excluded(h.entity)
                && !h.is_paused
                && h.queued_metal_needed > h.metal + 0.01
                && h.free_space >= 1.0
        }) {
            return Some(hub.entity);
        }
        if let Some(site) = sites
            .iter()
            .find(|s| s.faction == faction && not_excluded(s.entity) && s.uncovered_metal() > 0.01)
        {
            return Some(site.entity);
        }
    }

    if res.is_ammo()
        && let Some(d) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && not_excluded(b.entity)
                    && matches!(b.kind, BuildingKind::AmmoDepot | BuildingKind::SupplyCache)
                    && b.accepts(res)
                    && b.free_space >= 1.0
            })
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
    {
        return Some(d.entity);
    }

    if res == ResourceKind::ArmorPlate
        && let Some(fac) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && not_excluded(b.entity)
                    && b.kind == BuildingKind::Factory
                    && b.needs_armor_plates > 0.0
                    && b.free_space_for(res) >= 1.0
            })
            .min_by(|a, b| {
                (a.is_paused as u8)
                    .cmp(&(b.is_paused as u8))
                    .then_with(|| a.amount(res).total_cmp(&b.amount(res)))
            })
    {
        return Some(fac.entity);
    }

    if res == ResourceKind::BatteryPack {
        if let Some(fac) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && not_excluded(b.entity)
                    && b.kind == BuildingKind::Factory
                    && b.needs_battery_packs > 0.0
                    && b.free_space_for(res) >= 1.0
            })
            .min_by(|a, b| {
                (a.is_paused as u8)
                    .cmp(&(b.is_paused as u8))
                    .then_with(|| a.amount(res).total_cmp(&b.amount(res)))
            })
        {
            return Some(fac.entity);
        }
        if let Some(sc) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && not_excluded(b.entity)
                    && b.kind == BuildingKind::SupplyCache
                    && b.accepts(res)
                    && b.free_space >= 1.0
            })
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        {
            return Some(sc.entity);
        }
    }

    if matches!(res, ResourceKind::Ore | ResourceKind::ScrapMetal)
        && let Some(sm) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && not_excluded(b.entity)
                    && b.kind == BuildingKind::Smelter
                    && b.free_space_for(res) >= 1.0
            })
            .min_by(|a, b| {
                (a.is_paused as u8)
                    .cmp(&(b.is_paused as u8))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            })
    {
        return Some(sm.entity);
    }

    if res == ResourceKind::Scrap
        && let Some(rp) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && not_excluded(b.entity)
                    && b.kind == BuildingKind::RecyclingPlant
                    && b.free_space_for(res) >= 1.0
            })
            .min_by(|a, b| {
                (a.is_paused as u8)
                    .cmp(&(b.is_paused as u8))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            })
    {
        return Some(rp.entity);
    }

    if res == ResourceKind::Metal
        && let Some(cons) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && not_excluded(b.entity)
                    && matches!(b.kind, BuildingKind::Factory | BuildingKind::RepairStation)
                    && b.accepts_as_input(res, 1.0)
            })
            .min_by(|a, b| {
                (a.is_paused as u8)
                    .cmp(&(b.is_paused as u8))
                    .then_with(|| a.amount(res).total_cmp(&b.amount(res)))
            })
    {
        return Some(cons.entity);
    }

    // Fallback: nearest accepting Warehouse
    if let Some(wh) = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && not_excluded(b.entity)
                && b.kind == BuildingKind::Warehouse
                && b.accepts(res)
                && b.free_space >= 1.0
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
    {
        return Some(wh.entity);
    }

    // Final fallback for Metal: deployed Hub
    if res == ResourceKind::Metal
        && let Some(h) = hubs
            .iter()
            .find(|h| h.faction == faction && not_excluded(h.entity) && h.free_space >= 1.0)
    {
        return Some(h.entity);
    }

    None
}

// =============================================================================
// Scoped Dispatch for Assigned Transport Drones
// =============================================================================

fn pick_scoped_transfer(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    asgn: TransportAssignment,
) -> Option<WorkerBehavior> {
    let target = asgn.building;

    // Assigned to a Construction Site
    if let Some(site) = sites
        .iter()
        .find(|s| s.entity == target && s.faction == faction)
    {
        if asgn.focus.includes_input() {
            return feed_construction_sites(
                faction,
                pos,
                cap,
                bldgs,
                hubs,
                std::slice::from_ref(site),
                Some(target),
            );
        }
        return None;
    }

    // Assigned to a deployed Hub
    if let Some(hub) = hubs
        .iter()
        .find(|h| h.entity == target && h.faction == faction)
    {
        if asgn.focus.includes_input() && hub.free_space >= 1.0 {
            let need = if hub.metal_deficit() > 0.01 {
                hub.metal_deficit()
            } else {
                hub.free_space
            };
            if let Some((src, avail)) =
                find_metal_supply_for(faction, pos, bldgs, &[], Some(target))
            {
                let amt = cap.min(need).min(avail);
                if amt >= 0.5 {
                    return Some(WorkerBehavior::TransportPickup {
                        source: src,
                        dest: target,
                        resource: ResourceKind::Metal,
                        amount: amt,
                    });
                }
            }
        }
        if asgn.focus.includes_output() && hub.metal_surplus() >= 1.0 {
            let avail = hub.metal_surplus();
            if let Some(dest) = find_best_delivery_dest(
                faction,
                pos,
                ResourceKind::Metal,
                bldgs,
                hubs,
                sites,
                Some(target),
            ) {
                let space = dest_free_space(dest, ResourceKind::Metal, bldgs, hubs, sites);
                let amt = cap.min(avail).min(space);
                if amt >= 0.5 {
                    return Some(WorkerBehavior::TransportPickup {
                        source: target,
                        dest,
                        resource: ResourceKind::Metal,
                        amount: amt,
                    });
                }
            }
        }
        return None;
    }

    // Assigned to a completed Building
    let bldg = bldgs
        .iter()
        .find(|b| b.entity == target && b.faction == faction)?;

    if asgn.focus.includes_input() {
        let input_job = match bldg.kind {
            BuildingKind::Smelter => {
                feed_smelter(faction, pos, cap, bldgs, bldg.is_paused, Some(target))
            }
            BuildingKind::RecyclingPlant => {
                feed_recycling_plant(faction, pos, cap, bldgs, bldg.is_paused, Some(target))
            }
            BuildingKind::Factory => feed_factory_battery_packs(
                faction,
                pos,
                cap,
                bldgs,
                bldg.is_paused,
                false,
                Some(target),
            )
            .or_else(|| {
                feed_factory_armor_plates(faction, pos, cap, bldgs, bldg.is_paused, Some(target))
            })
            .or_else(|| {
                feed_metal_consumers(
                    faction,
                    pos,
                    cap,
                    bldgs,
                    hubs,
                    bldg.is_paused,
                    false,
                    Some(target),
                )
            }),
            BuildingKind::RepairStation => feed_metal_consumers(
                faction,
                pos,
                cap,
                bldgs,
                hubs,
                bldg.is_paused,
                false,
                Some(target),
            ),
            BuildingKind::AmmoDepot | BuildingKind::SupplyCache => {
                stock_depots_from_warehouses(faction, pos, cap, bldgs, None, Some(target)).or_else(
                    || {
                        // Also allow pulling directly from Factories/RecyclingPlants into this depot/cache
                        pull_into_storage(faction, pos, cap, bldgs, bldg)
                    },
                )
            }
            BuildingKind::Warehouse => pull_into_storage(faction, pos, cap, bldgs, bldg),
            _ => None,
        };
        if input_job.is_some() {
            return input_job;
        }
    }

    if asgn.focus.includes_output() {
        let output_job = match bldg.kind {
            BuildingKind::Smelter => {
                unload_smelter_metal(faction, pos, cap, bldgs, 1.0, Some(target))
            }
            BuildingKind::RecyclingPlant => {
                unload_recycling_outputs(faction, pos, cap, bldgs, 1.0, Some(target))
            }
            BuildingKind::Factory => {
                evacuate_rejected_storage(faction, pos, cap, bldgs, hubs, sites, Some(target))
                    .or_else(|| {
                        unload_factory_ammo(faction, pos, cap, bldgs, 1.0, false, Some(target))
                    })
                    .or_else(|| unload_factory_armor_plates(faction, pos, cap, bldgs, Some(target)))
            }
            BuildingKind::Warehouse | BuildingKind::AmmoDepot | BuildingKind::SupplyCache => {
                evacuate_rejected_storage(faction, pos, cap, bldgs, hubs, sites, Some(target))
                    .or_else(|| push_from_storage(faction, pos, cap, bldgs, hubs, sites, bldg))
            }
            _ => None,
        };
        if output_job.is_some() {
            return output_job;
        }
    }

    None
}

fn pull_into_storage(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    dest: &BuildingSnap,
) -> Option<WorkerBehavior> {
    if dest.free_space < 1.0 {
        return None;
    }
    for &res in &ResourceKind::ALL {
        if !dest.accepts_as_input(res, 1.0) {
            continue;
        }
        let src = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && b.entity != dest.entity
                    && !matches!(b.kind, BuildingKind::Warehouse)
                    && b.offers_as_output(res, 1.0)
            })
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));
        if let Some(s) = src {
            let amt = cap.min(s.amount(res)).min(dest.free_space);
            if amt >= 0.5 {
                return Some(WorkerBehavior::TransportPickup {
                    source: s.entity,
                    dest: dest.entity,
                    resource: res,
                    amount: amt,
                });
            }
        }
    }
    None
}

fn push_from_storage(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    src: &BuildingSnap,
) -> Option<WorkerBehavior> {
    for &res in &ResourceKind::ALL {
        let avail = src.amount(res);
        if avail < 1.0 {
            continue;
        }
        // Only push out to real consumers/depots/sites/hubs, not ping-ponging between Warehouses
        let dest_opt =
            find_best_delivery_dest(faction, pos, res, bldgs, hubs, sites, Some(src.entity))
                .filter(|&de| {
                    !bldgs
                        .iter()
                        .any(|b| b.entity == de && b.kind == BuildingKind::Warehouse)
                });
        if let Some(dest) = dest_opt {
            let space = dest_free_space(dest, res, bldgs, hubs, sites);
            let amt = cap.min(avail).min(space);
            if amt >= 0.5 {
                return Some(WorkerBehavior::TransportPickup {
                    source: src.entity,
                    dest,
                    resource: res,
                    amount: amt,
                });
            }
        }
    }
    None
}

// =============================================================================
// Modular Supply / Demand Rules
// =============================================================================

fn dest_free_space(
    dest: Entity,
    res: ResourceKind,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
) -> f32 {
    if let Some(b) = bldgs.iter().find(|b| b.entity == dest) {
        return b.free_space_for(res);
    }
    if let Some(h) = hubs.iter().find(|h| h.entity == dest) {
        return h.free_space;
    }
    if res == ResourceKind::Metal
        && let Some(s) = sites.iter().find(|s| s.entity == dest)
    {
        return s.uncovered_metal();
    }
    0.0
}

/// Finds the best Metal supply source (Idle Factory -> Warehouse -> Smelter -> Hub surplus).
fn find_metal_supply_for(
    faction: Faction,
    pos: Vec2,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    exclude: Option<Entity>,
) -> Option<(Entity, f32)> {
    let idle_fac = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && exclude != Some(b.entity)
                && b.kind == BuildingKind::Factory
                && b.offers_as_output(ResourceKind::Metal, 1.0)
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        .map(|b| (b.entity, b.amount(ResourceKind::Metal)));
    if idle_fac.is_some() {
        return idle_fac;
    }

    let wh = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && exclude != Some(b.entity)
                && b.kind == BuildingKind::Warehouse
                && b.amount(ResourceKind::Metal) >= 1.0
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        .map(|b| (b.entity, b.amount(ResourceKind::Metal)));
    if wh.is_some() {
        return wh;
    }

    let smelter = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && exclude != Some(b.entity)
                && b.kind == BuildingKind::Smelter
                && b.amount(ResourceKind::Metal) >= 1.0
        })
        .min_by(|a, b| {
            b.amount(ResourceKind::Metal)
                .total_cmp(&a.amount(ResourceKind::Metal))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })
        .map(|b| (b.entity, b.amount(ResourceKind::Metal)));
    if smelter.is_some() {
        return smelter;
    }

    hubs.iter()
        .filter(|h| h.faction == faction && exclude != Some(h.entity) && h.metal_surplus() >= 1.0)
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        .map(|h| (h.entity, h.metal_surplus()))
}

fn feed_hub_metal_deficit(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    want_paused: bool,
) -> Option<WorkerBehavior> {
    let hub = hubs.iter().find(|h| {
        h.faction == faction
            && h.is_paused == want_paused
            && h.metal_deficit() > 0.01
            && h.free_space >= 1.0
    })?;
    let need = hub.metal_deficit().min(hub.free_space);
    let (src, avail) = find_metal_supply_for(faction, pos, bldgs, &[], Some(hub.entity))?;
    let amt = cap.min(need).min(avail);
    if amt >= 0.01 {
        Some(WorkerBehavior::TransportPickup {
            source: src,
            dest: hub.entity,
            resource: ResourceKind::Metal,
            amount: amt,
        })
    } else {
        None
    }
}

fn evacuate_rejected_storage(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    only_source: Option<Entity>,
) -> Option<WorkerBehavior> {
    for src in bldgs.iter().filter(|b| {
        b.faction == faction
            && only_source.is_none_or(|e| e == b.entity)
            && !b.rejected_resources.is_empty()
    }) {
        for &(res, avail) in &src.rejected_resources {
            if avail < 1.0 {
                continue;
            }
            if let Some(dest) =
                find_best_delivery_dest(faction, pos, res, bldgs, hubs, sites, Some(src.entity))
            {
                let space = dest_free_space(dest, res, bldgs, hubs, sites);
                let amt = cap.min(avail).min(space);
                if amt >= 0.5 {
                    return Some(WorkerBehavior::TransportPickup {
                        source: src.entity,
                        dest,
                        resource: res,
                        amount: amt,
                    });
                }
            }
        }
    }
    None
}

fn feed_factory_battery_packs(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    want_paused: bool,
    critical_only: bool,
    only_dest: Option<Entity>,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::BatteryPack;
    let fac = bldgs
        .iter()
        .filter(|b| {
            let cur = b.amount(res);
            let crit_ok = !critical_only || cur < b.needs_battery_packs * 2.0;
            b.faction == faction
                && only_dest.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::Factory
                && b.is_paused == want_paused
                && b.needs_battery_packs > 0.0
                && b.free_space_for(res) >= 1.0
                && cur < (b.needs_battery_packs * 6.0).max(6.0)
                && crit_ok
        })
        .min_by(|a, b| {
            a.amount(res)
                .total_cmp(&b.amount(res))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })?;

    let src = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && b.entity != fac.entity
                && b.offers_as_output(res, 1.0)
                && matches!(
                    b.kind,
                    BuildingKind::Factory | BuildingKind::RecyclingPlant | BuildingKind::Warehouse
                )
        })
        .min_by(|a, b| {
            let prio = |kind: BuildingKind| match kind {
                BuildingKind::Factory => 0,
                BuildingKind::RecyclingPlant => 1,
                _ => 2,
            };
            prio(a.kind)
                .cmp(&prio(b.kind))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })?;

    let target_buf = (fac.needs_battery_packs * 6.0).max(6.0);
    let need = (target_buf - fac.amount(res))
        .max(0.0)
        .min(fac.free_space_for(res));
    let amt = cap.min(need).min(src.amount(res));
    if amt >= 0.5 {
        Some(WorkerBehavior::TransportPickup {
            source: src.entity,
            dest: fac.entity,
            resource: res,
            amount: amt,
        })
    } else {
        None
    }
}

fn feed_factory_armor_plates(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    want_paused: bool,
    only_dest: Option<Entity>,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::ArmorPlate;
    let fac = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && only_dest.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::Factory
                && b.is_paused == want_paused
                && b.needs_armor_plates > 0.0
                && b.free_space_for(res) >= 1.0
                && b.amount(res) < (b.needs_armor_plates * 4.0).max(12.0)
        })
        .min_by(|a, b| {
            a.amount(res)
                .total_cmp(&b.amount(res))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })?;

    let src = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && b.entity != fac.entity
                && b.offers_as_output(res, 1.0)
                && matches!(b.kind, BuildingKind::Factory | BuildingKind::Warehouse)
        })
        .min_by(|a, b| {
            let a_prio = if a.kind == BuildingKind::Factory {
                0
            } else {
                1
            };
            let b_prio = if b.kind == BuildingKind::Factory {
                0
            } else {
                1
            };
            a_prio
                .cmp(&b_prio)
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })?;

    let target_buf = (fac.needs_armor_plates * 4.0).max(12.0);
    let need = (target_buf - fac.amount(res))
        .max(0.0)
        .min(fac.free_space_for(res));
    let amt = cap.min(need).min(src.amount(res));
    if amt >= 0.5 {
        Some(WorkerBehavior::TransportPickup {
            source: src.entity,
            dest: fac.entity,
            resource: res,
            amount: amt,
        })
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn feed_metal_consumers(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    want_paused: bool,
    critical_only: bool,
    only_dest: Option<Entity>,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::Metal;
    let dest = bldgs
        .iter()
        .filter(|b| {
            let cur = b.amount(res);
            let crit_threshold = if b.kind == BuildingKind::Factory {
                b.needs_metal.max(35.0)
            } else {
                35.0
            };
            let crit_ok = !critical_only || cur < crit_threshold;
            let cap_ok = match b.kind {
                BuildingKind::Factory => {
                    b.needs_metal > 0.0 && cur < 100.0 && b.free_space_for(res) >= 10.0
                }
                BuildingKind::RepairStation => cur < 60.0 && b.free_space_for(res) >= 10.0,
                _ => false,
            };
            b.faction == faction
                && only_dest.is_none_or(|e| e == b.entity)
                && b.is_paused == want_paused
                && cap_ok
                && crit_ok
        })
        .min_by(|a, b| {
            a.amount(res)
                .total_cmp(&b.amount(res))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })?;

    let (src, avail) = find_metal_supply_for(faction, pos, bldgs, hubs, Some(dest.entity))?;
    let amt = cap.min(dest.free_space_for(res)).min(avail);
    if amt >= 1.0 {
        Some(WorkerBehavior::TransportPickup {
            source: src,
            dest: dest.entity,
            resource: res,
            amount: amt,
        })
    } else {
        None
    }
}

fn feed_construction_sites(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    only_dest: Option<Entity>,
) -> Option<WorkerBehavior> {
    let site = sites.iter().find(|s| {
        s.faction == faction
            && only_dest.is_none_or(|e| e == s.entity)
            && s.uncovered_metal() > 0.01
    })?;
    let (src, avail) = find_metal_supply_for(faction, pos, bldgs, hubs, None)?;
    let amt = cap.min(site.uncovered_metal()).min(avail);
    if amt >= 0.01 {
        Some(WorkerBehavior::TransportPickup {
            source: src,
            dest: site.entity,
            resource: ResourceKind::Metal,
            amount: amt,
        })
    } else {
        None
    }
}

fn feed_smelter(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    want_paused: bool,
    only_dest: Option<Entity>,
) -> Option<WorkerBehavior> {
    // Prefer ScrapMetal first, then Ore
    for res in [ResourceKind::ScrapMetal, ResourceKind::Ore] {
        let smelter = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && only_dest.is_none_or(|e| e == b.entity)
                    && b.kind == BuildingKind::Smelter
                    && b.is_paused == want_paused
                    && b.free_space_for(res) >= 8.0
            })
            .min_by(|a, b| {
                (a.amount(ResourceKind::Ore) + a.amount(ResourceKind::ScrapMetal))
                    .total_cmp(&(b.amount(ResourceKind::Ore) + b.amount(ResourceKind::ScrapMetal)))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            });
        let Some(sm) = smelter else {
            continue;
        };

        let src = bldgs
            .iter()
            .filter(|b| {
                let valid_kind = if res == ResourceKind::ScrapMetal {
                    matches!(
                        b.kind,
                        BuildingKind::RecyclingPlant | BuildingKind::Warehouse
                    )
                } else {
                    b.kind == BuildingKind::Warehouse
                };
                b.faction == faction && b.entity != sm.entity && valid_kind && b.amount(res) >= 1.0
            })
            .min_by(|a, b| {
                let a_prio = if a.kind == BuildingKind::RecyclingPlant {
                    0
                } else {
                    1
                };
                let b_prio = if b.kind == BuildingKind::RecyclingPlant {
                    0
                } else {
                    1
                };
                a_prio
                    .cmp(&b_prio)
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            });
        if let Some(s) = src {
            let amt = cap.min(sm.free_space_for(res)).min(s.amount(res));
            if amt >= 1.0 {
                return Some(WorkerBehavior::TransportPickup {
                    source: s.entity,
                    dest: sm.entity,
                    resource: res,
                    amount: amt,
                });
            }
        }
    }
    None
}

fn feed_recycling_plant(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    want_paused: bool,
    only_dest: Option<Entity>,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::Scrap;
    let rp = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && only_dest.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::RecyclingPlant
                && b.is_paused == want_paused
                && b.free_space_for(res) >= 8.0
        })
        .min_by(|a, b| {
            a.amount(res)
                .total_cmp(&b.amount(res))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })?;

    let wh = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction && b.kind == BuildingKind::Warehouse && b.amount(res) >= 1.0
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))?;

    let amt = cap.min(rp.free_space_for(res)).min(wh.amount(res));
    if amt >= 1.0 {
        Some(WorkerBehavior::TransportPickup {
            source: wh.entity,
            dest: rp.entity,
            resource: res,
            amount: amt,
        })
    } else {
        None
    }
}

fn unload_smelter_metal(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    min_metal: f32,
    only_source: Option<Entity>,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::Metal;
    let smelter = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && only_source.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::Smelter
                && b.amount(res) >= min_metal
        })
        .max_by(|a, b| a.amount(res).total_cmp(&b.amount(res)))?;

    let wh = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && b.kind == BuildingKind::Warehouse
                && b.accepts(res)
                && b.free_space >= 1.0
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))?;

    let amt = cap.min(smelter.amount(res)).min(wh.free_space);
    if amt >= 1.0 {
        Some(WorkerBehavior::TransportPickup {
            source: smelter.entity,
            dest: wh.entity,
            resource: res,
            amount: amt,
        })
    } else {
        None
    }
}

fn unload_recycling_outputs(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    min_output: f32,
    only_source: Option<Entity>,
) -> Option<WorkerBehavior> {
    let rp = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && only_source.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::RecyclingPlant
                && (b.amount(ResourceKind::ScrapMetal) + b.amount(ResourceKind::BatteryPack))
                    >= min_output
        })
        .max_by(|a, b| {
            let ao = a.amount(ResourceKind::ScrapMetal) + a.amount(ResourceKind::BatteryPack);
            let bo = b.amount(ResourceKind::ScrapMetal) + b.amount(ResourceKind::BatteryPack);
            ao.total_cmp(&bo)
        })?;

    // Prefer moving ScrapMetal -> Smelter or Warehouse, BatteryPack -> Factory, SupplyCache, or Warehouse
    for res in [ResourceKind::ScrapMetal, ResourceKind::BatteryPack] {
        let avail = rp.amount(res);
        if avail < 1.0 {
            continue;
        }
        let dest = if res == ResourceKind::ScrapMetal {
            bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && b.kind == BuildingKind::Smelter
                        && b.free_space_for(res) >= 1.0
                })
                .min_by(|a, b| {
                    (a.is_paused as u8)
                        .cmp(&(b.is_paused as u8))
                        .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                })
        } else {
            bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && b.kind == BuildingKind::Factory
                        && b.needs_battery_packs > 0.0
                        && b.free_space_for(res) >= 1.0
                })
                .min_by(|a, b| {
                    (a.is_paused as u8)
                        .cmp(&(b.is_paused as u8))
                        .then_with(|| a.amount(res).total_cmp(&b.amount(res)))
                })
                .or_else(|| {
                    bldgs
                        .iter()
                        .filter(|b| {
                            b.faction == faction
                                && b.kind == BuildingKind::SupplyCache
                                && b.accepts(res)
                                && b.free_space >= 1.0
                        })
                        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                })
        }
        .or_else(|| {
            bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && b.kind == BuildingKind::Warehouse
                        && b.accepts(res)
                        && b.free_space >= 1.0
                })
                .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        });

        if let Some(d) = dest {
            let amt = cap.min(avail).min(d.free_space_for(res));
            if amt >= 0.5 {
                return Some(WorkerBehavior::TransportPickup {
                    source: rp.entity,
                    dest: d.entity,
                    resource: res,
                    amount: amt,
                });
            }
        }
    }
    None
}

fn unload_factory_ammo(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    min_ammo: f32,
    urgent_only: bool,
    only_source: Option<Entity>,
) -> Option<WorkerBehavior> {
    for fac in bldgs.iter().filter(|b| {
        b.faction == faction
            && only_source.is_none_or(|e| e == b.entity)
            && b.kind == BuildingKind::Factory
    }) {
        for &ak in &ResourceKind::AMMO_TYPES {
            if !fac.offers_as_output(ak, min_ammo) {
                continue;
            }
            let avail = fac.amount(ak);
            let dest = bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && matches!(b.kind, BuildingKind::AmmoDepot | BuildingKind::SupplyCache)
                        && b.accepts(ak)
                        && b.free_space >= 1.0
                })
                .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                .or_else(|| {
                    if urgent_only && avail < 50.0 {
                        None
                    } else {
                        bldgs
                            .iter()
                            .filter(|b| {
                                b.faction == faction
                                    && b.kind == BuildingKind::Warehouse
                                    && b.accepts(ak)
                                    && b.free_space >= 1.0
                            })
                            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                    }
                });
            if let Some(d) = dest {
                if urgent_only
                    && avail < 50.0
                    && matches!(d.kind, BuildingKind::AmmoDepot | BuildingKind::SupplyCache)
                    && d.amount(ak) >= 80.0
                {
                    continue;
                }
                let amt = cap.min(avail).min(d.free_space);
                if amt >= 1.0 {
                    return Some(WorkerBehavior::TransportPickup {
                        source: fac.entity,
                        dest: d.entity,
                        resource: ak,
                        amount: amt,
                    });
                }
            }
        }
    }
    None
}

fn unload_factory_armor_plates(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    only_source: Option<Entity>,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::ArmorPlate;
    let fac = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && only_source.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::Factory
                && b.needs_armor_plates <= 0.0
                && b.amount(res) >= 1.0
        })
        .max_by(|a, b| a.amount(res).total_cmp(&b.amount(res)))?;

    let wh = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && b.kind == BuildingKind::Warehouse
                && b.accepts(res)
                && b.free_space >= 1.0
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))?;

    let amt = cap.min(fac.amount(res)).min(wh.free_space);
    if amt >= 0.5 {
        Some(WorkerBehavior::TransportPickup {
            source: fac.entity,
            dest: wh.entity,
            resource: res,
            amount: amt,
        })
    } else {
        None
    }
}

fn stock_depots_from_warehouses(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    only_source: Option<Entity>,
    only_dest: Option<Entity>,
) -> Option<WorkerBehavior> {
    for wh in bldgs.iter().filter(|b| {
        b.faction == faction
            && only_source.is_none_or(|e| e == b.entity)
            && b.kind == BuildingKind::Warehouse
    }) {
        for &res in &ResourceKind::SUPPLY_CACHE_TYPES {
            let avail = wh.amount(res);
            if avail < 1.0 {
                continue;
            }
            let dest = bldgs
                .iter()
                .filter(|b| {
                    let valid_kind = if res == ResourceKind::BatteryPack {
                        b.kind == BuildingKind::SupplyCache
                    } else {
                        matches!(b.kind, BuildingKind::AmmoDepot | BuildingKind::SupplyCache)
                    };
                    b.faction == faction
                        && only_dest.is_none_or(|e| e == b.entity)
                        && valid_kind
                        && b.accepts(res)
                        && b.free_space >= 1.0
                })
                .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));
            if let Some(d) = dest {
                let amt = cap.min(avail).min(d.free_space);
                if amt >= 0.5 {
                    return Some(WorkerBehavior::TransportPickup {
                        source: wh.entity,
                        dest: d.entity,
                        resource: res,
                        amount: amt,
                    });
                }
            }
        }
    }
    None
}
