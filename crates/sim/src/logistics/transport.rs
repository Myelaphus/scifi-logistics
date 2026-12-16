use bevy::prelude::*;

use crate::logistics::snapshot::{BuildingSnap, HubSnap, SiteSnap};
use crate::types::*;

/// Transport job dispatcher for legacy off-line hauling (used by generalist Worker Drones
/// and unit tests). When `skip_transporter_serviced` is true, routine pickups/deliveries skip
/// `(entity, resource, direction)` pairs already serviced by an assigned Transport Line drone,
/// except for whitelist-excluded or manually marked-for-removal evacuations.
pub fn pick_worker_transport_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    skip_transporter_serviced: bool,
) -> Option<WorkerBehavior> {
    // 0. Deliver any already-carried cargo to a valid destination first
    if let Some(job) = pick_carried_delivery(faction, pos, inv, bldgs, hubs, sites) {
        return Some(job);
    }

    let cap = inv.free_space();
    if cap < 1.0 {
        return None;
    }

    let allowed = inv.effective_allowed_mask();
    if allowed.count() == 0 {
        return None;
    }

    // 2.0 Evacuate excluded resources (whitelist/recipe mismatch) and manually marked removal items
    //     from ALL buildings & Hubs — even those serviced by Transport Lines!
    if let Some(job) =
        evacuate_rejected_storage(faction, pos, cap, allowed, bldgs, hubs, sites, None)
    {
        return Some(job);
    }

    pick_routine_transport_job(
        faction,
        pos,
        cap,
        allowed,
        bldgs,
        hubs,
        sites,
        skip_transporter_serviced,
    )
}

/// Legacy autonomous transport dispatcher (operates across all provided snapshots).
pub fn pick_transport_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
) -> Option<WorkerBehavior> {
    // 0. Deliver any already-carried cargo to a valid destination first
    if let Some(job) = pick_carried_delivery(faction, pos, inv, bldgs, hubs, sites) {
        return Some(job);
    }

    let cap = inv.free_space();
    if cap < 1.0 {
        return None;
    }

    let allowed = inv.effective_allowed_mask();
    if allowed.count() == 0 {
        return None;
    }

    // 2.1 Highest priority: feed active Hub with queued drone Metal / BatteryPack deficit
    if allowed.contains(ResourceKind::Metal)
        && let Some(job) = feed_hub_metal_deficit(faction, pos, cap, bldgs, hubs, false, false)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::BatteryPack)
        && let Some(job) = feed_hub_battery_deficit(faction, pos, cap, bldgs, hubs, false, false)
    {
        return Some(job);
    }

    // 2.2 Evacuate excluded resources from filtered storage buildings, non-required Factory items,
    //     and manually marked removal items
    if let Some(job) =
        evacuate_rejected_storage(faction, pos, cap, allowed, bldgs, hubs, sites, None)
    {
        return Some(job);
    }

    pick_routine_transport_job(faction, pos, cap, allowed, bldgs, hubs, sites, false)
}

#[allow(clippy::too_many_arguments)]
fn pick_routine_transport_job(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    allowed: ResourceMask,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    // 2.1 Feed active Hub with queued drone Metal / BatteryPack deficit
    if allowed.contains(ResourceKind::Metal)
        && let Some(job) = feed_hub_metal_deficit(faction, pos, cap, bldgs, hubs, false, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::BatteryPack)
        && let Some(job) = feed_hub_battery_deficit(faction, pos, cap, bldgs, hubs, false, skip_tr)
    {
        return Some(job);
    }

    // 2.25 Keep active Power Plants fueled with Wood from Warehouses so the grid never browns out
    if allowed.contains(ResourceKind::Wood)
        && let Some(job) = feed_power_plant_wood(faction, pos, cap, bldgs, false, None, skip_tr)
    {
        return Some(job);
    }

    // 2.3 Critically low active (unpaused) Factory inputs so production never stalls
    if allowed.contains(ResourceKind::BatteryPack)
        && let Some(job) =
            feed_factory_battery_packs(faction, pos, cap, bldgs, hubs, false, true, None, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::ArmorPlate)
        && let Some(job) = feed_factory_armor_plates(faction, pos, cap, bldgs, false, None, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::CopperWire)
        && let Some(job) =
            feed_factory_copper_wire(faction, pos, cap, bldgs, hubs, false, None, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::Lead)
        && let Some(job) = feed_factory_lead(faction, pos, cap, bldgs, false, None, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::SingleBaseGunpowder)
        && let Some(job) = feed_factory_gunpowder(faction, pos, cap, bldgs, false, None, skip_tr)
    {
        return Some(job);
    }
    if let Some(job) =
        feed_chemical_plant_solids(faction, pos, cap, allowed, bldgs, false, None, skip_tr)
    {
        return Some(job);
    }
    if let Some(job) =
        feed_drone_center_modules(faction, pos, cap, allowed, bldgs, hubs, None, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::Metal)
        && let Some(job) =
            feed_metal_consumers(faction, pos, cap, bldgs, hubs, false, true, None, skip_tr)
    {
        return Some(job);
    }

    // 2.4 Urgent producer output unload when nearly full (including Ammo Factories so depots never starve)
    if allowed.contains(ResourceKind::Metal)
        && let Some(job) = unload_smelter_metal(faction, pos, cap, bldgs, 45.0, None, skip_tr)
    {
        return Some(job);
    }
    if let Some(job) =
        unload_factory_ammo(faction, pos, cap, allowed, bldgs, 20.0, true, None, skip_tr)
    {
        return Some(job);
    }
    if let Some(job) =
        unload_recycling_outputs(faction, pos, cap, allowed, bldgs, 25.0, None, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::Sulfur)
        && let Some(job) = unload_oil_refinery_sulfur(faction, pos, cap, bldgs, 25.0, None, skip_tr)
    {
        return Some(job);
    }
    if let Some(job) =
        unload_chemical_plant_outputs(faction, pos, cap, allowed, bldgs, 25.0, None, skip_tr)
    {
        return Some(job);
    }

    // 2.5 Feed active (unpaused) Smelters & Recycling Plants
    if let Some(job) = feed_smelter(faction, pos, cap, allowed, bldgs, false, None, skip_tr) {
        return Some(job);
    }
    if allowed.contains(ResourceKind::Scrap)
        && let Some(job) = feed_recycling_plant(faction, pos, cap, bldgs, false, None, skip_tr)
    {
        return Some(job);
    }

    // 2.6 Deliver Metal and Copper Wire to queued construction sites in FIFO order
    if let Some(job) = feed_construction_sites(
        faction, pos, cap, allowed, bldgs, hubs, sites, None, skip_tr,
    ) {
        return Some(job);
    }

    // 2.7 Top off remaining active Battery Pack & Metal consumer buffers
    if allowed.contains(ResourceKind::BatteryPack)
        && let Some(job) =
            feed_factory_battery_packs(faction, pos, cap, bldgs, hubs, false, false, None, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::Metal)
        && let Some(job) =
            feed_metal_consumers(faction, pos, cap, bldgs, hubs, false, false, None, skip_tr)
    {
        return Some(job);
    }

    // 2.8 Routine producer output unload -> Warehouse
    if allowed.contains(ResourceKind::Metal)
        && let Some(job) = unload_smelter_metal(faction, pos, cap, bldgs, 1.0, None, skip_tr)
    {
        return Some(job);
    }
    if let Some(job) =
        unload_recycling_outputs(faction, pos, cap, allowed, bldgs, 1.0, None, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::Sulfur)
        && let Some(job) = unload_oil_refinery_sulfur(faction, pos, cap, bldgs, 1.0, None, skip_tr)
    {
        return Some(job);
    }
    if let Some(job) =
        unload_chemical_plant_outputs(faction, pos, cap, allowed, bldgs, 1.0, None, skip_tr)
    {
        return Some(job);
    }

    // 2.9 Unload Factory Ammo, ArmorPlate & BatteryPack outputs
    if let Some(job) =
        unload_factory_ammo(faction, pos, cap, allowed, bldgs, 1.0, false, None, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::ArmorPlate)
        && let Some(job) = unload_factory_armor_plates(faction, pos, cap, bldgs, None, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::BatteryPack)
        && let Some(job) = unload_factory_battery_packs(faction, pos, cap, bldgs, None, skip_tr)
    {
        return Some(job);
    }

    // 2.10 Move Ammo & Battery Packs from Warehouse -> AmmoDepot / SupplyCache
    if let Some(job) =
        stock_depots_from_warehouses(faction, pos, cap, allowed, bldgs, None, None, skip_tr)
    {
        return Some(job);
    }

    // 2.11 Lowest priority: feed paused buildings only when active production needs nothing
    if allowed.contains(ResourceKind::Metal)
        && let Some(job) = feed_hub_metal_deficit(faction, pos, cap, bldgs, hubs, true, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::BatteryPack)
        && let Some(job) =
            feed_factory_battery_packs(faction, pos, cap, bldgs, hubs, true, false, None, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::ArmorPlate)
        && let Some(job) = feed_factory_armor_plates(faction, pos, cap, bldgs, true, None, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::CopperWire)
        && let Some(job) =
            feed_factory_copper_wire(faction, pos, cap, bldgs, hubs, true, None, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::Lead)
        && let Some(job) = feed_factory_lead(faction, pos, cap, bldgs, true, None, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::SingleBaseGunpowder)
        && let Some(job) = feed_factory_gunpowder(faction, pos, cap, bldgs, true, None, skip_tr)
    {
        return Some(job);
    }
    if let Some(job) =
        feed_chemical_plant_solids(faction, pos, cap, allowed, bldgs, true, None, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::Metal)
        && let Some(job) =
            feed_metal_consumers(faction, pos, cap, bldgs, hubs, true, false, None, skip_tr)
    {
        return Some(job);
    }
    if let Some(job) = feed_smelter(faction, pos, cap, allowed, bldgs, true, None, skip_tr) {
        return Some(job);
    }
    if allowed.contains(ResourceKind::Scrap)
        && let Some(job) = feed_recycling_plant(faction, pos, cap, bldgs, true, None, skip_tr)
    {
        return Some(job);
    }
    if allowed.contains(ResourceKind::Wood)
        && let Some(job) = feed_power_plant_wood(faction, pos, cap, bldgs, true, None, skip_tr)
    {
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
) -> Option<WorkerBehavior> {
    for &res in &ResourceKind::ALL {
        if inv.amount(res) <= 0.1 {
            continue;
        }
        if let Some(dest) = find_best_delivery_dest(faction, pos, res, bldgs, hubs, sites, None) {
            return Some(WorkerBehavior::TransportDeliver {
                dest,
                resource: res,
            });
        }
    }
    None
}

pub(crate) fn find_best_delivery_dest(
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
                && h.free_space >= 0.5
        }) {
            return Some(hub.entity);
        }
        if let Some(site) = sites.iter().find(|s| {
            s.faction == faction
                && !s.cancelled
                && not_excluded(s.entity)
                && s.uncovered_metal() > 0.01
        }) {
            return Some(site.entity);
        }
    }

    if res == ResourceKind::CopperWire {
        if let Some(site) = sites.iter().find(|s| {
            s.faction == faction
                && !s.cancelled
                && not_excluded(s.entity)
                && s.uncovered_copper_wire() > 0.01
        }) {
            return Some(site.entity);
        }
        if let Some(fac) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && not_excluded(b.entity)
                    && b.kind == BuildingKind::Factory
                    && b.needs_copper_wire > 0.0
                    && b.free_space_for(res) >= 0.5
            })
            .min_by(|a, b| {
                (a.is_paused as u8)
                    .cmp(&(b.is_paused as u8))
                    .then_with(|| a.amount(res).total_cmp(&b.amount(res)))
            })
        {
            return Some(fac.entity);
        }
    }

    if res.is_ammo()
        && let Some(d) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && not_excluded(b.entity)
                    && matches!(b.kind, BuildingKind::AmmoDepot | BuildingKind::SupplyCache)
                    && b.accepts(res)
                    && b.free_space >= 0.5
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
                    && !b.has_demo
                    && not_excluded(b.entity)
                    && b.kind == BuildingKind::Factory
                    && b.needs_armor_plates > 0.0
                    && b.free_space_for(res) >= 0.5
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
                    && !b.has_demo
                    && not_excluded(b.entity)
                    && b.kind == BuildingKind::Factory
                    && b.needs_battery_packs > 0.0
                    && b.amount(res) < (b.needs_battery_packs * 6.0).max(6.0)
                    && b.free_space_for(res) >= 0.5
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
                    && !b.has_demo
                    && not_excluded(b.entity)
                    && b.kind == BuildingKind::SupplyCache
                    && b.accepts(res)
                    && b.free_space >= 0.5
            })
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        {
            return Some(sc.entity);
        }
    }

    if res == ResourceKind::Wood
        && let Some(pp) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && not_excluded(b.entity)
                    && b.kind == BuildingKind::PowerPlant
                    && b.free_space_for(res) >= 0.5
            })
            .min_by(|a, b| {
                (a.is_paused as u8)
                    .cmp(&(b.is_paused as u8))
                    .then_with(|| a.amount(res).total_cmp(&b.amount(res)))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            })
    {
        return Some(pp.entity);
    }

    if matches!(
        res,
        ResourceKind::Sulfur
            | ResourceKind::Wood
            | ResourceKind::SodiumHydroxide
            | ResourceKind::WoodPulp
    ) && let Some(cp) = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && !b.has_demo
                && not_excluded(b.entity)
                && b.kind == BuildingKind::ChemicalPlant
                && b.accepts_as_input(res, 0.5)
        })
        .min_by(|a, b| {
            (a.is_paused as u8)
                .cmp(&(b.is_paused as u8))
                .then_with(|| a.amount(res).total_cmp(&b.amount(res)))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })
    {
        return Some(cp.entity);
    }

    if res == ResourceKind::SingleBaseGunpowder
        && let Some(fac) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && not_excluded(b.entity)
                    && b.kind == BuildingKind::Factory
                    && b.needs_gunpowder > 0.0
                    && b.free_space_for(res) >= 0.5
            })
            .min_by(|a, b| {
                (a.is_paused as u8)
                    .cmp(&(b.is_paused as u8))
                    .then_with(|| a.amount(res).total_cmp(&b.amount(res)))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            })
    {
        return Some(fac.entity);
    }

    if res == ResourceKind::Lead
        && let Some(fac) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && not_excluded(b.entity)
                    && b.kind == BuildingKind::Factory
                    && b.needs_lead > 0.0
                    && b.free_space_for(res) >= 0.5
            })
            .min_by(|a, b| {
                (a.is_paused as u8)
                    .cmp(&(b.is_paused as u8))
                    .then_with(|| a.amount(res).total_cmp(&b.amount(res)))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            })
    {
        return Some(fac.entity);
    }

    if res == ResourceKind::Ore
        && let Some(sm) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && not_excluded(b.entity)
                    && b.kind == BuildingKind::Smelter
                    && b.free_space_for(res) >= 0.5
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
                    && !b.has_demo
                    && not_excluded(b.entity)
                    && b.kind == BuildingKind::RecyclingPlant
                    && b.free_space_for(res) >= 0.5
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
                    && !b.has_demo
                    && not_excluded(b.entity)
                    && matches!(b.kind, BuildingKind::Factory | BuildingKind::RepairStation)
                    && b.accepts_as_input(res, 0.5)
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
                && !b.has_demo
                && not_excluded(b.entity)
                && b.kind == BuildingKind::Warehouse
                && b.accepts(res)
                && b.free_space >= 0.5
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
    {
        return Some(wh.entity);
    }

    // Final fallback for Metal / BatteryPack: deployed Hub
    if matches!(res, ResourceKind::Metal | ResourceKind::BatteryPack)
        && let Some(h) = hubs.iter().find(|h| {
            h.faction == faction && not_excluded(h.entity) && h.free_space_for(res) >= 0.5
        })
    {
        return Some(h.entity);
    }

    None
}

// =============================================================================
// Modular Supply / Demand Rules
// =============================================================================

pub(crate) fn dest_free_space(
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
        return h.free_space_for(res);
    }
    if let Some(s) = sites.iter().find(|s| s.entity == dest && !s.cancelled) {
        if res == ResourceKind::Metal {
            return s.uncovered_metal();
        }
        if res == ResourceKind::CopperWire {
            return s.uncovered_copper_wire();
        }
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
    skip_tr: bool,
) -> Option<(Entity, f32)> {
    let res = ResourceKind::Metal;
    let idle_fac = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && exclude != Some(b.entity)
                && b.kind == BuildingKind::Factory
                && b.worker_can_pull(res, skip_tr)
                && b.offers_as_output(res, 1.0)
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        .map(|b| (b.entity, b.amount(res)));
    if idle_fac.is_some() {
        return idle_fac;
    }

    let wh = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && exclude != Some(b.entity)
                && b.kind == BuildingKind::Warehouse
                && b.worker_can_pull(res, skip_tr)
                && b.amount(res) >= 1.0
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        .map(|b| (b.entity, b.amount(res)));
    if wh.is_some() {
        return wh;
    }

    let smelter = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && exclude != Some(b.entity)
                && matches!(b.kind, BuildingKind::Smelter | BuildingKind::RecyclingPlant)
                && b.worker_can_pull(res, skip_tr)
                && b.amount(res) >= 1.0
        })
        .min_by(|a, b| {
            b.amount(res)
                .total_cmp(&a.amount(res))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })
        .map(|b| (b.entity, b.amount(res)));
    if smelter.is_some() {
        return smelter;
    }

    hubs.iter()
        .filter(|h| {
            h.faction == faction
                && exclude != Some(h.entity)
                && h.worker_can_pull(res, skip_tr)
                && h.metal_surplus() >= 1.0
        })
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
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::Metal;
    let hub = hubs.iter().find(|h| {
        h.faction == faction
            && h.is_paused == want_paused
            && h.worker_can_deliver(res, skip_tr)
            && h.metal_deficit() > 0.01
            && h.free_space >= 1.0
    })?;
    let need = hub.metal_deficit().min(hub.free_space);
    let (src, avail) = find_metal_supply_for(faction, pos, bldgs, &[], Some(hub.entity), skip_tr)?;
    let amt = cap.min(need).min(avail);
    if amt >= 0.01 {
        Some(WorkerBehavior::TransportPickup {
            source: src,
            dest: hub.entity,
            resource: res,
            amount: amt,
        })
    } else {
        None
    }
}

fn feed_hub_battery_deficit(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    want_paused: bool,
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::BatteryPack;
    let hub = hubs.iter().find(|h| {
        h.faction == faction
            && h.is_paused == want_paused
            && !h.removal_marks.contains(res)
            && h.worker_can_deliver(res, skip_tr)
            && h.battery_free_space >= 1.0
            && h.battery_deficit() > 0.01
    })?;
    let src = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && b.worker_can_pull(res, skip_tr)
                && b.offers_as_output(res, 1.0)
                && matches!(
                    b.kind,
                    BuildingKind::Factory | BuildingKind::RecyclingPlant | BuildingKind::Warehouse
                )
        })
        .min_by(|a, b| {
            let prio = |k: BuildingKind| match k {
                BuildingKind::Factory => 0,
                BuildingKind::RecyclingPlant => 1,
                _ => 2,
            };
            prio(a.kind)
                .cmp(&prio(b.kind))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })?;
    let target = hub.battery_deficit().min(hub.battery_free_space);
    let amt = cap.min(target).min(src.amount(res));
    if amt >= 0.99 {
        Some(WorkerBehavior::TransportPickup {
            source: src.entity,
            dest: hub.entity,
            resource: res,
            amount: amt,
        })
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn evacuate_rejected_storage(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    allowed: ResourceMask,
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
            if !allowed.contains(res) {
                continue;
            }
            let urgent = src.has_demo || src.removal_marks.contains(res);
            let min_avail = if urgent { 0.05 } else { 1.0 };
            if avail < min_avail {
                continue;
            }
            if let Some(dest) =
                find_best_delivery_dest(faction, pos, res, bldgs, hubs, sites, Some(src.entity))
            {
                let space = dest_free_space(dest, res, bldgs, hubs, sites);
                let amt = cap.min(avail).min(space);
                let min_take = if urgent { 0.05 } else { 0.5 };
                if amt >= min_take {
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
    for hub in hubs.iter().filter(|h| {
        h.faction == faction
            && only_source.is_none_or(|e| e == h.entity)
            && !h.rejected_resources.is_empty()
    }) {
        for &(res, avail) in &hub.rejected_resources {
            if !allowed.contains(res) || avail < 0.05 {
                continue;
            }
            if let Some(dest) =
                find_best_delivery_dest(faction, pos, res, bldgs, hubs, sites, Some(hub.entity))
            {
                let space = dest_free_space(dest, res, bldgs, hubs, sites);
                let amt = cap.min(avail).min(space);
                if amt >= 0.05 {
                    return Some(WorkerBehavior::TransportPickup {
                        source: hub.entity,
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

#[allow(clippy::too_many_arguments)]
fn feed_factory_battery_packs(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    want_paused: bool,
    critical_only: bool,
    only_dest: Option<Entity>,
    skip_tr: bool,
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
                && b.worker_can_deliver(res, skip_tr)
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

    let (src_entity, src_avail) = if let Some(b) = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && b.entity != fac.entity
                && b.worker_can_pull(res, skip_tr)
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
        }) {
        (b.entity, b.amount(res))
    } else {
        let h = hubs
            .iter()
            .filter(|h| {
                h.faction == faction
                    && h.worker_can_pull(res, skip_tr)
                    && h.battery_surplus() >= 1.0
            })
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))?;
        (h.entity, h.battery_surplus())
    };

    let target_buf = (fac.needs_battery_packs * 6.0).max(6.0);
    let need = (target_buf - fac.amount(res))
        .max(0.0)
        .min(fac.free_space_for(res));
    let amt = cap.min(need).min(src_avail);
    if amt >= 0.5 {
        Some(WorkerBehavior::TransportPickup {
            source: src_entity,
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
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::ArmorPlate;
    let fac = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && only_dest.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::Factory
                && b.is_paused == want_paused
                && b.worker_can_deliver(res, skip_tr)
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
                && b.worker_can_pull(res, skip_tr)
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
fn feed_factory_copper_wire(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    want_paused: bool,
    only_dest: Option<Entity>,
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::CopperWire;
    let fac = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && !b.has_demo
                && only_dest.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::Factory
                && b.is_paused == want_paused
                && b.worker_can_deliver(res, skip_tr)
                && b.needs_copper_wire > 0.0
                && b.free_space_for(res) >= 1.0
                && b.amount(res) < (b.needs_copper_wire * 3.0).max(24.0)
        })
        .min_by(|a, b| {
            a.amount(res)
                .total_cmp(&b.amount(res))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })?;

    let (src_ent, src_avail) = find_copper_wire_supply_for(faction, pos, bldgs, hubs, skip_tr)?;
    if src_ent == fac.entity {
        return None;
    }

    let target_buf = (fac.needs_copper_wire * 3.0).max(24.0);
    let need = (target_buf - fac.amount(res))
        .max(0.0)
        .min(fac.free_space_for(res));
    let amt = cap.min(need).min(src_avail);
    if amt >= 0.5 {
        Some(WorkerBehavior::TransportPickup {
            source: src_ent,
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
    skip_tr: bool,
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
                && b.worker_can_deliver(res, skip_tr)
                && cap_ok
                && crit_ok
        })
        .min_by(|a, b| {
            a.amount(res)
                .total_cmp(&b.amount(res))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })?;

    let (src, avail) =
        find_metal_supply_for(faction, pos, bldgs, hubs, Some(dest.entity), skip_tr)?;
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

/// Finds the best Copper Wire supply source (Warehouse -> Recycling Plant -> Hub).
fn find_copper_wire_supply_for(
    faction: Faction,
    pos: Vec2,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    skip_tr: bool,
) -> Option<(Entity, f32)> {
    let res = ResourceKind::CopperWire;
    if let Some(wh) = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && b.kind == BuildingKind::Warehouse
                && b.worker_can_pull(res, skip_tr)
                && b.amount(res) >= 0.5
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
    {
        return Some((wh.entity, wh.amount(res)));
    }
    if let Some(rp) = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && b.kind == BuildingKind::RecyclingPlant
                && b.worker_can_pull(res, skip_tr)
                && b.amount(res) >= 0.5
        })
        .min_by(|a, b| {
            b.amount(res)
                .total_cmp(&a.amount(res))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })
    {
        return Some((rp.entity, rp.amount(res)));
    }
    hubs.iter()
        .filter(|h| h.faction == faction && h.worker_can_pull(res, skip_tr) && h.amount(res) >= 0.5)
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        .map(|h| (h.entity, h.amount(res)))
}

#[allow(clippy::too_many_arguments)]
fn feed_construction_sites(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    allowed: ResourceMask,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    only_dest: Option<Entity>,
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    for site in sites
        .iter()
        .filter(|s| s.faction == faction && only_dest.is_none_or(|e| e == s.entity))
    {
        if allowed.contains(ResourceKind::Metal)
            && site.uncovered_metal() > 0.01
            && let Some((src, avail)) =
                find_metal_supply_for(faction, pos, bldgs, hubs, None, skip_tr)
        {
            let amt = cap.min(site.uncovered_metal()).min(avail);
            if amt >= 0.01 {
                return Some(WorkerBehavior::TransportPickup {
                    source: src,
                    dest: site.entity,
                    resource: ResourceKind::Metal,
                    amount: amt,
                });
            }
        }
        if allowed.contains(ResourceKind::CopperWire)
            && site.uncovered_copper_wire() > 0.01
            && let Some((src, avail)) =
                find_copper_wire_supply_for(faction, pos, bldgs, hubs, skip_tr)
        {
            let amt = cap.min(site.uncovered_copper_wire()).min(avail);
            if amt >= 0.01 {
                return Some(WorkerBehavior::TransportPickup {
                    source: src,
                    dest: site.entity,
                    resource: ResourceKind::CopperWire,
                    amount: amt,
                });
            }
        }
        // Preserve strict FIFO ordering: don't skip past an unfunded earlier site
        if site.uncovered_metal() > 0.01 || site.uncovered_copper_wire() > 0.01 {
            return None;
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn feed_smelter(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    allowed: ResourceMask,
    bldgs: &[BuildingSnap],
    want_paused: bool,
    only_dest: Option<Entity>,
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::Ore;
    if !allowed.contains(res) {
        return None;
    }
    let smelter = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && only_dest.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::Smelter
                && b.is_paused == want_paused
                && b.worker_can_deliver(res, skip_tr)
                && b.free_space_for(res) >= 8.0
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
                && b.entity != smelter.entity
                && b.kind == BuildingKind::Warehouse
                && b.worker_can_pull(res, skip_tr)
                && b.amount(res) >= 1.0
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))?;

    let amt = cap.min(smelter.free_space_for(res)).min(src.amount(res));
    if amt >= 1.0 {
        Some(WorkerBehavior::TransportPickup {
            source: src.entity,
            dest: smelter.entity,
            resource: res,
            amount: amt,
        })
    } else {
        None
    }
}

fn feed_power_plant_wood(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    want_paused: bool,
    only_dest: Option<Entity>,
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::Wood;
    let pp = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && !b.has_demo
                && only_dest.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::PowerPlant
                && b.is_paused == want_paused
                && b.worker_can_deliver(res, skip_tr)
                && b.free_space_for(res) >= 4.0
        })
        .min_by(|a, b| {
            a.amount(res)
                .total_cmp(&b.amount(res))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })?;

    let wh = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && !b.has_demo
                && b.kind == BuildingKind::Warehouse
                && b.worker_can_pull(res, skip_tr)
                && b.amount(res) >= 1.0
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))?;

    let amt = cap.min(pp.free_space_for(res)).min(wh.amount(res));
    if amt >= 1.0 {
        Some(WorkerBehavior::TransportPickup {
            source: wh.entity,
            dest: pp.entity,
            resource: res,
            amount: amt,
        })
    } else {
        None
    }
}

fn feed_recycling_plant(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    want_paused: bool,
    only_dest: Option<Entity>,
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::Scrap;
    let rp = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && only_dest.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::RecyclingPlant
                && b.is_paused == want_paused
                && b.worker_can_deliver(res, skip_tr)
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
            b.faction == faction
                && b.kind == BuildingKind::Warehouse
                && b.worker_can_pull(res, skip_tr)
                && b.amount(res) >= 1.0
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
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::Metal;
    let smelter = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && only_source.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::Smelter
                && b.worker_can_pull(res, skip_tr)
                && b.amount(res) >= min_metal
        })
        .max_by(|a, b| a.amount(res).total_cmp(&b.amount(res)))?;

    let wh = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && b.kind == BuildingKind::Warehouse
                && b.worker_can_deliver(res, skip_tr)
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

#[allow(clippy::too_many_arguments)]
fn unload_recycling_outputs(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    allowed: ResourceMask,
    bldgs: &[BuildingSnap],
    min_output: f32,
    only_source: Option<Entity>,
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    let output_total =
        |b: &BuildingSnap| -> f32 { (b.total_stored() - b.amount(ResourceKind::Scrap)).max(0.0) };
    let mut plants: Vec<&BuildingSnap> = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && only_source.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::RecyclingPlant
                && output_total(b) >= min_output
        })
        .collect();
    plants.sort_by(|a, b| output_total(b).total_cmp(&output_total(a)));

    let urgent = min_output >= 20.0;
    for rp in plants {
        // Priority order inside each RecyclingPlant:
        // 1. If a full cargo load (>= 20) of CopperWire is clogging the output buffer, clear it
        // 2. Metal -> Warehouse (direct recovery from Scrap & decommissioning)
        // 3. BatteryPack -> Factory / SupplyCache / Warehouse
        // 4. Ammo -> AmmoDepot / SupplyCache / Warehouse
        // 5. Lead / ArmorPlate -> Factory needing it / Warehouse
        // 6. Routine CopperWire -> Warehouse (batched >= 12 unless urgent)
        // 7. Any other non-Scrap salvaged inventory items -> Warehouse
        let mut order: Vec<(ResourceKind, f32)> = vec![
            (ResourceKind::CopperWire, 20.0),
            (ResourceKind::Metal, 1.0),
            (ResourceKind::BatteryPack, 1.0),
            (ResourceKind::LightAmmo, 1.0),
            (ResourceKind::LightShell, 1.0),
            (ResourceKind::ExplodingShell, 1.0),
            (ResourceKind::ArmorPlate, 1.0),
            (ResourceKind::Lead, 1.0),
            (ResourceKind::CopperWire, if urgent { 1.0 } else { 12.0 }),
        ];
        for &rk in &ResourceKind::ALL {
            if rk != ResourceKind::Scrap && !order.iter().any(|(k, _)| *k == rk) {
                order.push((rk, 1.0));
            }
        }
        for (res, min_res) in order {
            if !allowed.contains(res) || !rp.worker_can_pull(res, skip_tr) {
                continue;
            }
            let avail = rp.amount(res);
            if avail < min_res {
                continue;
            }
            let dest = if res.is_ammo() {
                bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && !b.has_demo
                            && matches!(b.kind, BuildingKind::AmmoDepot | BuildingKind::SupplyCache)
                            && b.worker_can_deliver(res, skip_tr)
                            && b.accepts(res)
                            && b.free_space >= 1.0
                    })
                    .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            } else if res == ResourceKind::CopperWire {
                bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && !b.has_demo
                            && b.kind == BuildingKind::Factory
                            && b.worker_can_deliver(res, skip_tr)
                            && b.needs_copper_wire > 0.0
                            && b.free_space_for(res) >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.amount(res).total_cmp(&b.amount(res)))
                    })
            } else if res == ResourceKind::Metal {
                None
            } else if res == ResourceKind::Lead {
                bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && !b.has_demo
                            && b.kind == BuildingKind::Factory
                            && b.worker_can_deliver(res, skip_tr)
                            && b.needs_lead > 0.0
                            && b.free_space_for(res) >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.amount(res).total_cmp(&b.amount(res)))
                    })
            } else if res == ResourceKind::ArmorPlate {
                bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && !b.has_demo
                            && b.kind == BuildingKind::Factory
                            && b.worker_can_deliver(res, skip_tr)
                            && b.needs_armor_plates > 0.0
                            && b.free_space_for(res) >= 1.0
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.amount(res).total_cmp(&b.amount(res)))
                    })
            } else if res == ResourceKind::BatteryPack {
                bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && !b.has_demo
                            && b.kind == BuildingKind::Factory
                            && b.worker_can_deliver(res, skip_tr)
                            && b.needs_battery_packs > 0.0
                            && b.amount(res) < (b.needs_battery_packs * 6.0).max(6.0)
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
                                    && !b.has_demo
                                    && b.kind == BuildingKind::SupplyCache
                                    && b.worker_can_deliver(res, skip_tr)
                                    && b.accepts(res)
                                    && b.free_space >= 1.0
                            })
                            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                    })
            } else {
                None
            }
            .or_else(|| {
                bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && !b.has_demo
                            && b.kind == BuildingKind::Warehouse
                            && b.worker_can_deliver(res, skip_tr)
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
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn unload_factory_ammo(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    allowed: ResourceMask,
    bldgs: &[BuildingSnap],
    min_ammo: f32,
    urgent_only: bool,
    only_source: Option<Entity>,
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    for fac in bldgs.iter().filter(|b| {
        b.faction == faction
            && only_source.is_none_or(|e| e == b.entity)
            && b.kind == BuildingKind::Factory
    }) {
        for &ak in &ResourceKind::AMMO_TYPES {
            if !allowed.contains(ak)
                || !fac.worker_can_pull(ak, skip_tr)
                || !fac.offers_as_output(ak, min_ammo)
            {
                continue;
            }
            let avail = fac.amount(ak);
            let dest = bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && matches!(b.kind, BuildingKind::AmmoDepot | BuildingKind::SupplyCache)
                        && b.worker_can_deliver(ak, skip_tr)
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
                                    && b.worker_can_deliver(ak, skip_tr)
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
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::ArmorPlate;
    let fac = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && only_source.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::Factory
                && b.worker_can_pull(res, skip_tr)
                && b.needs_armor_plates <= 0.0
                && b.amount(res) >= 1.0
        })
        .max_by(|a, b| a.amount(res).total_cmp(&b.amount(res)))?;

    let wh = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && b.kind == BuildingKind::Warehouse
                && b.worker_can_deliver(res, skip_tr)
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

fn feed_factory_lead(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    want_paused: bool,
    only_dest: Option<Entity>,
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::Lead;
    let fac = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && !b.has_demo
                && only_dest.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::Factory
                && b.is_paused == want_paused
                && b.worker_can_deliver(res, skip_tr)
                && b.needs_lead > 0.0
                && b.free_space_for(res) >= 1.0
                && b.amount(res) < (b.needs_lead * 8.0).max(24.0)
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
                && b.worker_can_pull(res, skip_tr)
                && b.offers_as_output(res, 1.0)
                && matches!(
                    b.kind,
                    BuildingKind::RecyclingPlant | BuildingKind::Warehouse
                )
        })
        .min_by(|a, b| {
            let prio = |k: BuildingKind| {
                if k == BuildingKind::RecyclingPlant {
                    0
                } else {
                    1
                }
            };
            prio(a.kind)
                .cmp(&prio(b.kind))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })?;

    let target_buf = (fac.needs_lead * 8.0).max(24.0);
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

fn feed_factory_gunpowder(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    want_paused: bool,
    only_dest: Option<Entity>,
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::SingleBaseGunpowder;
    let fac = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && !b.has_demo
                && only_dest.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::Factory
                && b.is_paused == want_paused
                && b.worker_can_deliver(res, skip_tr)
                && b.needs_gunpowder > 0.0
                && b.free_space_for(res) >= 1.0
                && b.amount(res) < (b.needs_gunpowder * 8.0).max(24.0)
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
                && b.worker_can_pull(res, skip_tr)
                && b.offers_as_output(res, 1.0)
                && matches!(
                    b.kind,
                    BuildingKind::ChemicalPlant | BuildingKind::Warehouse
                )
        })
        .min_by(|a, b| {
            let prio = |k: BuildingKind| {
                if k == BuildingKind::ChemicalPlant {
                    0
                } else {
                    1
                }
            };
            prio(a.kind)
                .cmp(&prio(b.kind))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })?;

    let target_buf = (fac.needs_gunpowder * 8.0).max(24.0);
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
fn feed_drone_center_modules(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    allowed: ResourceMask,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    only_dest: Option<Entity>,
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    for res in [ResourceKind::Metal, ResourceKind::CopperWire] {
        if !allowed.contains(res) {
            continue;
        }
        let Some(dc) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && !b.is_paused
                    && only_dest.is_none_or(|e| e == b.entity)
                    && b.kind == BuildingKind::DroneCenter
                    && b.worker_can_deliver(res, skip_tr)
                    && b.accepts_as_input(res, 0.5)
            })
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        else {
            continue;
        };

        let src_info = if res == ResourceKind::Metal {
            find_metal_supply_for(faction, dc.pos, bldgs, hubs, Some(dc.entity), skip_tr)
        } else {
            bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && b.entity != dc.entity
                        && b.worker_can_pull(res, skip_tr)
                        && b.offers_as_output(res, 1.0)
                        && matches!(
                            b.kind,
                            BuildingKind::Warehouse | BuildingKind::RecyclingPlant
                        )
                })
                .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                .map(|b| (b.entity, b.amount(res)))
                .or_else(|| {
                    hubs.iter()
                        .filter(|h| {
                            h.faction == faction
                                && h.worker_can_pull(res, skip_tr)
                                && h.amount(res) >= 1.0
                        })
                        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                        .map(|h| (h.entity, h.amount(res)))
                })
        };

        let Some((src_e, avail)) = src_info else {
            continue;
        };
        let amt = cap.min(dc.free_space_for(res)).min(avail);
        if amt >= 0.5 {
            return Some(WorkerBehavior::TransportPickup {
                source: src_e,
                dest: dc.entity,
                resource: res,
                amount: amt,
            });
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn feed_chemical_plant_solids(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    allowed: ResourceMask,
    bldgs: &[BuildingSnap],
    want_paused: bool,
    only_dest: Option<Entity>,
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    const CHEM_SOLID_INPUTS: [ResourceKind; 4] = [
        ResourceKind::Sulfur,
        ResourceKind::Wood,
        ResourceKind::SodiumHydroxide,
        ResourceKind::WoodPulp,
    ];
    for &res in &CHEM_SOLID_INPUTS {
        if !allowed.contains(res) {
            continue;
        }
        let Some(cp) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && only_dest.is_none_or(|e| e == b.entity)
                    && b.kind == BuildingKind::ChemicalPlant
                    && b.is_paused == want_paused
                    && b.worker_can_deliver(res, skip_tr)
                    && b.accepts_as_input(res, 1.0)
                    && b.amount(res) < 30.0
            })
            .min_by(|a, b| {
                a.amount(res)
                    .total_cmp(&b.amount(res))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            })
        else {
            continue;
        };

        let Some(src) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && b.entity != cp.entity
                    && b.worker_can_pull(res, skip_tr)
                    && b.offers_as_output(res, 1.0)
                    && matches!(
                        b.kind,
                        BuildingKind::OilRefinery
                            | BuildingKind::ChemicalPlant
                            | BuildingKind::Warehouse
                    )
            })
            .min_by(|a, b| {
                let prio = |k: BuildingKind| {
                    if k == BuildingKind::Warehouse { 1 } else { 0 }
                };
                prio(a.kind)
                    .cmp(&prio(b.kind))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            })
        else {
            continue;
        };

        let amt = cap.min(cp.free_space_for(res)).min(src.amount(res));
        if amt >= 0.5 {
            return Some(WorkerBehavior::TransportPickup {
                source: src.entity,
                dest: cp.entity,
                resource: res,
                amount: amt,
            });
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn unload_chemical_plant_outputs(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    allowed: ResourceMask,
    bldgs: &[BuildingSnap],
    min_amount: f32,
    only_source: Option<Entity>,
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    const CHEM_SOLID_OUTPUTS: [ResourceKind; 3] = [
        ResourceKind::SodiumHydroxide,
        ResourceKind::WoodPulp,
        ResourceKind::SingleBaseGunpowder,
    ];
    for &res in &CHEM_SOLID_OUTPUTS {
        if !allowed.contains(res) {
            continue;
        }
        let Some(cp) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && only_source.is_none_or(|e| e == b.entity)
                    && b.kind == BuildingKind::ChemicalPlant
                    && b.worker_can_pull(res, skip_tr)
                    && b.offers_as_output(res, min_amount)
            })
            .max_by(|a, b| a.amount(res).total_cmp(&b.amount(res)))
        else {
            continue;
        };

        let dest = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && b.entity != cp.entity
                    && matches!(b.kind, BuildingKind::ChemicalPlant | BuildingKind::Factory)
                    && b.worker_can_deliver(res, skip_tr)
                    && b.accepts_as_input(res, 1.0)
            })
            .min_by(|a, b| {
                (a.is_paused as u8)
                    .cmp(&(b.is_paused as u8))
                    .then_with(|| a.amount(res).total_cmp(&b.amount(res)))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            })
            .or_else(|| {
                bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && !b.has_demo
                            && b.kind == BuildingKind::Warehouse
                            && b.worker_can_deliver(res, skip_tr)
                            && b.accepts(res)
                            && b.free_space >= 1.0
                    })
                    .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            });

        if let Some(d) = dest {
            let amt = cap.min(cp.amount(res)).min(d.free_space_for(res));
            if amt >= 0.5 {
                return Some(WorkerBehavior::TransportPickup {
                    source: cp.entity,
                    dest: d.entity,
                    resource: res,
                    amount: amt,
                });
            }
        }
    }
    None
}

fn unload_oil_refinery_sulfur(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    min_sulfur: f32,
    only_source: Option<Entity>,
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::Sulfur;
    let refinery = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && only_source.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::OilRefinery
                && b.worker_can_pull(res, skip_tr)
                && b.amount(res) >= min_sulfur
        })
        .max_by(|a, b| a.amount(res).total_cmp(&b.amount(res)))?;

    let dest = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && !b.has_demo
                && b.kind == BuildingKind::ChemicalPlant
                && b.worker_can_deliver(res, skip_tr)
                && b.accepts_as_input(res, 1.0)
        })
        .min_by(|a, b| {
            (a.is_paused as u8)
                .cmp(&(b.is_paused as u8))
                .then_with(|| a.amount(res).total_cmp(&b.amount(res)))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })
        .or_else(|| {
            bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && !b.has_demo
                        && b.kind == BuildingKind::Warehouse
                        && b.worker_can_deliver(res, skip_tr)
                        && b.accepts(res)
                        && b.free_space >= 1.0
                })
                .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })?;

    let amt = cap.min(refinery.amount(res)).min(dest.free_space_for(res));
    if amt >= 0.5 {
        Some(WorkerBehavior::TransportPickup {
            source: refinery.entity,
            dest: dest.entity,
            resource: res,
            amount: amt,
        })
    } else {
        None
    }
}

fn unload_factory_battery_packs(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    bldgs: &[BuildingSnap],
    only_source: Option<Entity>,
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    let res = ResourceKind::BatteryPack;
    let fac = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && only_source.is_none_or(|e| e == b.entity)
                && b.kind == BuildingKind::Factory
                && b.worker_can_pull(res, skip_tr)
                && b.needs_battery_packs <= 0.0
                && b.amount(res) >= 1.0
        })
        .max_by(|a, b| a.amount(res).total_cmp(&b.amount(res)))?;

    let dest = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && !b.has_demo
                && b.kind == BuildingKind::SupplyCache
                && b.worker_can_deliver(res, skip_tr)
                && b.accepts(res)
                && b.free_space >= 1.0
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        .or_else(|| {
            bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && !b.has_demo
                        && b.kind == BuildingKind::Warehouse
                        && b.worker_can_deliver(res, skip_tr)
                        && b.accepts(res)
                        && b.free_space >= 1.0
                })
                .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })?;

    let amt = cap.min(fac.amount(res)).min(dest.free_space);
    if amt >= 0.5 {
        Some(WorkerBehavior::TransportPickup {
            source: fac.entity,
            dest: dest.entity,
            resource: res,
            amount: amt,
        })
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn stock_depots_from_warehouses(
    faction: Faction,
    pos: Vec2,
    cap: f32,
    allowed: ResourceMask,
    bldgs: &[BuildingSnap],
    only_source: Option<Entity>,
    only_dest: Option<Entity>,
    skip_tr: bool,
) -> Option<WorkerBehavior> {
    for wh in bldgs.iter().filter(|b| {
        b.faction == faction
            && only_source.is_none_or(|e| e == b.entity)
            && b.kind == BuildingKind::Warehouse
    }) {
        for &res in &ResourceKind::SUPPLY_CACHE_TYPES {
            if !allowed.contains(res) || !wh.worker_can_pull(res, skip_tr) {
                continue;
            }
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
                        && b.worker_can_deliver(res, skip_tr)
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
