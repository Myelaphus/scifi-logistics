use bevy::prelude::*;
use std::collections::HashSet;

use crate::config::GameConfig;
use crate::fog::FogOfWar;
use crate::logistics::exec::is_in_enemy_territory;
use crate::logistics::snapshot::{
    BuildingSnap, ClaimSets, ForestSnap, HubSnap, OreSnap, PileSnap, ScrapSnap, SiteSnap, UnitSnap,
};
use crate::logistics::transport::{
    dest_free_space, evacuate_rejected_storage, find_best_delivery_dest, pick_worker_transport_job,
};
use crate::map::{build_grid_to_world, overlaps_box_footprint, world_to_build_grid};
use crate::nav::NavGrid;
use crate::territory::TerritoryState;
use crate::types::*;

/// Picks the nearest friendly `FuelingStation` with Diesel and an open refueling bay (0..4)
/// for a Diesel-powered Support drone.
pub fn pick_fueling_station_bay(
    faction: Faction,
    from: Vec2,
    bldgs: &[BuildingSnap],
    claims: &ClaimSets,
    cfg: &GameConfig,
) -> Option<(Entity, usize, Vec2)> {
    let station = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && !b.has_demo
                && b.kind == BuildingKind::FuelingStation
                && b.fluid_amount_of(FluidKind::Diesel) >= 1.0
                && claims.first_free_fuel_bay(b.entity).is_some()
        })
        .min_by(|a, b| from.distance(a.pos).total_cmp(&from.distance(b.pos)))?;
    let bay = claims.first_free_fuel_bay(station.entity)?;
    let bay_pos = BuildingKind::fueling_bay_slots(station.pos, cfg)[bay];
    Some((station.entity, bay, bay_pos))
}

/// Picks the nearest friendly source holding at least 1 Battery Pack for worker-type drones
/// (Supply Cache, Warehouse, Recycling Plant, or deployed Hub).
pub fn pick_battery_source(
    faction: Faction,
    from: Vec2,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    cfg: &GameConfig,
) -> Option<(Entity, Vec2, f32)> {
    let bldg_src = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction
                && (matches!(
                    b.kind,
                    BuildingKind::SupplyCache
                        | BuildingKind::Warehouse
                        | BuildingKind::RecyclingPlant
                ) || (b.kind == BuildingKind::Factory && b.needs_battery_packs <= 0.0))
                && b.amount(ResourceKind::BatteryPack) >= 1.0
        })
        .min_by(|a, b| from.distance(a.pos).total_cmp(&from.distance(b.pos)))
        .map(|b| (b.entity, b.pos, b.radius));

    let hub_src = hubs
        .iter()
        .filter(|h| h.faction == faction && h.amount(ResourceKind::BatteryPack) >= 1.0)
        .min_by(|a, b| from.distance(a.pos).total_cmp(&from.distance(b.pos)))
        .map(|h| (h.entity, h.pos, cfg.power.hub_service_radius));

    match (bldg_src, hub_src) {
        (Some(a), Some(b)) => {
            if from.distance(a.1) <= from.distance(b.1) {
                Some(a)
            } else {
                Some(b)
            }
        }
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// Finds the nearest unoccupied 1x1 build-grid tile near `pos` where a drone can jettison `kind`.
/// Existing piles of the *same* `ResourceKind` may be stacked onto; buildings, construction sites,
/// hubs, ore deposits, scrap heaps, and different-kind piles are excluded.
#[allow(clippy::too_many_arguments)]
pub fn find_unoccupied_adjacent_tile(
    pos: Vec2,
    kind: ResourceKind,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    ores: &[OreSnap],
    scraps: &[ScrapSnap],
    forests: &[ForestSnap],
    piles: &[PileSnap],
    nav: &NavGrid,
    cfg: &GameConfig,
) -> Option<((i32, i32), Vec2)> {
    let grid = cfg.map.build_grid_size;
    let half_w = cfg.map.width * 0.5 - grid * 0.75;
    let half_h = cfg.map.height * 0.5 - grid * 0.75;
    let tile_half = Vec2::splat(grid * 0.45);
    let (ox, oy) = world_to_build_grid(pos, cfg);

    for ring in 0..=5_i32 {
        let mut candidates: Vec<((i32, i32), Vec2, f32)> = Vec::new();
        for dx in -ring..=ring {
            for dy in -ring..=ring {
                if dx.abs().max(dy.abs()) != ring {
                    continue;
                }
                let cell = (ox + dx, oy + dy);
                if nav.is_impassable_terrain_cell(cell.0, cell.1) {
                    continue;
                }
                let cpos = build_grid_to_world(cell.0, cell.1, cfg);
                if cpos.x.abs() > half_w || cpos.y.abs() > half_h {
                    continue;
                }
                if piles.iter().any(|p| {
                    p.cell == cell
                        && ResourceKind::ALL
                            .iter()
                            .any(|&rk| rk != kind && p.amount(rk) > 0.05)
                }) {
                    continue;
                }
                let circles = ores
                    .iter()
                    .map(|o| (o.pos, cfg.map.ore_deposit_radius))
                    .chain(scraps.iter().map(|s| (s.pos, cfg.map.scrap_heap_radius)))
                    .chain(forests.iter().map(|f| (f.pos, cfg.map.forest_tile_radius)));
                let boxes = bldgs
                    .iter()
                    .map(|b| (b.pos, b.half_extents))
                    .chain(sites.iter().map(|s| (s.pos, s.half_extents)))
                    .chain(hubs.iter().map(|h| (h.pos, h.half_extents)));
                if overlaps_box_footprint(cpos, tile_half, circles, boxes) {
                    continue;
                }
                candidates.push((cell, cpos, pos.distance_squared(cpos)));
            }
        }
        if let Some((cell, cpos, _)) = candidates.into_iter().min_by(|a, b| a.2.total_cmp(&b.2)) {
            return Some((cell, cpos));
        }
    }
    None
}

/// If a free-roaming drone has any resource in its own inventory manually marked for removal:
/// - drops it off directly at an accepting building/Hub/site if one with free space exists;
/// - otherwise jettisons it onto an unoccupied adjacent build-grid tile as a `ResourcePile`.
#[allow(clippy::too_many_arguments)]
pub fn pick_self_removal_delivery(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    ores: &[OreSnap],
    scraps: &[ScrapSnap],
    forests: &[ForestSnap],
    piles: &[PileSnap],
    nav: &NavGrid,
    cfg: &GameConfig,
) -> Option<WorkerBehavior> {
    if !inv.has_any_removal_mark() {
        return None;
    }
    for &rk in &ResourceKind::ALL {
        if inv.is_marked_for_removal(rk) && inv.amount(rk) > 0.05 {
            if let Some(dest) = find_best_delivery_dest(faction, pos, rk, bldgs, hubs, sites, None)
            {
                return Some(WorkerBehavior::TransportDeliver { dest, resource: rk });
            }
            if let Some((cell, tile_pos)) = find_unoccupied_adjacent_tile(
                pos, rk, bldgs, hubs, sites, ores, scraps, forests, piles, nav, cfg,
            ) {
                return Some(WorkerBehavior::JettisoningCargo {
                    cell,
                    pos: tile_pos,
                    resource: rk,
                });
            }
        }
    }
    None
}

/// Picks up the nearest revealed loose `ResourcePile` matching `allowed` for which a valid
/// accepting destination with free space exists.
#[allow(clippy::too_many_arguments)]
pub fn pick_resource_pile_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    allowed: ResourceMask,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    piles: &[PileSnap],
    fog: &FogOfWar,
    territory: &TerritoryState,
) -> Option<WorkerBehavior> {
    if inv.free_space() < 0.5 {
        return None;
    }
    let mut candidates: Vec<&PileSnap> = piles
        .iter()
        .filter(|p| {
            p.total() > 0.05
                && fog.is_revealed(faction, p.pos)
                && !is_in_enemy_territory(faction, p.pos, territory)
                && ResourceKind::ALL
                    .iter()
                    .any(|&rk| allowed.contains(rk) && p.amount(rk) > 0.05)
        })
        .collect();
    candidates.sort_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));
    for pile in candidates {
        for &rk in &ResourceKind::ALL {
            let avail = pile.amount(rk);
            if avail <= 0.05 || !allowed.contains(rk) {
                continue;
            }
            if let Some(dest) =
                find_best_delivery_dest(faction, pile.pos, rk, bldgs, hubs, sites, None)
            {
                let space = dest_free_space(dest, rk, bldgs, hubs, sites);
                let amt = inv.free_space().min(avail).min(space);
                if amt > 0.05 {
                    return Some(WorkerBehavior::TransportPickup {
                        source: pile.entity,
                        dest,
                        resource: rk,
                        amount: amt,
                    });
                }
            }
        }
    }
    None
}

/// Picks a `SortingScrap` slot at a friendly `RecyclingPlant` for a `Worker` or `Harvester`.
///
/// - When `assigned_plant` is `Some(plant)`, pins the drone exclusively to an open slot at that
///   plant (even if the plant currently has no Scrap or is paused).
/// - When `assigned_plant` is `None`, auto-assigns to a non-paused plant that has `Scrap >= 1.0`,
///   available output buffer space (`< 74.0`), and fewer than `target_cap` sorters claimed.
#[allow(clippy::too_many_arguments)]
pub fn pick_recycling_sort_job(
    faction: Faction,
    pos: Vec2,
    bldgs: &[BuildingSnap],
    claims: &ClaimSets,
    cfg: &GameConfig,
    assigned_plant: Option<Entity>,
    min_scrap: f32,
    target_cap: usize,
) -> Option<WorkerBehavior> {
    let max_workers = cfg
        .buildings
        .recycling_plant
        .max_workers
        .clamp(1, BuildingKind::RECYCLING_MAX_SLOTS);
    if let Some(plant_e) = assigned_plant {
        let b = bldgs.iter().find(|b| {
            b.entity == plant_e
                && b.faction == faction
                && b.kind == BuildingKind::RecyclingPlant
                && !b.has_demo
        })?;
        let slot = claims.first_free_recycling_slot(b.entity, max_workers)?;
        return Some(WorkerBehavior::SortingScrap {
            plant: b.entity,
            slot,
        });
    }

    let cap = target_cap.min(max_workers);
    if cap == 0 {
        return None;
    }
    let output_total =
        |b: &BuildingSnap| -> f32 { (b.total_stored() - b.amount(ResourceKind::Scrap)).max(0.0) };
    let plant = bldgs
        .iter()
        .filter(|b| {
            let needs_sort =
                b.amount(ResourceKind::Scrap) >= min_scrap.max(1.0) && output_total(b) < 74.0;
            let needs_decomm = b.recycling_decommission_needed;
            b.faction == faction
                && !b.has_demo
                && !b.is_paused
                && b.kind == BuildingKind::RecyclingPlant
                && (needs_sort || needs_decomm)
                && claims.recycling_slot_count(b.entity) < cap
                && claims
                    .first_free_recycling_slot(b.entity, max_workers)
                    .is_some()
        })
        .min_by(|a, b| {
            b.recycling_decommission_needed
                .cmp(&a.recycling_decommission_needed)
                .then_with(|| {
                    claims
                        .recycling_slot_count(a.entity)
                        .cmp(&claims.recycling_slot_count(b.entity))
                })
                .then_with(|| {
                    b.amount(ResourceKind::Scrap)
                        .total_cmp(&a.amount(ResourceKind::Scrap))
                })
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })?;
    let slot = claims.first_free_recycling_slot(plant.entity, max_workers)?;
    Some(WorkerBehavior::SortingScrap {
        plant: plant.entity,
        slot,
    })
}

/// Generalist `DroneKind::Worker` dispatcher: can construct/demolish/repair, run legacy off-line
/// transport (skipping buildings already serviced by Transport Line drones except for whitelist or
/// manual-removal evacuations), bring Battery Packs to low-power worker-type units (including
/// line-bound Transports), remove marked items from drones that can't self-drop, pick up loose
/// ground resource piles, sort scrap at Recycling Plants, and harvest/mine.
#[allow(clippy::too_many_arguments)]
pub fn pick_worker_job(
    w_entity: Entity,
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    focus: WorkerFocus,
    assigned_recycling: Option<Entity>,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    ores: &[OreSnap],
    scraps: &[ScrapSnap],
    forests: &[ForestSnap],
    piles: &[PileSnap],
    units: &[UnitSnap],
    claims: &mut ClaimSets,
    fog: &FogOfWar,
    territory: &TerritoryState,
    cfg: &GameConfig,
) -> Option<WorkerBehavior> {
    // Manual Recycling Plant assignment pins this Worker to sorting at that plant
    // (dropping off any carried Scrap into it first if possible).
    if let Some(plant_e) = assigned_recycling {
        if inv.amount(ResourceKind::Scrap) > 0.1
            && bldgs.iter().any(|b| {
                b.entity == plant_e
                    && b.faction == faction
                    && !b.has_demo
                    && b.free_space_for(ResourceKind::Scrap) >= 0.5
            })
        {
            return Some(WorkerBehavior::DepositingScrap(plant_e));
        }
        return pick_recycling_sort_job(faction, pos, bldgs, claims, cfg, Some(plant_e), 0.0, 4);
    }

    let allow_const = focus.allows_construction();
    let allow_trans = focus.allows_transport();
    let allow_harv = focus.allows_harvest();

    // 0. Resupply low-power / offline worker-type units with Battery Packs (especially line Transports)
    if allow_trans {
        let needy_worker = units
            .iter()
            .filter(|u| {
                if u.entity == w_entity
                    || u.faction != faction
                    || (!u.kind.is_worker_class() && !u.kind.is_aerial())
                    || u.is_carried
                    || u.is_airborne
                    || u.marked_for_decommission
                    || u.over_cap_disabled
                    || claims.worker_battery.contains(&u.entity)
                    || is_in_enemy_territory(faction, u.pos, territory)
                {
                    return false;
                }
                if u.kind.is_aerial() {
                    u.power_frac < 0.70 && pos.distance(u.pos) <= 2200.0
                } else if u.kind == DroneKind::Transport && u.is_rail_snapped {
                    u.power_frac < 0.55
                } else {
                    (u.power_frac <= 0.01 || u.power_frac < 0.35) && pos.distance(u.pos) <= 2200.0
                }
            })
            .min_by(|a, b| {
                let prio = |u: &UnitSnap| -> u8 {
                    if u.power_frac <= 0.01 {
                        0
                    } else if u.kind == DroneKind::Transport && u.is_rail_snapped {
                        1
                    } else {
                        2
                    }
                };
                prio(a)
                    .cmp(&prio(b))
                    .then_with(|| a.power_frac.total_cmp(&b.power_frac))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            });
        if let Some(target) = needy_worker {
            if inv.amount(ResourceKind::BatteryPack) >= 1.0 {
                claims.worker_battery.insert(target.entity);
                return Some(WorkerBehavior::DeliveringBatteryToWorker(target.entity));
            }
            if inv.free_space() >= 1.0
                && let Some((src, _, _)) = pick_battery_source(faction, pos, bldgs, hubs, cfg)
            {
                claims.worker_battery.insert(target.entity);
                return Some(WorkerBehavior::FetchingBatteryForWorker {
                    source: src,
                    target: target.entity,
                });
            }
        }

        // 1. Remove manually marked cargo from drones that cannot drop it off themselves (e.g. Transports)
        if inv.free_space() >= 0.5 {
            let mut drone_candidates: Vec<&UnitSnap> = units
                .iter()
                .filter(|u| {
                    u.entity != w_entity
                        && u.faction == faction
                        && !u.is_carried
                        && !u.marked_removal_cargo.is_empty()
                        && !claims.drone_removal.contains(&u.entity)
                        && !is_in_enemy_territory(faction, u.pos, territory)
                })
                .collect();
            drone_candidates.sort_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));
            for du in drone_candidates {
                for &(res, avail) in &du.marked_removal_cargo {
                    if avail <= 0.05 {
                        continue;
                    }
                    if let Some(dest) =
                        find_best_delivery_dest(faction, pos, res, bldgs, hubs, sites, None)
                    {
                        let space = dest_free_space(dest, res, bldgs, hubs, sites);
                        let amt = inv.free_space().min(avail).min(space);
                        if amt > 0.05 {
                            claims.drone_removal.insert(du.entity);
                            return Some(WorkerBehavior::PickupFromDrone {
                                source_drone: du.entity,
                                dest,
                                resource: res,
                                amount: amt,
                            });
                        }
                    }
                }
            }
        }

        // 2. Evacuate whitelist-excluded or manually marked items from ALL buildings & Hubs
        //    (including buildings serviced by Transport Lines)
        if inv.free_space() >= 0.5
            && let Some(job) = evacuate_rejected_storage(
                faction,
                pos,
                inv.free_space(),
                ResourceMask::ALL,
                bldgs,
                hubs,
                sites,
                None,
            )
        {
            return Some(job);
        }
    }

    // Balanced multi-role dispatch for generalist Workers so unfocused Workers don't
    // starve raw-resource gathering or hauling when construction sites are queued.
    let active_harvesters = claims.harvest_workers.get(&faction).copied().unwrap_or(0);
    let active_builders = claims.build_workers.get(&faction).copied().unwrap_or(0);
    let faction_workers = units
        .iter()
        .filter(|u| u.faction == faction && u.kind == DroneKind::Worker)
        .count()
        .max(1);
    let hungry_power_plant = bldgs.iter().any(|b| {
        b.faction == faction
            && !b.has_demo
            && !b.is_paused
            && b.kind == BuildingKind::PowerPlant
            && b.amount(ResourceKind::Wood) < 25.0
    });
    let hungry_processor = hungry_power_plant
        || bldgs.iter().any(|b| {
            if b.faction != faction || b.has_demo || b.is_paused || b.power_eff <= 0.05 {
                return false;
            }
            match b.kind {
                BuildingKind::RecyclingPlant => {
                    let out_total = (b.total_stored() - b.amount(ResourceKind::Scrap)).max(0.0);
                    b.amount(ResourceKind::Scrap) < 20.0 && out_total < 45.0
                }
                BuildingKind::Smelter => {
                    b.amount(ResourceKind::Ore) < 15.0 && b.amount(ResourceKind::Metal) < 45.0
                }
                _ => false,
            }
        });
    let desired_gatherers = (faction_workers / 3).max(1);

    let require_dropoff = allow_trans || allow_const;

    let active_wood = claims.wood_workers.get(&faction).copied().unwrap_or(0);
    // 2.5 If a PowerPlant needs Wood (with no Wood gatherer active) or a powered
    //     RecyclingPlant/Smelter is hungry and too few drones are gathering, let an
    //     unfocused Worker harvest before piling onto build/transport.
    if allow_harv
        && ((hungry_power_plant && active_wood == 0)
            || (hungry_processor && active_harvesters < desired_gatherers))
        && let Some(job) = pick_harvester_job(
            faction,
            pos,
            inv,
            bldgs,
            hubs,
            sites,
            scraps,
            ores,
            forests,
            piles,
            fog,
            territory,
            None,
            None,
            require_dropoff,
            claims,
            cfg,
        )
    {
        *claims.harvest_workers.entry(faction).or_insert(0) += 1;
        if matches!(
            job,
            WorkerBehavior::HarvestingWood(_) | WorkerBehavior::DepositingWood(_)
        ) {
            *claims.wood_workers.entry(faction).or_insert(0) += 1;
        }
        return Some(job);
    }

    // 3. Construction, demolition, cancelled site evacuation, and building repair
    //    (Cap concurrent generalist builders before hauling so factories & refineries keep
    //     flowing alongside construction; scale up slightly when many sites are queued.)
    let pending_sites = sites
        .iter()
        .filter(|s| s.faction == faction && !s.cancelled)
        .count();
    let max_priority_builders = if pending_sites >= 5 { 4 } else { 2 };
    let defer_const_for_haul =
        allow_const && allow_trans && active_builders >= max_priority_builders;
    if allow_const
        && !defer_const_for_haul
        && let Some(job) = pick_constructor_job(
            faction,
            pos,
            inv,
            bldgs,
            hubs,
            sites,
            piles,
            fog,
            territory,
            &mut claims.repair,
        )
    {
        // Note: skip Constructor step 5 (idle Metal deposit) if we still have transport/harvest work
        let is_idle_metal_dump = matches!(
            job,
            WorkerBehavior::TransportDeliver {
                resource: ResourceKind::Metal,
                ..
            }
        );
        if !is_idle_metal_dump || (!allow_trans && !allow_harv) {
            *claims.build_workers.entry(faction).or_insert(0) += 1;
            return Some(job);
        }
    }

    // 3.5 Staff unpowered Recycling Plants that have Scrap queued for sorting.
    //     Guarantee at least 1 sorter per active plant, scaling up to 2–3 sorters as workforce & Scrap grow
    //     (slot 4 fills automatically in step 5.5 from surplus idle Workers or manual assignment).
    //     Allow drones carrying only Scrap too so full RecyclingPlants (60/60 Scrap) can never deadlock
    //     with Scrap-carrying Workers unable to deposit.
    let can_sort_with_cargo = (inv.total() - inv.amount(ResourceKind::Scrap)) <= 0.1;
    if allow_harv && can_sort_with_cargo {
        if let Some(job) = pick_recycling_sort_job(faction, pos, bldgs, claims, cfg, None, 1.0, 1) {
            return Some(job);
        }
        if faction_workers >= 5
            && let Some(job) =
                pick_recycling_sort_job(faction, pos, bldgs, claims, cfg, None, 25.0, 2)
        {
            return Some(job);
        }
        if faction_workers >= 9
            && let Some(job) =
                pick_recycling_sort_job(faction, pos, bldgs, claims, cfg, None, 40.0, 3)
        {
            return Some(job);
        }
    }

    // 4. Legacy off-line transport (excluding buildings already serviced by Transport Line drones)
    //    plus picking up loose ground ResourcePiles when an accepting destination exists.
    if allow_trans {
        if let Some(job) = pick_worker_transport_job(faction, pos, inv, bldgs, hubs, sites, true) {
            return Some(job);
        }
        if let Some(job) = pick_resource_pile_job(
            faction,
            pos,
            inv,
            ResourceMask::ALL,
            bldgs,
            hubs,
            sites,
            piles,
            fog,
            territory,
        ) {
            return Some(job);
        }
    }

    // 4.5 Deferred construction fallback when no transport work is pending
    if defer_const_for_haul
        && let Some(job) = pick_constructor_job(
            faction,
            pos,
            inv,
            bldgs,
            hubs,
            sites,
            piles,
            fog,
            territory,
            &mut claims.repair,
        )
    {
        let is_idle_metal_dump = matches!(
            job,
            WorkerBehavior::TransportDeliver {
                resource: ResourceKind::Metal,
                ..
            }
        );
        if !is_idle_metal_dump || !allow_harv {
            *claims.build_workers.entry(faction).or_insert(0) += 1;
            return Some(job);
        }
    }

    // 5. Harvest Scrap / Mine Ore / Gather Wood
    if allow_harv
        && let Some(job) = pick_harvester_job(
            faction,
            pos,
            inv,
            bldgs,
            hubs,
            sites,
            scraps,
            ores,
            forests,
            piles,
            fog,
            territory,
            None,
            None,
            require_dropoff,
            claims,
            cfg,
        )
    {
        if !matches!(job, WorkerBehavior::SortingScrap { .. }) {
            *claims.harvest_workers.entry(faction).or_insert(0) += 1;
            if matches!(
                job,
                WorkerBehavior::HarvestingWood(_) | WorkerBehavior::DepositingWood(_)
            ) {
                *claims.wood_workers.entry(faction).or_insert(0) += 1;
            }
        }
        return Some(job);
    }

    // 5.5 Otherwise-idle Workers fill remaining Recycling Plant sorting slots (up to 4 per plant)
    if allow_harv
        && can_sort_with_cargo
        && let Some(job) = pick_recycling_sort_job(
            faction,
            pos,
            bldgs,
            claims,
            cfg,
            None,
            1.0,
            BuildingKind::RECYCLING_MAX_SLOTS,
        )
    {
        return Some(job);
    }

    // 6. Deposit any leftover carried resources when otherwise idle
    for &res in &ResourceKind::ALL {
        if inv.amount(res) > 0.05
            && let Some(dest) = find_best_delivery_dest(faction, pos, res, bldgs, hubs, sites, None)
        {
            return Some(WorkerBehavior::TransportDeliver {
                dest,
                resource: res,
            });
        }
    }

    None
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

#[allow(clippy::too_many_arguments)]
pub fn pick_constructor_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    piles: &[PileSnap],
    fog: &FogOfWar,
    territory: &TerritoryState,
    claimed_repair: &mut HashSet<Entity>,
) -> Option<WorkerBehavior> {
    // 0. Deliver any carried non-build resources first (e.g., evacuated from a demolishing structure).
    //    Keep carried CopperWire if an active construction site currently needs it.
    let active_site_needs_wire = sites
        .iter()
        .any(|s| s.faction == faction && !s.cancelled && s.copper_wire_needed > 0.01);
    for &res in &ResourceKind::ALL {
        if res == ResourceKind::Metal
            || (res == ResourceKind::CopperWire && active_site_needs_wire)
            || inv.amount(res) <= 0.05
        {
            continue;
        }
        if let Some(dest) = find_best_delivery_dest(faction, pos, res, bldgs, hubs, sites, None) {
            return Some(WorkerBehavior::TransportDeliver {
                dest,
                resource: res,
            });
        }
    }

    // 1. Evacuate delivered Metal & Copper Wire from cancelled partial constructions before they despawn
    let mut cancelled_sites: Vec<&SiteSnap> = sites
        .iter()
        .filter(|s| {
            s.faction == faction
                && s.cancelled
                && !is_in_enemy_territory(faction, s.pos, territory)
                && (s.evacuable_metal() > 0.05 || s.evacuable_copper_wire() > 0.05)
        })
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
            if inv.amount(ResourceKind::CopperWire) > 0.05
                && let Some(dest) = find_best_delivery_dest(
                    faction,
                    pos,
                    ResourceKind::CopperWire,
                    bldgs,
                    hubs,
                    sites,
                    Some(site.entity),
                )
            {
                return Some(WorkerBehavior::TransportDeliver {
                    dest,
                    resource: ResourceKind::CopperWire,
                });
            }
            break;
        }
        for (res, avail) in [
            (ResourceKind::Metal, site.evacuable_metal()),
            (ResourceKind::CopperWire, site.evacuable_copper_wire()),
        ] {
            if avail <= 0.05 {
                continue;
            }
            if let Some(dest) =
                find_best_delivery_dest(faction, pos, res, bldgs, hubs, sites, Some(site.entity))
            {
                let space = dest_free_space(dest, res, bldgs, hubs, sites);
                let amt = inv.free_space().min(avail).min(space);
                if amt > 0.05 {
                    return Some(WorkerBehavior::TransportPickup {
                        source: site.entity,
                        dest,
                        resource: res,
                        amount: amt,
                    });
                }
            }
        }
    }

    // 2. Demolition orders (Constructor-only): evacuate any stored resources first,
    //    then salvage building metal into Constructor inventory (depositing at Warehouse when full).
    let mut demo_bldgs: Vec<&BuildingSnap> = bldgs
        .iter()
        .filter(|b| {
            b.faction == faction && b.has_demo && !is_in_enemy_territory(faction, b.pos, territory)
        })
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
        piles
            .iter()
            .filter(|p| {
                p.amount(ResourceKind::Metal) >= 0.5
                    && fog.is_revealed(faction, p.pos)
                    && !is_in_enemy_territory(faction, p.pos, territory)
            })
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            .map(|p| p.entity)
            .or_else(|| find_metal_source(faction, pos, bldgs, hubs, 1.0))
            .or_else(|| {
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

    let find_ctor_copper_wire = || {
        let res = ResourceKind::CopperWire;
        piles
            .iter()
            .filter(|p| {
                p.amount(res) >= 0.5
                    && fog.is_revealed(faction, p.pos)
                    && !is_in_enemy_territory(faction, p.pos, territory)
            })
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            .map(|p| p.entity)
            .or_else(|| {
                bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.kind == BuildingKind::Warehouse
                            && b.amount(res) >= 0.5
                    })
                    .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                    .map(|b| b.entity)
            })
            .or_else(|| {
                bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && b.kind == BuildingKind::RecyclingPlant
                            && b.amount(res) >= 0.5
                    })
                    .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                    .map(|b| b.entity)
            })
            .or_else(|| {
                hubs.iter()
                    .filter(|h| h.faction == faction && h.amount(res) >= 0.5)
                    .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                    .map(|h| h.entity)
            })
    };

    // 3. Strict FIFO order for active (non-cancelled) queued construction sites
    if let Some(site) = sites.iter().find(|s| {
        s.faction == faction && !s.cancelled && !is_in_enemy_territory(faction, s.pos, territory)
    }) {
        let needs_m = site.metal_needed > 0.01;
        let needs_w = site.copper_wire_needed > 0.01;
        if needs_m || needs_w {
            let can_deliver_carried = (needs_m && inv.amount(ResourceKind::Metal) > 0.1)
                || (needs_w && inv.amount(ResourceKind::CopperWire) > 0.1);
            let all_covered =
                site.uncovered_metal() <= 0.01 && site.uncovered_copper_wire() <= 0.01;
            if can_deliver_carried || all_covered {
                return Some(WorkerBehavior::BuildingSite(site.entity));
            }
            if site.uncovered_metal() > 0.01
                && inv.free_space() > 0.5
                && let Some(src) = find_ctor_metal()
            {
                return Some(WorkerBehavior::FetchingMetalForBuild {
                    source: src,
                    site: site.entity,
                });
            }
            if site.uncovered_copper_wire() > 0.01
                && inv.free_space() > 0.5
                && let Some(src) = find_ctor_copper_wire()
            {
                return Some(WorkerBehavior::FetchingCopperWireForBuild {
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
                && b.kind.has_health()
                && !b.has_demo
                && b.health < b.max_health - 2.0
                && !claimed_repair.contains(&b.entity)
                && !is_in_enemy_territory(faction, b.pos, territory)
        })
        .min_by(|a, b| (a.health / a.max_health).total_cmp(&(b.health / b.max_health)))
    {
        if inv.amount(ResourceKind::Metal) < 1.0 {
            if inv.free_space() > 0.5
                && let Some(src) = find_ctor_metal()
            {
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
        .min_by(|a, b| {
            // Prefer unpaused processors and feed emptiest buffers first (bucketed by 12 units)
            // so a nearer PowerPlant/RecyclingPlant/Smelter never starves a second one.
            let a_bucket = (a.amount(res) / 12.0).floor() as i32;
            let b_bucket = (b.amount(res) / 12.0).floor() as i32;
            a.is_paused
                .cmp(&b.is_paused)
                .then_with(|| a_bucket.cmp(&b_bucket))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        })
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

#[allow(clippy::too_many_arguments)]
pub fn pick_miner_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    ores: &[OreSnap],
    piles: &[PileSnap],
    fog: &FogOfWar,
    territory: &TerritoryState,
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

    if inv.free_space() <= 0.5 {
        return if carrying_ore > 0.1 {
            dropoff.map(WorkerBehavior::DepositingOre)
        } else {
            None
        };
    }

    // Pick up any loose ground Ore pile first (when unassigned) so dropped Ore gets reclaimed
    if assigned_ore.is_none()
        && let Some(job) = pick_resource_pile_job(
            faction,
            pos,
            inv,
            ResourceMask::from_kind(ResourceKind::Ore),
            bldgs,
            hubs,
            sites,
            piles,
            fog,
            territory,
        )
    {
        return Some(job);
    }

    let deposit = if let Some(target_ore) = assigned_ore {
        ores.iter().find(|o| {
            o.entity == target_ore
                && o.remaining > 0.05
                && !is_in_enemy_territory(faction, o.pos, territory)
        })
    } else {
        ores.iter()
            .filter(|o| {
                o.remaining > 0.05
                    && fog.is_revealed(faction, o.pos)
                    && !is_in_enemy_territory(faction, o.pos, territory)
            })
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
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    scraps: &[ScrapSnap],
    ores: &[OreSnap],
    forests: &[ForestSnap],
    piles: &[PileSnap],
    fog: &FogOfWar,
    territory: &TerritoryState,
    assigned_node: Option<Entity>,
    assigned_recycling: Option<Entity>,
    require_dropoff: bool,
    claims: &ClaimSets,
    cfg: &GameConfig,
) -> Option<WorkerBehavior> {
    let active_wood_workers = claims.wood_workers.get(&faction).copied().unwrap_or(0);
    let carrying_scrap = inv.amount(ResourceKind::Scrap);
    let carrying_ore = inv.amount(ResourceKind::Ore);
    let carrying_wood = inv.amount(ResourceKind::Wood);

    // Manual Recycling Plant assignment pins this Harvester to sorting at that plant
    // (depositing any carried Scrap into it first if space exists).
    if let Some(plant_e) = assigned_recycling {
        if carrying_scrap > 0.1
            && bldgs.iter().any(|b| {
                b.entity == plant_e
                    && b.faction == faction
                    && !b.has_demo
                    && b.free_space_for(ResourceKind::Scrap) >= 0.5
            })
        {
            return Some(WorkerBehavior::DepositingScrap(plant_e));
        }
        return pick_recycling_sort_job(faction, pos, bldgs, claims, cfg, Some(plant_e), 0.0, 4);
    }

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
    let wood_dropoff = find_raw_dropoff(
        faction,
        pos,
        bldgs,
        ResourceKind::Wood,
        BuildingKind::PowerPlant,
    );

    if inv.free_space() <= 0.5 {
        if carrying_scrap > 0.1 {
            if let Some(d) = scrap_dropoff {
                return Some(WorkerBehavior::DepositingScrap(d));
            }
            // If all RecyclingPlants are full of Scrap (60/60) and no Warehouse accepts Scrap,
            // step onto a sorting tile to process the backlog instead of deadlocking idle!
            if assigned_node.is_none()
                && (inv.total() - carrying_scrap) <= 0.1
                && let Some(job) = pick_recycling_sort_job(
                    faction,
                    pos,
                    bldgs,
                    claims,
                    cfg,
                    None,
                    1.0,
                    BuildingKind::RECYCLING_MAX_SLOTS,
                )
            {
                return Some(job);
            }
            return None;
        }
        if carrying_ore > 0.1 {
            return ore_dropoff.map(WorkerBehavior::DepositingOre);
        }
        if carrying_wood > 0.1 {
            return wood_dropoff.map(WorkerBehavior::DepositingWood);
        }
        // Deliver any other resources gathered from wreckage/scrap piles (e.g. Metal, BatteryPack, Ammo)
        for &rk in &ResourceKind::ALL {
            if inv.amount(rk) > 0.1
                && let Some(dest) =
                    find_best_delivery_dest(faction, pos, rk, bldgs, hubs, sites, None)
            {
                return Some(WorkerBehavior::TransportDeliver { dest, resource: rk });
            }
        }
        return None;
    }

    // Reclaim any loose ground scrap/wreckage/resource piles when unassigned (Workers & Harvesters)
    if assigned_node.is_none()
        && let Some(job) = pick_resource_pile_job(
            faction,
            pos,
            inv,
            ResourceMask::ALL,
            bldgs,
            hubs,
            sites,
            piles,
            fog,
            territory,
        )
    {
        return Some(job);
    }

    if let Some(target) = assigned_node {
        if let Some(s) = scraps.iter().find(|s| {
            s.entity == target
                && s.remaining > 0.05
                && !is_in_enemy_territory(faction, s.pos, territory)
        }) {
            if carrying_ore > 0.1
                && let Some(d) = ore_dropoff
            {
                return Some(WorkerBehavior::DepositingOre(d));
            }
            if carrying_wood > 0.1
                && let Some(d) = wood_dropoff
            {
                return Some(WorkerBehavior::DepositingWood(d));
            }
            if scrap_dropoff.is_some() || (!require_dropoff && inv.free_space() > 0.5) {
                return Some(WorkerBehavior::HarvestingScrap(s.entity));
            }
        } else if let Some(o) = ores.iter().find(|o| {
            o.entity == target
                && o.remaining > 0.05
                && !is_in_enemy_territory(faction, o.pos, territory)
        }) {
            if carrying_scrap > 0.1
                && let Some(d) = scrap_dropoff
            {
                return Some(WorkerBehavior::DepositingScrap(d));
            }
            if carrying_wood > 0.1
                && let Some(d) = wood_dropoff
            {
                return Some(WorkerBehavior::DepositingWood(d));
            }
            if ore_dropoff.is_some() || (!require_dropoff && inv.free_space() > 0.5) {
                return Some(WorkerBehavior::Mining(o.entity));
            }
        } else if let Some(f) = forests.iter().find(|f| {
            f.entity == target
                && f.remaining > 0.05
                && !is_in_enemy_territory(faction, f.pos, territory)
        }) {
            if carrying_scrap > 0.1
                && let Some(d) = scrap_dropoff
            {
                return Some(WorkerBehavior::DepositingScrap(d));
            }
            if carrying_ore > 0.1
                && let Some(d) = ore_dropoff
            {
                return Some(WorkerBehavior::DepositingOre(d));
            }
            if wood_dropoff.is_some() || (!require_dropoff && inv.free_space() > 0.5) {
                return Some(WorkerBehavior::HarvestingWood(f.entity));
            }
        }
    } else {
        let nearest_scrap = scraps
            .iter()
            .filter(|s| {
                s.remaining > 0.05
                    && fog.is_revealed(faction, s.pos)
                    && !is_in_enemy_territory(faction, s.pos, territory)
            })
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));
        let nearest_ore = ores
            .iter()
            .filter(|o| {
                o.remaining > 0.05
                    && fog.is_revealed(faction, o.pos)
                    && !is_in_enemy_territory(faction, o.pos, territory)
            })
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));
        let nearest_forest = forests
            .iter()
            .filter(|f| {
                f.remaining > 0.05
                    && fog.is_revealed(faction, f.pos)
                    && !is_in_enemy_territory(faction, f.pos, territory)
            })
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));

        // Prioritize Wood fuel only up to a proportional Wood-gatherer quota (1 per 2 PowerPlants)
        // so multiple idle Workers don't all abandon Scrap/Metal to swarm one PowerPlant.
        let active_plants: Vec<&BuildingSnap> = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && !b.is_paused
                    && b.kind == BuildingKind::PowerPlant
            })
            .collect();
        let plants_needing_wood = active_plants
            .iter()
            .filter(|b| b.amount(ResourceKind::Wood) < 28.0)
            .count();
        let all_plants_critical_wood = !active_plants.is_empty()
            && active_plants
                .iter()
                .all(|b| b.amount(ResourceKind::Wood) < 18.0);
        let desired_wood_workers = plants_needing_wood.min(active_plants.len().div_ceil(2));
        let recycler_starved_scrap = bldgs.iter().any(|b| {
            b.faction == faction
                && !b.has_demo
                && !b.is_paused
                && b.kind == BuildingKind::RecyclingPlant
                && b.amount(ResourceKind::Scrap) < 12.0
        });
        let prioritize_wood = active_wood_workers < desired_wood_workers
            && (all_plants_critical_wood || !recycler_starved_scrap);
        if prioritize_wood && let Some(f) = nearest_forest {
            if carrying_scrap > 0.1
                && let Some(d) = scrap_dropoff
            {
                return Some(WorkerBehavior::DepositingScrap(d));
            }
            if carrying_ore > 0.1
                && let Some(d) = ore_dropoff
            {
                return Some(WorkerBehavior::DepositingOre(d));
            }
            if wood_dropoff.is_some() || (!require_dropoff && inv.free_space() > 0.5) {
                return Some(WorkerBehavior::HarvestingWood(f.entity));
            }
        }

        // If an unassigned Harvester has empty cargo and a RecyclingPlant has Scrap queued with
        // no sorters (or is nearly full of Scrap with an open sorting slot), step in to sort!
        if !require_dropoff && inv.total() <= 0.1 {
            if let Some(job) =
                pick_recycling_sort_job(faction, pos, bldgs, claims, cfg, None, 15.0, 1)
            {
                return Some(job);
            }
            if let Some(job) = pick_recycling_sort_job(
                faction,
                pos,
                bldgs,
                claims,
                cfg,
                None,
                40.0,
                BuildingKind::RECYCLING_MAX_SLOTS,
            ) {
                return Some(job);
            }
        }

        // First pass: prefer resource types that actually have an accepting dropoff building
        // within practical hauling range (so unassigned Harvesters/Workers don't trek across the
        // map to distant scouted Ore/Scrap patches and die of battery exhaustion).
        let dropoff_pos =
            |ent: Entity| -> Option<Vec2> { bldgs.iter().find(|b| b.entity == ent).map(|b| b.pos) };
        if let Some(s) = nearest_scrap
            && let Some(sd) = scrap_dropoff
            && dropoff_pos(sd).is_none_or(|dp| dp.distance(s.pos) <= 1800.0)
        {
            if carrying_ore > 0.1
                && let Some(d) = ore_dropoff
            {
                return Some(WorkerBehavior::DepositingOre(d));
            }
            if carrying_wood > 0.1
                && let Some(d) = wood_dropoff
            {
                return Some(WorkerBehavior::DepositingWood(d));
            }
            return Some(WorkerBehavior::HarvestingScrap(s.entity));
        }
        if let Some(o) = nearest_ore
            && let Some(od) = ore_dropoff
            && dropoff_pos(od).is_none_or(|dp| dp.distance(o.pos) <= 1500.0)
        {
            if carrying_scrap > 0.1
                && let Some(d) = scrap_dropoff
            {
                return Some(WorkerBehavior::DepositingScrap(d));
            }
            if carrying_wood > 0.1
                && let Some(d) = wood_dropoff
            {
                return Some(WorkerBehavior::DepositingWood(d));
            }
            return Some(WorkerBehavior::Mining(o.entity));
        }
        if let Some(f) = nearest_forest
            && let Some(wd) = wood_dropoff
            && dropoff_pos(wd).is_none_or(|dp| dp.distance(f.pos) <= 1800.0)
        {
            if carrying_scrap > 0.1
                && let Some(d) = scrap_dropoff
            {
                return Some(WorkerBehavior::DepositingScrap(d));
            }
            if carrying_ore > 0.1
                && let Some(d) = ore_dropoff
            {
                return Some(WorkerBehavior::DepositingOre(d));
            }
            return Some(WorkerBehavior::HarvestingWood(f.entity));
        }

        // Second pass (harvest-only drones when no dropoff building exists yet): gather into cargo
        if !require_dropoff && inv.free_space() > 0.5 {
            if let Some(s) = nearest_scrap {
                return Some(WorkerBehavior::HarvestingScrap(s.entity));
            }
            if let Some(o) = nearest_ore {
                return Some(WorkerBehavior::Mining(o.entity));
            }
            if let Some(f) = nearest_forest {
                return Some(WorkerBehavior::HarvestingWood(f.entity));
            }
        }
    }

    if carrying_scrap > 0.1 {
        return scrap_dropoff.map(WorkerBehavior::DepositingScrap);
    }
    if carrying_ore > 0.1 {
        return ore_dropoff.map(WorkerBehavior::DepositingOre);
    }
    if carrying_wood > 0.1 {
        return wood_dropoff.map(WorkerBehavior::DepositingWood);
    }
    if assigned_node.is_none()
        && (inv.total() - carrying_scrap) <= 0.1
        && let Some(job) = pick_recycling_sort_job(
            faction,
            pos,
            bldgs,
            claims,
            cfg,
            None,
            1.0,
            BuildingKind::RECYCLING_MAX_SLOTS,
        )
    {
        return Some(job);
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub fn pick_repair_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    units: &[UnitSnap],
    territory: &TerritoryState,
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
                && !u.is_airborne
                && !u.marked_for_decommission
                && !u.over_cap_disabled
                && matches!(u.health_tier, DamageTier::Minor | DamageTier::Moderate)
                && !claimed.contains(&u.entity)
                && !is_in_enemy_territory(faction, u.pos, territory)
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

#[allow(clippy::too_many_arguments)]
pub fn pick_supply_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    units: &[UnitSnap],
    territory: &TerritoryState,
    servicing_bg: Option<u32>,
    last_resupply_pos: Option<Vec2>,
    claimed: &mut HashSet<Entity>,
) -> Option<WorkerBehavior> {
    let has_battery = inv.amount(ResourceKind::BatteryPack) >= 1.0;

    // 1. Continue sweeping the active Battle Group (or local cluster when ungrouped) first!
    // While already out servicing a BG, deliver carried ammo/battery packs to every eligible
    // member missing even a single shot (`ammo_frac < 0.98`) before leaving or refilling.
    if servicing_bg.is_some() || last_resupply_pos.is_some() {
        const LOCAL_SWEEP_RADIUS: f32 = 260.0;
        let bg_target = units
            .iter()
            .filter(|u| {
                let in_scope = match servicing_bg {
                    Some(gid) => u.battle_group == Some(gid),
                    None => {
                        last_resupply_pos.is_some_and(|lp| u.pos.distance(lp) <= LOCAL_SWEEP_RADIUS)
                    }
                };
                if !in_scope {
                    return false;
                }
                let needs_battery =
                    u.kind.uses_battery_packs() && u.power_frac < 0.55 && has_battery;
                let needs_ammo =
                    u.ammo_frac < 0.98 && u.ammo_kind.is_some_and(|ak| inv.amount(ak) >= 0.5);
                u.faction == faction
                    && u.kind.is_combat()
                    && u.health_tier != DamageTier::Heavy
                    && !u.is_carried
                    && !u.marked_for_decommission
                    && !u.over_cap_disabled
                    && !claimed.contains(&u.entity)
                    && !is_in_enemy_territory(faction, u.pos, territory)
                    && (needs_battery || needs_ammo)
            })
            .min_by(|a, b| {
                let is_crit = |u: &UnitSnap| -> bool {
                    u.ammo_frac < 0.35
                        || (u.kind.uses_battery_packs() && u.power_frac < 0.25 && has_battery)
                };
                (is_crit(b) as u8)
                    .cmp(&(is_crit(a) as u8))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            });

        if let Some(u) = bg_target {
            claimed.insert(u.entity);
            return Some(WorkerBehavior::ResupplyingUnit(u.entity));
        }
    }

    // 2. Global dispatch: pick a friendly combat unit needing ammo (< 85%) or a battery pack,
    //    or a friendly worker-type drone needing a Battery Pack (low battery or offline).
    //    Skip freshly spawned `!ready_to_deploy` combat units already right next to a stocked
    //    base AmmoDepot / SupplyCache so Supply Drones don't abort their refill tour for them.
    let loading_at_stocked_depot = |u: &UnitSnap| -> bool {
        if !u.kind.is_combat() || u.ready_to_deploy {
            return false;
        }
        let Some(ak) = u.ammo_kind else {
            return false;
        };
        bldgs.iter().any(|b| {
            b.faction == faction
                && !b.has_demo
                && matches!(b.kind, BuildingKind::AmmoDepot | BuildingKind::SupplyCache)
                && b.amount(ak) >= 5.0
                && u.pos.distance(b.pos) <= b.service_radius + 45.0
        })
    };

    let unit_target = units
        .iter()
        .filter(|u| {
            let is_combat = u.kind.is_combat();
            let is_worker = u.kind.category() == Some(DroneCategory::Worker);
            if !is_combat && !is_worker {
                return false;
            }
            let needs_battery = u.kind.uses_battery_packs()
                && has_battery
                && (u.power_frac < 0.45 || (is_worker && u.is_offline));
            let needs_ammo = is_combat
                && u.ammo_frac < 0.85
                && u.ammo_kind.is_some_and(|ak| inv.amount(ak) >= 1.0)
                && !loading_at_stocked_depot(u);
            u.faction == faction
                && u.health_tier != DamageTier::Heavy
                && !u.is_carried
                && !u.marked_for_decommission
                && !u.over_cap_disabled
                && !claimed.contains(&u.entity)
                && !is_in_enemy_territory(faction, u.pos, territory)
                && (needs_battery || needs_ammo)
        })
        .min_by(|a, b| {
            let is_crit = |u: &UnitSnap| -> bool {
                (u.kind.uses_battery_packs()
                    && (u.power_frac < 0.25 || u.is_offline)
                    && has_battery)
                    || (u.kind.is_combat() && u.ammo_frac < 0.35)
            };
            let tier = |u: &UnitSnap| -> u8 {
                if is_crit(u) {
                    0
                } else if u.kind.is_combat() {
                    1
                } else {
                    2
                }
            };
            let frac = |u: &UnitSnap| -> f32 {
                if !u.kind.is_combat() {
                    u.power_frac
                } else if u.kind.uses_battery_packs() && has_battery {
                    u.ammo_frac.min(u.power_frac)
                } else {
                    u.ammo_frac
                }
            };
            tier(a)
                .cmp(&tier(b))
                .then_with(|| frac(a).total_cmp(&frac(b)))
                .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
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
                    && (matches!(
                        b.kind,
                        BuildingKind::SupplyCache
                            | BuildingKind::AmmoDepot
                            | BuildingKind::Warehouse
                            | BuildingKind::RecyclingPlant
                    ) || (b.kind == BuildingKind::Factory && b.needs_battery_packs <= 0.0))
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
        let allowed_ammo_count = ResourceKind::ACTIVE_AMMO_TYPES
            .iter()
            .filter(|&&ak| inv.accepts(ak))
            .count();
        let target_per_type = if allowed_ammo_count > 0 {
            inv.general_capacity() / allowed_ammo_count as f32
        } else {
            0.0
        };
        let wants_missing_ammo = |ak: ResourceKind| -> bool {
            inv.accepts(ak) && inv.amount(ak) + 1.0 < target_per_type
        };

        // First prefer a depot/cache offering Battery Packs (if needed) or an accepted ammo type
        // we are still below our balanced per-type share on, prioritizing ammo types actively
        // needed by frontline combat units.
        let depot = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && matches!(b.kind, BuildingKind::SupplyCache | BuildingKind::AmmoDepot)
                    && ((wants_packs && b.amount(ResourceKind::BatteryPack) >= 1.0)
                        || (wants_ammo
                            && ResourceKind::ACTIVE_AMMO_TYPES
                                .iter()
                                .any(|&ak| wants_missing_ammo(ak) && b.amount(ak) >= 5.0)))
            })
            .min_by(|a, b| {
                let depot_serves_urgent = |dep: &BuildingSnap| -> bool {
                    wants_ammo
                        && ResourceKind::ACTIVE_AMMO_TYPES.iter().any(|&ak| {
                            wants_missing_ammo(ak)
                                && dep.amount(ak) >= 5.0
                                && units.iter().any(|u| {
                                    u.faction == faction
                                        && u.kind.is_combat()
                                        && u.health_tier != DamageTier::Heavy
                                        && !u.is_carried
                                        && !u.marked_for_decommission
                                        && !u.over_cap_disabled
                                        && u.ammo_frac < 0.85
                                        && u.ammo_kind == Some(ak)
                                })
                        })
                };
                (depot_serves_urgent(b) as u8)
                    .cmp(&(depot_serves_urgent(a) as u8))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            })
            .or_else(|| {
                // Fallback: if no source stocks any missing ammo type (e.g. single-ammo base),
                // top off remaining cargo space from the nearest depot/cache with any accepted ammo.
                bldgs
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
                    .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            });
        if let Some(d) = depot {
            return Some(WorkerBehavior::RefillingSupply(d.entity));
        }

        if wants_packs {
            let pack_src = bldgs
                .iter()
                .filter(|b| {
                    b.faction == faction
                        && (matches!(
                            b.kind,
                            BuildingKind::Warehouse | BuildingKind::RecyclingPlant
                        ) || (b.kind == BuildingKind::Factory && b.needs_battery_packs <= 0.0))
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

/// Returns `true` if `target_pos` is safe for a friendly Hauler to salvage a disabled enemy drone
/// without risking combat damage (away from active enemy combat drones, enemy territory, and the
/// enemy frontline border).
pub fn is_enemy_salvage_safe(
    faction: Faction,
    target_pos: Vec2,
    units: &[UnitSnap],
    territory: &TerritoryState,
    cfg: &GameConfig,
) -> bool {
    let enemy = faction.enemy();
    // 1. Avoid any active (non-disabled) enemy combat unit (or armed APC) within firing + safety margin
    for u in units {
        if u.faction == enemy
            && (u.kind.is_combat() || u.kind == DroneKind::Apc)
            && u.health_tier != DamageTier::Heavy
            && !u.is_carried
        {
            let weapon_range = match u.kind {
                DroneKind::LightCombat | DroneKind::Commander => cfg.weapons.light_gun.range,
                DroneKind::HeavyCombat | DroneKind::Ifv | DroneKind::Apc => {
                    cfg.weapons.light_cannon.range
                }
                DroneKind::Artillery => cfg.weapons.heavy_cannon.range,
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
                | DroneKind::Surveillance => 0.0,
            };
            let danger_r = (weapon_range + 100.0).max(320.0);
            if target_pos.distance(u.pos) <= danger_r {
                return false;
            }
        }
    }
    // 2. Avoid enemy-controlled territory and the enemy Hub perimeter
    if territory.owner_at(target_pos) == Some(enemy) {
        return false;
    }
    if let Some(ehub) = territory.front(enemy).hub_pos
        && target_pos.distance(ehub) <= cfg.territory.hub_initial_radius + 140.0
    {
        return false;
    }
    // 3. Avoid positions close to the enemy's frontline border
    let enemy_borders = match enemy {
        Faction::Blue => &territory.blue_border_segments,
        Faction::Red => &territory.red_border_segments,
    };
    let frontline_margin = 180.0;
    for &(a, b) in enemy_borders {
        let mid = (a + b) * 0.5;
        if target_pos.distance(mid) <= frontline_margin {
            return false;
        }
    }
    true
}

/// Dispatches a `DroneKind::Hauler` support drone in priority order:
/// 1. Rescue disabled friendly drones (not marked for decommission) to a `RepairStation`.
/// 2. Haul immobile (disabled or offline) friendly drones marked for decommission to a `RecyclingPlant`.
/// 3. Salvage disabled enemy drones in safe areas (away from active enemy combat / frontline) to a `RecyclingPlant`.
#[allow(clippy::too_many_arguments)]
pub fn pick_hauler_job(
    faction: Faction,
    pos: Vec2,
    bldgs: &[BuildingSnap],
    units: &[UnitSnap],
    territory: &TerritoryState,
    fog: &FogOfWar,
    cfg: &GameConfig,
    claimed: &mut HashSet<Entity>,
) -> Option<WorkerBehavior> {
    let has_repair_station = bldgs
        .iter()
        .any(|b| b.faction == faction && !b.has_demo && b.kind == BuildingKind::RepairStation);
    let has_recycling_plant = bldgs
        .iter()
        .any(|b| b.faction == faction && !b.has_demo && b.kind == BuildingKind::RecyclingPlant);
    let bay_capture_r = cfg.map.build_grid_size.max(8.0) * 1.15;
    let in_decomm_bay = |upos: Vec2| -> bool {
        bldgs.iter().any(|b| {
            b.faction == faction
                && !b.has_demo
                && b.kind == BuildingKind::RecyclingPlant
                && upos.distance(BuildingKind::recycling_decommission_bay(b.pos, cfg).0)
                    <= bay_capture_r
        })
    };

    // Priority 1: Rescue disabled friendly drones (not marked for decommissioning) to RepairStation
    if has_repair_station {
        let target = units
            .iter()
            .filter(|u| {
                let at_repair_station = bldgs.iter().any(|b| {
                    b.faction == faction
                        && !b.has_demo
                        && b.kind == BuildingKind::RepairStation
                        && u.pos.distance(b.pos) <= b.service_radius
                });
                u.faction == faction
                    && !u.marked_for_decommission
                    && u.kind.size_class() <= SizeClass::Medium
                    && u.health_tier == DamageTier::Heavy
                    && !u.is_carried
                    && !u.is_airborne
                    && !at_repair_station
                    && !claimed.contains(&u.entity)
                    && !is_in_enemy_territory(faction, u.pos, territory)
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
    }

    // Priority 2: Haul immobile (disabled or out-of-power/fuel) friendly drones marked for decommission
    if has_recycling_plant {
        let decomm_target = units
            .iter()
            .filter(|u| {
                u.faction == faction
                    && u.marked_for_decommission
                    && u.kind != DroneKind::Hub
                    && (u.health_tier == DamageTier::Heavy || u.is_offline)
                    && !u.is_carried
                    && !u.is_airborne
                    && !in_decomm_bay(u.pos)
                    && !claimed.contains(&u.entity)
                    && !is_in_enemy_territory(faction, u.pos, territory)
            })
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));

        if let Some(u) = decomm_target {
            claimed.insert(u.entity);
            return Some(WorkerBehavior::FetchingDisabledUnit(u.entity));
        }

        // Priority 3 (lowest): Salvage disabled enemy drones in safe areas away from the frontline
        let enemy_target = units
            .iter()
            .filter(|u| {
                u.faction != faction
                    && u.kind != DroneKind::Hub
                    && u.health_tier == DamageTier::Heavy
                    && !u.is_carried
                    && !u.is_airborne
                    && !in_decomm_bay(u.pos)
                    && !claimed.contains(&u.entity)
                    && fog.is_revealed(faction, u.pos)
                    && is_enemy_salvage_safe(faction, u.pos, units, territory, cfg)
            })
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)));

        if let Some(u) = enemy_target {
            claimed.insert(u.entity);
            return Some(WorkerBehavior::FetchingDisabledUnit(u.entity));
        }
    }
    None
}

/// Dispatches a `DroneKind::Tanker` support drone to:
/// 1. Refuel low-fuel/stranded Diesel Support & Combat units in the field (from its large cargo tank),
/// 2. Haul `SulfuricAcid` / `Diesel` to Factories, `CrudeOil` to Oil Refineries, and fluids between
///    `StorageTank`s (strictly one fluid type at a time in its cargo tank).
#[allow(clippy::too_many_arguments)]
pub fn pick_tanker_job(
    w_entity: Entity,
    faction: Faction,
    pos: Vec2,
    fuel: &Fuel,
    fluid_inv: &FluidStorage,
    bldgs: &[BuildingSnap],
    units: &[UnitSnap],
    territory: &TerritoryState,
    claims: &mut ClaimSets,
    cfg: &GameConfig,
) -> Option<WorkerBehavior> {
    let pick_field_refuel_target = |max_frac: f32, claimed: &HashSet<Entity>| -> Option<Entity> {
        units
            .iter()
            .filter(|u| {
                u.entity != w_entity
                    && u.faction == faction
                    && u.kind.uses_diesel()
                    && !u.is_carried
                    && !u.marked_for_decommission
                    && !u.over_cap_disabled
                    && u.power_frac < max_frac
                    && !claimed.contains(&u.entity)
                    && !is_in_enemy_territory(faction, u.pos, territory)
            })
            .min_by(|a, b| {
                let prio = |u: &UnitSnap| -> u8 {
                    if u.power_frac <= 0.01 {
                        0
                    } else if u.kind.is_combat() {
                        1
                    } else {
                        2
                    }
                };
                prio(a)
                    .cmp(&prio(b))
                    .then_with(|| a.power_frac.total_cmp(&b.power_frac))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            })
            .map(|u| u.entity)
    };

    // Helper: best building destination for an already-loaded fluid cargo
    let find_fluid_dest = |fl: FluidKind, exclude: Option<Entity>| -> Option<Entity> {
        if !fl.is_tanker_fluid() {
            return None;
        }
        match fl {
            FluidKind::SulfuricAcid => {
                // 1. Factory actively producing Battery Packs (highest priority)
                if let Some(fac) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && !b.has_demo
                            && exclude != Some(b.entity)
                            && b.kind == BuildingKind::Factory
                            && b.needs_sulfuric_acid > 0.0
                            && b.fluid_free_space_for(fl) >= 0.5
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.fluid_amount_of(fl).total_cmp(&b.fluid_amount_of(fl)))
                            .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                    })
                {
                    return Some(fac.entity);
                }
                // 1b. ChemicalPlant needing Sulfuric Acid (Ammonia or Single-Base Gunpowder)
                if let Some(cp) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && !b.has_demo
                            && exclude != Some(b.entity)
                            && b.kind == BuildingKind::ChemicalPlant
                            && b.fluid_free_space_for(fl) >= 0.5
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| {
                                a.chem_fluid_in[fl.index()].total_cmp(&b.chem_fluid_in[fl.index()])
                            })
                            .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                    })
                {
                    return Some(cp.entity);
                }
            }
            FluidKind::Brine | FluidKind::Ammonia | FluidKind::NitricAcid => {
                if let Some(cp) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && !b.has_demo
                            && exclude != Some(b.entity)
                            && b.kind == BuildingKind::ChemicalPlant
                            && b.fluid_free_space_for(fl) >= 0.5
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| {
                                a.chem_fluid_in[fl.index()].total_cmp(&b.chem_fluid_in[fl.index()])
                            })
                            .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                    })
                {
                    return Some(cp.entity);
                }
            }
            FluidKind::Diesel => {
                // 1. Factory constructing Diesel-powered Support or Combat drones
                if let Some(fac) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && !b.has_demo
                            && exclude != Some(b.entity)
                            && b.kind == BuildingKind::Factory
                            && b.needs_diesel > 0.0
                            && b.fluid_free_space_for(fl) >= 0.5
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| a.fluid_amount_of(fl).total_cmp(&b.fluid_amount_of(fl)))
                            .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                    })
                {
                    return Some(fac.entity);
                }
            }
            FluidKind::CrudeOil => {
                // 1. Oil Refinery needing Crude Oil
                if let Some(rf) = bldgs
                    .iter()
                    .filter(|b| {
                        b.faction == faction
                            && !b.has_demo
                            && exclude != Some(b.entity)
                            && b.kind == BuildingKind::OilRefinery
                            && b.fluid_free_space_for(fl) >= 0.5
                    })
                    .min_by(|a, b| {
                        (a.is_paused as u8)
                            .cmp(&(b.is_paused as u8))
                            .then_with(|| {
                                (a.refinery_crude_piped as u8).cmp(&(b.refinery_crude_piped as u8))
                            })
                            .then_with(|| a.refinery_crude_in.total_cmp(&b.refinery_crude_in))
                            .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                    })
                {
                    return Some(rf.entity);
                }
            }
            FluidKind::Water => {}
        }

        // 2. Receiving StorageTank explicitly filtered to `fl` and not producer-fed
        if let Some(tk) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && exclude != Some(b.entity)
                    && b.kind == BuildingKind::StorageTank
                    && b.fluid_filter == Some(fl)
                    && !b.fluid_producer_fed
                    && b.fluid_free_space_for(fl) >= 0.5
            })
            .min_by(|a, b| {
                a.fluid_amount_of(fl)
                    .total_cmp(&b.fluid_amount_of(fl))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            })
        {
            return Some(tk.entity);
        }

        // 3. Fallback: any non-producer-fed StorageTank accepting `fl` (e.g. if tanker has leftover cargo)
        bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && exclude != Some(b.entity)
                    && b.kind == BuildingKind::StorageTank
                    && !b.fluid_producer_fed
                    && b.fluid_free_space_for(fl) >= 0.5
            })
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            .map(|b| b.entity)
    };

    // 0. If already carrying fluid in cargo tank:
    //    - If carrying Diesel and a Support/Combat unit needs field refueling, service it first!
    //    - Otherwise deliver carried fluid to a Factory / OilRefinery / StorageTank.
    if !fluid_inv.is_empty()
        && let Some(carried) = fluid_inv.fluid
    {
        if carried == FluidKind::Diesel
            && fuel.fraction() > cfg.power.support_return_reserve_fraction
            && let Some(tgt) = pick_field_refuel_target(0.75, &claims.refuel)
        {
            claims.refuel.insert(tgt);
            return Some(WorkerBehavior::RefuelingUnit(tgt));
        }
        if let Some(dest) = find_fluid_dest(carried, None) {
            return Some(WorkerBehavior::TankerDeliver {
                dest,
                fluid: carried,
            });
        }
        return None;
    }

    let cap = fluid_inv.free_space();
    if cap < 1.0 {
        return None;
    }

    let allows = |fl: FluidKind| -> bool { fl.is_tanker_fluid() && fluid_inv.accepts(fl) };

    // Helper: pick best friendly StorageTank holding at least `1.0` of `fl`
    let pick_tank_source = |fl: FluidKind,
                            exclude_net: usize,
                            exclude_ent: Option<Entity>,
                            prefer_producer_fed: bool|
     -> Option<&BuildingSnap> {
        bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && exclude_ent != Some(b.entity)
                    && b.kind == BuildingKind::StorageTank
                    && b.fluid_amount_of(fl) >= 1.0
                    && (exclude_net == 0 || b.fluid_network_id != exclude_net)
                    && (!prefer_producer_fed || b.fluid_producer_fed || b.fluid_filter != Some(fl))
            })
            .min_by(|a, b| {
                if prefer_producer_fed {
                    let a_pf = (!a.fluid_producer_fed) as u8;
                    let b_pf = (!b.fluid_producer_fed) as u8;
                    a_pf.cmp(&b_pf)
                        .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
                } else {
                    pos.distance(a.pos).total_cmp(&pos.distance(b.pos))
                }
            })
    };

    // 1. Field Refueling: load Diesel from a StorageTank to refuel low-fuel/stranded Support & Combat units
    if allows(FluidKind::Diesel)
        && fuel.fraction() > cfg.power.support_return_reserve_fraction
        && let Some(tgt) = pick_field_refuel_target(0.55, &claims.refuel)
        && let Some(src) = pick_tank_source(FluidKind::Diesel, 0, None, false)
    {
        claims.refuel.insert(tgt);
        return Some(WorkerBehavior::TankerLoadFieldDiesel {
            source: src.entity,
            target: tgt,
        });
    }

    // 2. Deliver Sulfuric Acid from Storage Tank -> Factory producing Battery Packs
    if allows(FluidKind::SulfuricAcid) {
        let fl = FluidKind::SulfuricAcid;
        if let Some(fac) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && b.kind == BuildingKind::Factory
                    && b.needs_sulfuric_acid > 0.0
                    && b.fluid_free_space_for(fl) >= 1.0
            })
            .min_by(|a, b| {
                (a.is_paused as u8)
                    .cmp(&(b.is_paused as u8))
                    .then_with(|| a.fluid_amount_of(fl).total_cmp(&b.fluid_amount_of(fl)))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            })
            && let Some(src) = pick_tank_source(fl, 0, Some(fac.entity), false)
        {
            let amt = cap
                .min(src.fluid_amount_of(fl))
                .min(fac.fluid_free_space_for(fl));
            if amt >= 0.5 {
                return Some(WorkerBehavior::TankerPickup {
                    source: src.entity,
                    dest: fac.entity,
                    fluid: fl,
                    amount: amt,
                });
            }
        }
    }

    // 3. Deliver Diesel from Storage Tank -> Factory constructing Support or Combat drones
    if allows(FluidKind::Diesel) {
        let fl = FluidKind::Diesel;
        if let Some(fac) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && b.kind == BuildingKind::Factory
                    && b.needs_diesel > 0.0
                    && b.fluid_free_space_for(fl) >= 1.0
            })
            .min_by(|a, b| {
                (a.is_paused as u8)
                    .cmp(&(b.is_paused as u8))
                    .then_with(|| a.fluid_amount_of(fl).total_cmp(&b.fluid_amount_of(fl)))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            })
            && let Some(src) = pick_tank_source(fl, 0, Some(fac.entity), false)
        {
            let amt = cap
                .min(src.fluid_amount_of(fl))
                .min(fac.fluid_free_space_for(fl));
            if amt >= 0.5 {
                return Some(WorkerBehavior::TankerPickup {
                    source: src.entity,
                    dest: fac.entity,
                    fluid: fl,
                    amount: amt,
                });
            }
        }
    }

    // 3b. Deliver Brine / SulfuricAcid / Ammonia / NitricAcid from Storage Tank -> ChemicalPlant needing it
    for fl in [
        FluidKind::Brine,
        FluidKind::SulfuricAcid,
        FluidKind::Ammonia,
        FluidKind::NitricAcid,
    ] {
        if !allows(fl) {
            continue;
        }
        if let Some(cp) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && b.kind == BuildingKind::ChemicalPlant
                    && b.fluid_free_space_for(fl) >= 4.0
                    && (!b.chem_fluid_piped[fl.index()]
                        || b.chem_fluid_in[fl.index()] < b.chem_fluid_in_cap * 0.5)
            })
            .min_by(|a, b| {
                (a.is_paused as u8)
                    .cmp(&(b.is_paused as u8))
                    .then_with(|| {
                        (a.chem_fluid_piped[fl.index()] as u8)
                            .cmp(&(b.chem_fluid_piped[fl.index()] as u8))
                    })
                    .then_with(|| {
                        a.chem_fluid_in[fl.index()].total_cmp(&b.chem_fluid_in[fl.index()])
                    })
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            })
            && let Some(src) =
                pick_tank_source(fl, cp.chem_fluid_nets[fl.index()], Some(cp.entity), false)
        {
            let amt = cap
                .min(src.fluid_amount_of(fl))
                .min(cp.fluid_free_space_for(fl));
            if amt >= 0.5 {
                return Some(WorkerBehavior::TankerPickup {
                    source: src.entity,
                    dest: cp.entity,
                    fluid: fl,
                    amount: amt,
                });
            }
        }
    }

    // 4. Deliver Crude Oil from Storage Tank -> Oil Refinery needing Crude Oil
    if allows(FluidKind::CrudeOil) {
        let fl = FluidKind::CrudeOil;
        if let Some(rf) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && b.kind == BuildingKind::OilRefinery
                    && b.fluid_free_space_for(fl) >= 5.0
                    && (!b.refinery_crude_piped || b.refinery_crude_in < b.refinery_crude_cap * 0.5)
            })
            .min_by(|a, b| {
                (a.is_paused as u8)
                    .cmp(&(b.is_paused as u8))
                    .then_with(|| {
                        (a.refinery_crude_piped as u8).cmp(&(b.refinery_crude_piped as u8))
                    })
                    .then_with(|| a.refinery_crude_in.total_cmp(&b.refinery_crude_in))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            })
            && let Some(src) =
                pick_tank_source(fl, rf.refinery_crude_network_id, Some(rf.entity), false)
        {
            let amt = cap
                .min(src.fluid_amount_of(fl))
                .min(rf.fluid_free_space_for(fl));
            if amt >= 0.5 {
                return Some(WorkerBehavior::TankerPickup {
                    source: src.entity,
                    dest: rf.entity,
                    fluid: fl,
                    amount: amt,
                });
            }
        }
    }

    // 5. Tank-to-Tank transfer: haul CrudeOil, Diesel, or SulfuricAcid from a supply StorageTank
    //    to a filtered, non-producer-fed receiving StorageTank!
    for &fl in &FluidKind::TANKER_FLUIDS {
        if !allows(fl) {
            continue;
        }
        if let Some(dst) = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && b.kind == BuildingKind::StorageTank
                    && b.fluid_filter == Some(fl)
                    && !b.fluid_producer_fed
                    && b.fluid_free_space_for(fl) >= 5.0
            })
            .min_by(|a, b| {
                a.fluid_amount_of(fl)
                    .total_cmp(&b.fluid_amount_of(fl))
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            })
            && let Some(src) = pick_tank_source(fl, dst.fluid_network_id, Some(dst.entity), true)
        {
            let amt = cap
                .min(src.fluid_amount_of(fl))
                .min(dst.fluid_free_space_for(fl));
            if amt >= 0.5 {
                return Some(WorkerBehavior::TankerPickup {
                    source: src.entity,
                    dest: dst.entity,
                    fluid: fl,
                    amount: amt,
                });
            }
        }
    }

    None
}

/// Dispatches a `DroneKind::Apc` support drone on the support job queue:
/// 0. If already carrying embarked LCDs, immediately resume delivering them to their BG's sector.
/// 1. Pick the Battle Group with the most uncovered `awaiting_apc_pickup` LCDs (one BG per trip;
///    LCDs from multiple squads of that BG may share the same APC).
/// 2. When idle and low on defensive `LightShell` ammo, refill from a friendly depot/cache/Hub.
#[allow(clippy::too_many_arguments)]
pub fn pick_apc_job(
    faction: Faction,
    pos: Vec2,
    carrier: Option<&TroopCarrier>,
    embarked_len: usize,
    mounted_weapon: Option<&MountedWeapon>,
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    units: &[UnitSnap],
    territory: &TerritoryState,
    claims: &mut ClaimSets,
    cfg: &GameConfig,
) -> Option<WorkerBehavior> {
    // Priority 0: Never leave embarked troops sitting idle — deliver them right away.
    if embarked_len > 0 {
        let bg_id = carrier.and_then(|tc| tc.ferry_bg).unwrap_or(0);
        return Some(WorkerBehavior::ApcDelivering { bg_id });
    }

    let capacity = carrier
        .map(|tc| tc.capacity)
        .unwrap_or(cfg.drones.apc.troop_capacity.max(1));

    // Priority 1: Batch-pickup waiting LCDs grouped strictly by a single Battle Group.
    let mut waiting_by_bg: std::collections::HashMap<u32, (usize, Vec2)> =
        std::collections::HashMap::new();
    for u in units {
        if u.faction == faction
            && u.kind == DroneKind::LightCombat
            && u.awaiting_apc_pickup
            && u.ready_to_deploy
            && !u.is_carried
            && !u.marked_for_decommission
            && !u.over_cap_disabled
            && u.health_tier != DamageTier::Heavy
            && !is_in_enemy_territory(faction, u.pos, territory)
            && let Some(bg_id) = u.battle_group
        {
            let entry = waiting_by_bg.entry(bg_id).or_insert((0, Vec2::ZERO));
            entry.0 += 1;
            entry.1 += u.pos;
        }
    }

    let best_bg = waiting_by_bg
        .into_iter()
        .filter_map(|(bg_id, (count, sum_pos))| {
            let covered = claims
                .apc_loading_capacity
                .get(&(faction, bg_id))
                .copied()
                .unwrap_or(0);
            let uncovered = count.saturating_sub(covered);
            if uncovered == 0 {
                None
            } else {
                let centroid = sum_pos / count as f32;
                Some((bg_id, uncovered, centroid))
            }
        })
        .max_by(|a, b| {
            a.1.cmp(&b.1)
                .then_with(|| pos.distance(b.2).total_cmp(&pos.distance(a.2)))
                .then_with(|| b.0.cmp(&a.0))
        });

    if let Some((bg_id, _, pickup_pos)) = best_bg {
        *claims
            .apc_loading_capacity
            .entry((faction, bg_id))
            .or_insert(0) += capacity;
        return Some(WorkerBehavior::ApcLoading { bg_id, pickup_pos });
    }

    // Priority 2: Refill defensive Light Shell ammo when idle and below 50%.
    if let Some(mw) = mounted_weapon
        && mw.ammo_fraction() < 0.50
    {
        let ak = mw.ammo_kind;
        let depot = bldgs
            .iter()
            .filter(|b| {
                b.faction == faction
                    && !b.has_demo
                    && matches!(b.kind, BuildingKind::AmmoDepot | BuildingKind::SupplyCache)
                    && b.amount(ak) >= 1.0
            })
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            .map(|b| b.entity);
        if let Some(src) = depot {
            return Some(WorkerBehavior::ApcRefillAmmo(src));
        }
        if let Some(h) = hubs
            .iter()
            .filter(|h| h.faction == faction && h.amount(ak) >= 1.0)
            .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
        {
            return Some(WorkerBehavior::ApcRefillAmmo(h.entity));
        }
    }

    None
}
