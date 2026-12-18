use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

use crate::battle_groups::BattleGroupMember;
use crate::config::{DroneStats, GameConfig};
use crate::logistics::dispatch::is_enemy_salvage_safe;
use crate::logistics::lines::{TransportLineSnap, move_along_line};
use crate::logistics::snapshot::{DeferredEffect, WorldSnapshot};
use crate::map::spawn_resource_pile;
use crate::nav::{NavGrid, NavPath, steer_with_nav_filtered};
use crate::territory::TerritoryState;
use crate::types::*;

pub type OreQuery<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static Transform, &'static mut OreDeposit),
    (Without<Drone>, Without<ScrapHeap>, Without<ForestTile>),
>;
pub type ScrapQuery<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static Transform, &'static mut ScrapHeap),
    (Without<Drone>, Without<OreDeposit>, Without<ForestTile>),
>;
pub type ForestQuery<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static Transform, &'static mut ForestTile),
    (Without<Drone>, Without<OreDeposit>, Without<ScrapHeap>),
>;
pub type PileQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Transform,
        &'static BodyRadius,
        &'static mut ResourcePile,
    ),
    (
        Without<Drone>,
        Without<Building>,
        Without<ConstructionSite>,
        Without<OreDeposit>,
        Without<ScrapHeap>,
        Without<ForestTile>,
    ),
>;
pub type SiteQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Transform,
        &'static BodyRadius,
        &'static mut ConstructionSite,
        Option<&'static BodyHalfExtents>,
        Option<&'static TransportLineTile>,
        Option<&'static WaterPumpState>,
    ),
    Without<Drone>,
>;
pub type BuildingQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static BodyRadius,
        &'static mut Health,
        &'static PowerStatus,
        &'static mut Inventory,
        Option<&'static mut DemolitionOrder>,
        Option<&'static mut ParkingStationState>,
        Option<&'static ProductionPaused>,
        Option<&'static FactoryState>,
        Option<&'static TransportLineTile>,
        (
            Option<&'static mut FluidStorage>,
            Option<&'static StorageTankState>,
            Option<&'static mut OilRefineryState>,
            Option<&'static mut ChemicalPlantState>,
            Option<&'static RecyclingPlantState>,
            Option<&'static DroneCenterState>,
        ),
    ),
    Without<Drone>,
>;
pub type HubQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Transform,
        &'static HubState,
        &'static ProductionPaused,
        &'static mut Inventory,
    ),
    (
        With<Drone>,
        Without<Building>,
        Without<WorkerTask>,
        Without<CombatUnit>,
        Without<AerialFlight>,
    ),
>;
pub type CombatQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static mut Transform,
        &'static mut Health,
        (Option<&'static mut Power>, Option<&'static mut Fuel>),
        &'static mut CombatUnit,
        &'static MovementFlag,
        Option<&'static CarriedBy>,
        (
            Has<MarkedForDecommission>,
            Has<OverCapDisabled>,
            Option<&'static BattleGroupMember>,
            Has<EmbarkedIn>,
        ),
    ),
    (
        Without<Building>,
        Without<WorkerTask>,
        Without<AerialFlight>,
    ),
>;
pub type WorkerQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static mut Transform,
        &'static mut Health,
        (Option<&'static mut Power>, Option<&'static mut Fuel>),
        &'static mut Inventory,
        &'static mut WorkerTask,
        &'static mut MovementFlag,
        &'static mut NavPath,
        Option<&'static CarriedBy>,
        (
            Option<&'static TransportAssignment>,
            Option<&'static MinerAssignment>,
            Option<&'static RecyclingAssignment>,
            Option<&'static WorkerFocus>,
            Option<&'static mut FluidStorage>,
            Option<&'static mut TroopCarrier>,
            Option<&'static mut MountedWeapon>,
            Option<&'static EmbarkedTroops>,
            Option<&'static mut UnitKinematics>,
        ),
        (
            Has<RailSnapped>,
            Has<MarkedForDecommission>,
            Has<OverCapDisabled>,
            Has<UnlimitedSupplies>,
            Has<UnlimitedPower>,
        ),
    ),
    (
        Without<Building>,
        Without<CombatUnit>,
        Without<AerialFlight>,
    ),
>;
pub type AerialLogisticsQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static mut Transform,
        &'static mut Health,
        Option<&'static mut Power>,
        &'static AerialFlight,
        &'static MovementFlag,
        Option<&'static CarriedBy>,
        (Has<MarkedForDecommission>, Has<OverCapDisabled>),
    ),
    (
        With<Drone>,
        Without<Building>,
        Without<WorkerTask>,
        Without<CombatUnit>,
        Without<HubState>,
    ),
>;

/// Shared per-worker mutable execution context.
pub struct WorkerExecCtx<'a> {
    pub entity: Entity,
    pub faction: Faction,
    pub kind: DroneKind,
    pub stats: &'a DroneStats,
    pub speed: f32,
    pub dt: f32,
    pub xfer_budget: f32,
    pub cfg: &'a GameConfig,
    pub nav: &'a NavGrid,
    pub territory: &'a TerritoryState,
    pub snap: &'a WorldSnapshot,
    pub assigned_line: Option<&'a TransportLineSnap>,
    pub assigned_recycling: Option<Entity>,
}

/// Returns `true` if `pos` is inside territory currently known by `faction` to be enemy-controlled.
#[inline]
pub fn is_in_enemy_territory(faction: Faction, pos: Vec2, territory: &TerritoryState) -> bool {
    territory.known_owner_at(faction, pos) == Some(faction.enemy())
}

/// Returns `true` if `pos` or a cardinal sample at distance `pad` lies inside known enemy territory.
#[inline]
fn is_near_enemy_territory(
    faction: Faction,
    pos: Vec2,
    pad: f32,
    territory: &TerritoryState,
) -> bool {
    is_in_enemy_territory(faction, pos, territory)
        || is_in_enemy_territory(faction, pos + Vec2::new(pad, 0.0), territory)
        || is_in_enemy_territory(faction, pos + Vec2::new(-pad, 0.0), territory)
        || is_in_enemy_territory(faction, pos + Vec2::new(0.0, pad), territory)
        || is_in_enemy_territory(faction, pos + Vec2::new(0.0, -pad), territory)
}

#[allow(clippy::too_many_arguments)]
pub fn move_toward(
    faction: Faction,
    territory: &TerritoryState,
    nav: &NavGrid,
    nav_path: &mut NavPath,
    pos: Vec2,
    target: Vec2,
    speed: f32,
    dt: f32,
    cfg: &GameConfig,
    margin: f32,
) -> Vec2 {
    let enemy_ver = match faction {
        Faction::Blue => territory.blue_enemy_known_version,
        Faction::Red => territory.red_enemy_known_version,
    };
    let constraint_hash =
        0x574F_524B_0000_0000_u64 ^ ((enemy_ver << 1) | u64::from(faction == Faction::Red));
    let escape_anchor = if !is_in_enemy_territory(faction, target, territory) {
        target
    } else {
        territory.front(faction).hub_pos.unwrap_or(target)
    };
    let pad = (margin + 10.0).max(20.0);
    let target_relax_sq = (pad + 28.0) * (pad + 28.0);
    let is_forbidden = |p: Vec2| {
        is_in_enemy_territory(faction, p, territory)
            || (p.distance_squared(target) > target_relax_sq
                && is_near_enemy_territory(faction, p, pad, territory))
    };
    let allow_retreat = |cur: Vec2, next: Vec2| {
        let cur_forb = is_forbidden(cur);
        cur_forb && next.distance_squared(escape_anchor) < cur.distance_squared(escape_anchor)
    };
    steer_with_nav_filtered(
        nav,
        nav_path,
        pos,
        target,
        speed,
        dt,
        cfg,
        margin,
        constraint_hash,
        &is_forbidden,
        &allow_retreat,
    )
    .0
}

pub(crate) fn in_source_reach(
    pos: Vec2,
    spos: Vec2,
    shalf: Vec2,
    is_box: bool,
    body_radius: f32,
) -> bool {
    if is_box {
        box_signed_distance(pos, spos, shalf) <= body_radius + 18.0
    } else {
        pos.distance(spos) <= shalf.x + body_radius + 16.0
    }
}

pub(crate) fn take_from_source(
    entity: Entity,
    kind: ResourceKind,
    amount: f32,
    bldgs_q: &mut BuildingQuery,
    hubs_q: &mut HubQuery,
) -> f32 {
    if let Ok((_, _, _, _, _, _, _, mut inv, _, _, _, _, _, _)) = bldgs_q.get_mut(entity) {
        return inv.take(kind, amount);
    }
    if let Ok((_, _, _, _, _, mut inv)) = hubs_q.get_mut(entity) {
        return inv.take(kind, amount);
    }
    0.0
}

pub(crate) fn take_from_source_or_pile(
    entity: Entity,
    kind: ResourceKind,
    amount: f32,
    bldgs_q: &mut BuildingQuery,
    hubs_q: &mut HubQuery,
    piles_q: &mut PileQuery,
) -> f32 {
    let taken = take_from_source(entity, kind, amount, bldgs_q, hubs_q);
    if taken > 0.0 {
        return taken;
    }
    if let Ok((_, _, _, mut pile)) = piles_q.get_mut(entity)
        && pile.amount_of(kind) > 0.0
        && amount > 0.0
    {
        return pile.take(kind, amount);
    }
    0.0
}

/// Executes one active `WorkerBehavior` step for a single worker drone.
#[allow(clippy::too_many_arguments)]
pub fn execute_worker_behavior(
    ctx: &WorkerExecCtx,
    pos: &mut Vec2,
    health: &Health,
    power: Option<&mut Power>,
    fuel: Option<&mut Fuel>,
    inv: &mut Inventory,
    fluid_inv: Option<&mut FluidStorage>,
    carrier: Option<&mut TroopCarrier>,
    mounted_weapon: Option<&mut MountedWeapon>,
    embarked: Option<&EmbarkedTroops>,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    ore_q: &mut OreQuery,
    scrap_q: &mut ScrapQuery,
    forest_q: &mut ForestQuery,
    piles_q: &mut PileQuery,
    sites_q: &mut SiteQuery,
    bldgs_q: &mut BuildingQuery,
    hubs_q: &mut HubQuery,
    effects: &mut Vec<DeferredEffect>,
    picked_up_this_tick: &mut HashSet<Entity>,
) {
    match task.state.clone() {
        WorkerBehavior::FetchingMetalForBuild { source, site } => {
            if inv.free_space() <= 0.05
                || !ctx
                    .snap
                    .sites
                    .iter()
                    .any(|s| s.entity == site && !s.cancelled)
            {
                task.state = WorkerBehavior::Idle;
            } else if let Some((spos, shalf, is_box)) = ctx.snap.source_pos_and_shape(source) {
                if !in_source_reach(*pos, spos, shalf, is_box, ctx.stats.body_radius) {
                    *pos = move_toward(
                        ctx.faction,
                        ctx.territory,
                        ctx.nav,
                        nav_path,
                        *pos,
                        spos,
                        ctx.speed,
                        ctx.dt,
                        ctx.cfg,
                        ctx.stats.body_radius,
                    );
                    moved.moved = true;
                } else {
                    let (site_need_m, site_need_w) = sites_q
                        .get(site)
                        .map(|(_, _, _, _, s, _, _, _)| {
                            (
                                (s.metal_required
                                    - s.metal_delivered
                                    - inv.amount(ResourceKind::Metal))
                                .max(0.0),
                                (s.copper_wire_required
                                    - s.copper_wire_delivered
                                    - inv.amount(ResourceKind::CopperWire))
                                .max(0.0),
                            )
                        })
                        .unwrap_or((inv.free_space(), 0.0));
                    // If this site also needs Copper Wire, cap Metal pickup to what the site needs
                    // and co-load Copper Wire from the same Hub/Warehouse in a single trip!
                    let want_m = if site_need_w > 0.01 {
                        inv.free_space().min(site_need_m).min(ctx.xfer_budget)
                    } else {
                        inv.free_space().min(ctx.xfer_budget)
                    };
                    let taken_m = take_from_source_or_pile(
                        source,
                        ResourceKind::Metal,
                        want_m,
                        bldgs_q,
                        hubs_q,
                        piles_q,
                    );
                    inv.add_unfiltered(ResourceKind::Metal, taken_m);
                    let mut budget_left = (ctx.xfer_budget - taken_m).max(0.0);
                    let mut taken_w = 0.0_f32;
                    if site_need_w > 0.01
                        && (site_need_m - taken_m) <= 0.01
                        && inv.free_space() > 0.1
                        && budget_left > 0.01
                    {
                        let want_w = inv.free_space().min(site_need_w).min(budget_left);
                        taken_w = take_from_source_or_pile(
                            source,
                            ResourceKind::CopperWire,
                            want_w,
                            bldgs_q,
                            hubs_q,
                            piles_q,
                        );
                        inv.add_unfiltered(ResourceKind::CopperWire, taken_w);
                        budget_left = (budget_left - taken_w).max(0.0);
                    }
                    let _ = budget_left;
                    let metal_done = if site_need_w > 0.01 {
                        (site_need_m - taken_m) <= 0.01 || taken_m <= 0.001
                    } else {
                        inv.free_space() <= 0.1 || taken_m <= 0.001
                    };
                    let wire_done = site_need_w <= 0.01
                        || (site_need_w - taken_w) <= 0.01
                        || (metal_done && taken_w <= 0.001);
                    if inv.free_space() <= 0.1 || (metal_done && wire_done) {
                        if inv.amount(ResourceKind::Metal) > 0.1
                            || inv.amount(ResourceKind::CopperWire) > 0.1
                        {
                            task.state = WorkerBehavior::BuildingSite(site);
                        } else {
                            task.state = WorkerBehavior::Idle;
                        }
                    }
                }
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }
        WorkerBehavior::FetchingCopperWireForBuild { source, site } => {
            if inv.free_space() <= 0.1
                || !sites_q.get(site).is_ok_and(|(_, _, _, _, s, _, _, _)| {
                    !s.cancelled && s.copper_wire_delivered < s.copper_wire_required - 0.01
                })
            {
                task.state = WorkerBehavior::Idle;
            } else if let Some((spos, shalf, is_box)) = ctx.snap.source_pos_and_shape(source) {
                if !in_source_reach(*pos, spos, shalf, is_box, ctx.stats.body_radius) {
                    *pos = move_toward(
                        ctx.faction,
                        ctx.territory,
                        ctx.nav,
                        nav_path,
                        *pos,
                        spos,
                        ctx.speed,
                        ctx.dt,
                        ctx.cfg,
                        ctx.stats.body_radius,
                    );
                    moved.moved = true;
                } else {
                    let site_need = sites_q
                        .get(site)
                        .map(|(_, _, _, _, s, _, _, _)| {
                            (s.copper_wire_required
                                - s.copper_wire_delivered
                                - inv.amount(ResourceKind::CopperWire))
                            .max(0.0)
                        })
                        .unwrap_or(0.0);
                    let want = inv.free_space().min(site_need).min(ctx.xfer_budget);
                    let taken = take_from_source_or_pile(
                        source,
                        ResourceKind::CopperWire,
                        want,
                        bldgs_q,
                        hubs_q,
                        piles_q,
                    );
                    inv.add_unfiltered(ResourceKind::CopperWire, taken);
                    if inv.free_space() <= 0.1 || (site_need - taken) <= 0.01 || taken <= 0.001 {
                        if inv.amount(ResourceKind::CopperWire) > 0.1 {
                            task.state = WorkerBehavior::BuildingSite(site);
                        } else {
                            task.state = WorkerBehavior::Idle;
                        }
                    }
                }
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }
        WorkerBehavior::BuildingSite(site_e) => {
            if let Ok((_, _, stf, _sbr, mut site, shalf_opt, _, pump_opt)) = sites_q.get_mut(site_e)
            {
                if site.cancelled {
                    task.state = WorkerBehavior::Idle;
                    return;
                }
                let spos = stf.translation.truncate();
                let shalf = shalf_opt
                    .map(|h| h.0)
                    .unwrap_or_else(|| site.kind.half_extents(ctx.cfg));
                let approach_pos = pump_opt
                    .map(|p| crate::map::build_grid_to_world(p.land_cell.0, p.land_cell.1, ctx.cfg))
                    .unwrap_or(spos);
                if box_signed_distance(*pos, spos, shalf) > ctx.stats.body_radius + 18.0 {
                    *pos = move_toward(
                        ctx.faction,
                        ctx.territory,
                        ctx.nav,
                        nav_path,
                        *pos,
                        approach_pos,
                        ctx.speed,
                        ctx.dt,
                        ctx.cfg,
                        ctx.stats.body_radius,
                    );
                    moved.moved = true;
                } else {
                    let need_m = (site.metal_required - site.metal_delivered).max(0.0);
                    let need_w = (site.copper_wire_required - site.copper_wire_delivered).max(0.0);
                    if need_m > 0.01 || need_w > 0.01 {
                        let carry_m_before = inv.amount(ResourceKind::Metal);
                        let carry_w_before = inv.amount(ResourceKind::CopperWire);
                        if need_m > 0.01 && carry_m_before > 0.001 {
                            let give = inv.take(ResourceKind::Metal, need_m.min(ctx.xfer_budget));
                            site.metal_delivered += give;
                        }
                        if need_w > 0.01 && carry_w_before > 0.001 {
                            let give =
                                inv.take(ResourceKind::CopperWire, need_w.min(ctx.xfer_budget));
                            site.copper_wire_delivered += give;
                        }
                        let rem_m = (site.metal_required - site.metal_delivered).max(0.0);
                        let rem_w =
                            (site.copper_wire_required - site.copper_wire_delivered).max(0.0);
                        let (other_m_in, other_w_in) = ctx
                            .snap
                            .sites
                            .iter()
                            .find(|s| s.entity == site_e)
                            .map(|s| {
                                (
                                    (s.metal_incoming - carry_m_before).max(0.0),
                                    (s.copper_wire_incoming - carry_w_before).max(0.0),
                                )
                            })
                            .unwrap_or((0.0, 0.0));
                        let need_more_m =
                            rem_m > other_m_in + 0.01 && inv.amount(ResourceKind::Metal) <= 0.01;
                        let need_more_w = rem_w > other_w_in + 0.01
                            && inv.amount(ResourceKind::CopperWire) <= 0.01;
                        if need_more_m || need_more_w {
                            task.state = WorkerBehavior::Idle;
                        }
                    } else {
                        let work_mult = if ctx.stats.build_speed_mult > 0.0 {
                            ctx.stats.build_speed_mult
                        } else {
                            1.0
                        };
                        site.work_done += ctx.dt
                            * work_mult
                            * health.mobility_multiplier(&ctx.cfg.health).max(0.4);
                        if let Some(p) = power {
                            p.current = (p.current - ctx.stats.build_power_drain * ctx.dt).max(0.0);
                        }
                        if site.work_done >= site.work_required {
                            task.state = WorkerBehavior::Idle;
                        }
                    }
                }
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }
        WorkerBehavior::Demolishing(bldg_e) => {
            if let Ok((_, _, bldg, btf, _, bh, _, binv, Some(mut demo), _, _, _, _, _)) =
                bldgs_q.get_mut(bldg_e)
            {
                if bh.is_destroyed() || binv.total() > 0.05 {
                    task.state = WorkerBehavior::Idle;
                    return;
                }
                let bpos = btf.translation.truncate();
                let bhalf = bldg.kind.half_extents(ctx.cfg);
                if box_signed_distance(*pos, bpos, bhalf) > ctx.stats.body_radius + 18.0 {
                    *pos = move_toward(
                        ctx.faction,
                        ctx.territory,
                        ctx.nav,
                        nav_path,
                        *pos,
                        bpos,
                        ctx.speed,
                        ctx.dt,
                        ctx.cfg,
                        ctx.stats.body_radius,
                    );
                    moved.moved = true;
                } else {
                    let bstats = bldg.kind.stats(ctx.cfg);
                    let total_metal_refund =
                        bstats.metal_cost * ctx.cfg.health.demolition_refund_fraction;
                    let total_wire_refund =
                        bstats.copper_wire_cost * ctx.cfg.health.demolition_refund_fraction;
                    let total_refund = total_metal_refund + total_wire_refund;
                    let total_extracted = demo.refund_extracted + demo.copper_wire_refund_extracted;
                    if demo.progress >= demo.duration - 0.0001
                        && total_extracted >= total_refund - 0.01
                    {
                        task.state = WorkerBehavior::Idle;
                        return;
                    }
                    let rem_refund = (total_refund - total_extracted).max(0.0);
                    if rem_refund > 0.01 && inv.free_space() <= 0.05 {
                        // Inventory full: deposit salvaged materials at Warehouse/Hub before continuing.
                        task.state = WorkerBehavior::Idle;
                        return;
                    }
                    let work_mult = if ctx.stats.build_speed_mult > 0.0 {
                        ctx.stats.build_speed_mult
                    } else {
                        1.0
                    };
                    let eff_dt = ctx.dt * work_mult;
                    let rem_time = (demo.duration - demo.progress).max(0.0);
                    let step_dt = if rem_refund > 0.001 && demo.duration > 0.001 {
                        let rate = total_refund / demo.duration;
                        let max_dt_by_space = inv.free_space() / rate.max(0.001);
                        eff_dt.min(rem_time).min(max_dt_by_space)
                    } else {
                        eff_dt.min(rem_time)
                    };
                    demo.progress = (demo.progress + step_dt).min(demo.duration);
                    let frac = if demo.duration > 0.001 {
                        (demo.progress / demo.duration).clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    let want_m = (total_metal_refund * frac - demo.refund_extracted)
                        .max(0.0)
                        .min(inv.free_space());
                    if want_m > 0.0 {
                        let added = inv.add_unfiltered(ResourceKind::Metal, want_m);
                        demo.refund_extracted += added;
                    }
                    let want_w = (total_wire_refund * frac - demo.copper_wire_refund_extracted)
                        .max(0.0)
                        .min(inv.free_space());
                    if want_w > 0.0 {
                        let added = inv.add_unfiltered(ResourceKind::CopperWire, want_w);
                        demo.copper_wire_refund_extracted += added;
                    }
                    let new_extracted = demo.refund_extracted + demo.copper_wire_refund_extracted;
                    let finished = demo.progress >= demo.duration - 0.0001
                        && new_extracted >= total_refund - 0.01;
                    if finished {
                        effects.push(DeferredEffect::DespawnDemolished { building: bldg_e });
                        task.state = WorkerBehavior::Idle;
                    } else if (total_refund - new_extracted) > 0.01 && inv.free_space() <= 0.05 {
                        task.state = WorkerBehavior::Idle;
                    }
                }
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }
        WorkerBehavior::Mining(ore_e) => {
            if inv.free_space() <= 0.5 {
                task.state = WorkerBehavior::Idle;
            } else if let Ok((_, otf, mut ore)) = ore_q.get_mut(ore_e) {
                let opos = otf.translation.truncate();
                if ore.remaining <= 0.05 || is_in_enemy_territory(ctx.faction, opos, ctx.territory)
                {
                    task.state = WorkerBehavior::Idle;
                } else if pos.distance(opos)
                    > ctx.cfg.map.ore_deposit_radius + ctx.stats.body_radius + 12.0
                {
                    *pos = move_toward(
                        ctx.faction,
                        ctx.territory,
                        ctx.nav,
                        nav_path,
                        *pos,
                        opos,
                        ctx.speed,
                        ctx.dt,
                        ctx.cfg,
                        ctx.stats.body_radius,
                    );
                    moved.moved = true;
                } else {
                    let mined = (ctx.stats.mine_rate * ctx.dt)
                        .min(ore.remaining)
                        .min(inv.free_space());
                    ore.remaining -= mined;
                    inv.add_unfiltered(ResourceKind::Ore, mined);
                    if inv.free_space() <= 0.5 || ore.remaining <= 0.05 {
                        task.state = WorkerBehavior::Idle;
                    }
                }
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }
        WorkerBehavior::DepositingOre(dest_e) => {
            exec_raw_deposit(
                ctx,
                dest_e,
                ResourceKind::Ore,
                Some(BuildingKind::Smelter),
                pos,
                inv,
                task,
                moved,
                nav_path,
                bldgs_q,
            );
        }
        WorkerBehavior::HarvestingScrap(scrap_e) => {
            if inv.free_space() <= 0.5 {
                task.state = WorkerBehavior::Idle;
            } else if let Ok((_, stf, mut scrap)) = scrap_q.get_mut(scrap_e) {
                let spos = stf.translation.truncate();
                if scrap.remaining <= 0.05
                    || is_in_enemy_territory(ctx.faction, spos, ctx.territory)
                {
                    task.state = WorkerBehavior::Idle;
                } else if pos.distance(spos)
                    > ctx.cfg.map.scrap_heap_radius + ctx.stats.body_radius + 12.0
                {
                    *pos = move_toward(
                        ctx.faction,
                        ctx.territory,
                        ctx.nav,
                        nav_path,
                        *pos,
                        spos,
                        ctx.speed,
                        ctx.dt,
                        ctx.cfg,
                        ctx.stats.body_radius,
                    );
                    moved.moved = true;
                } else {
                    let harvested = (ctx.stats.scrap_rate * ctx.dt)
                        .min(scrap.remaining)
                        .min(inv.free_space());
                    scrap.remaining -= harvested;
                    inv.add_unfiltered(ResourceKind::Scrap, harvested);
                    if inv.free_space() <= 0.5 || scrap.remaining <= 0.05 {
                        task.state = WorkerBehavior::Idle;
                    }
                }
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }
        WorkerBehavior::DepositingScrap(dest_e) => {
            exec_raw_deposit(
                ctx,
                dest_e,
                ResourceKind::Scrap,
                Some(BuildingKind::RecyclingPlant),
                pos,
                inv,
                task,
                moved,
                nav_path,
                bldgs_q,
            );
        }
        WorkerBehavior::HarvestingWood(forest_e) => {
            if inv.free_space() <= 0.5 {
                task.state = WorkerBehavior::Idle;
            } else if let Ok((_, ftf, mut forest)) = forest_q.get_mut(forest_e) {
                let fpos = ftf.translation.truncate();
                if forest.remaining <= 0.05
                    || is_in_enemy_territory(ctx.faction, fpos, ctx.territory)
                {
                    task.state = WorkerBehavior::Idle;
                } else if pos.distance(fpos)
                    > ctx.cfg.map.forest_tile_radius + ctx.stats.body_radius + 12.0
                {
                    *pos = move_toward(
                        ctx.faction,
                        ctx.territory,
                        ctx.nav,
                        nav_path,
                        *pos,
                        fpos,
                        ctx.speed,
                        ctx.dt,
                        ctx.cfg,
                        ctx.stats.body_radius,
                    );
                    moved.moved = true;
                } else {
                    let rate = if ctx.stats.wood_rate > 0.0 {
                        ctx.stats.wood_rate
                    } else {
                        ctx.stats.scrap_rate
                    };
                    let harvested = (rate * ctx.dt).min(forest.remaining).min(inv.free_space());
                    forest.remaining -= harvested;
                    inv.add_unfiltered(ResourceKind::Wood, harvested);
                    if inv.free_space() <= 0.5 || forest.remaining <= 0.05 {
                        task.state = WorkerBehavior::Idle;
                    }
                }
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }
        WorkerBehavior::DepositingWood(dest_e) => {
            exec_raw_deposit(
                ctx,
                dest_e,
                ResourceKind::Wood,
                Some(BuildingKind::PowerPlant),
                pos,
                inv,
                task,
                moved,
                nav_path,
                bldgs_q,
            );
        }
        WorkerBehavior::TransportPickup {
            source,
            dest,
            resource,
            amount,
        } => {
            exec_transport_pickup(
                ctx, source, dest, resource, amount, pos, inv, task, moved, nav_path, sites_q,
                bldgs_q, hubs_q, piles_q,
            );
        }
        WorkerBehavior::TransportDeliver { dest, resource } => {
            exec_transport_deliver(
                ctx, dest, resource, pos, inv, task, moved, nav_path, sites_q, bldgs_q, hubs_q,
            );
        }
        WorkerBehavior::JettisoningCargo {
            cell,
            pos: target_pos,
            resource,
        } => {
            if !inv.is_marked_for_removal(resource) || inv.amount(resource) <= 0.05 {
                task.state = WorkerBehavior::Idle;
            } else {
                let reach = ctx.stats.body_radius + ctx.cfg.map.build_grid_size * 0.55;
                if pos.distance(target_pos) > reach {
                    *pos = move_toward(
                        ctx.faction,
                        ctx.territory,
                        ctx.nav,
                        nav_path,
                        *pos,
                        target_pos,
                        ctx.speed,
                        ctx.dt,
                        ctx.cfg,
                        ctx.stats.body_radius,
                    );
                    moved.moved = true;
                } else {
                    let amt = inv.amount(resource);
                    let dropped = inv.take(resource, amt);
                    if dropped > 0.05 {
                        effects.push(DeferredEffect::JettisonResource {
                            cell,
                            kind: resource,
                            amount: dropped,
                        });
                    }
                    task.state = WorkerBehavior::Idle;
                }
            }
        }
        WorkerBehavior::SortingScrap { plant, slot } => {
            if let Ok((
                _,
                _,
                bldg,
                btf,
                _,
                bhealth,
                _,
                mut binv,
                bdemo,
                _,
                bpaused,
                _,
                _,
                (_, _, _, _, rp_state, _),
            )) = bldgs_q.get_mut(plant)
            {
                let max_workers = ctx
                    .cfg
                    .buildings
                    .recycling_plant
                    .max_workers
                    .clamp(1, BuildingKind::RECYCLING_MAX_SLOTS);
                if bldg.kind != BuildingKind::RecyclingPlant
                    || bhealth.is_destroyed()
                    || bdemo.is_some()
                    || slot >= max_workers
                {
                    task.state = WorkerBehavior::Idle;
                    return;
                }
                let is_manual = ctx.assigned_recycling == Some(plant);
                let is_paused = bpaused.is_some_and(|p| p.0);
                let scrap = binv.amount(ResourceKind::Scrap);
                let out_tot = (binv.total() - scrap).max(0.0);
                let decomm_active = rp_state.is_some_and(|st| st.decommission_busy());
                let decomm_needed = decomm_active
                    || ctx
                        .snap
                        .bldgs
                        .iter()
                        .find(|b| b.entity == plant)
                        .is_some_and(|b| b.recycling_decommission_needed);
                let has_sort_work =
                    (scrap >= 1.0 || inv.amount(ResourceKind::Scrap) >= 1.0) && out_tot < 75.0;
                // Auto-assigned drones step off when the plant is paused or has neither Scrap to sort
                // nor a decommissioning job waiting/running. Manually assigned drones stay stationed.
                if !is_manual && (is_paused || (!has_sort_work && !decomm_needed)) {
                    task.state = WorkerBehavior::Idle;
                    return;
                }
                let slot_pos =
                    BuildingKind::recycling_work_slots(btf.translation.truncate(), ctx.cfg)[slot];
                if pos.distance(slot_pos) > 4.0 {
                    *pos = move_toward(
                        ctx.faction,
                        ctx.territory,
                        ctx.nav,
                        nav_path,
                        *pos,
                        slot_pos,
                        ctx.speed,
                        ctx.dt,
                        ctx.cfg,
                        ctx.stats.body_radius,
                    );
                    moved.moved = true;
                } else {
                    *pos = pos.lerp(slot_pos, (ctx.dt * 12.0).min(1.0));
                    // Feed any carried Scrap directly into the plant hopper as input space opens up
                    let carried_scrap = inv.amount(ResourceKind::Scrap);
                    if carried_scrap > 0.05 {
                        let space = binv.free_space_for(ResourceKind::Scrap);
                        let give = carried_scrap.min(space).min(ctx.xfer_budget);
                        if give > 0.001 {
                            let taken = inv.take(ResourceKind::Scrap, give);
                            binv.add_unfiltered(ResourceKind::Scrap, taken);
                        }
                    }
                    if !is_paused
                        && ((binv.amount(ResourceKind::Scrap) >= 1.0 && out_tot < 75.0)
                            || decomm_active)
                    {
                        let drain = ctx.cfg.buildings.recycling_plant.sort_power_drain;
                        if let Some(p) = power {
                            p.current = (p.current - drain * ctx.dt).max(0.0);
                        }
                    }
                }
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }
        WorkerBehavior::PickupFromDrone {
            source_drone,
            dest,
            resource,
            amount,
        } => {
            exec_pickup_from_drone(
                ctx,
                source_drone,
                dest,
                resource,
                amount,
                pos,
                inv,
                task,
                moved,
                nav_path,
                effects,
            );
        }
        WorkerBehavior::FetchingBatteryForWorker { source, target } => {
            exec_fetch_battery_for_worker(
                ctx, source, target, pos, inv, task, moved, nav_path, bldgs_q, hubs_q,
            );
        }
        WorkerBehavior::DeliveringBatteryToWorker(target_e) => {
            exec_deliver_battery_to_worker(ctx, target_e, pos, inv, task, moved, nav_path, effects);
        }
        WorkerBehavior::RefillingRepairMetal(src_e) => {
            if inv.free_space() <= 1.0 {
                task.state = WorkerBehavior::Idle;
            } else if let Some((spos, shalf, is_box)) = ctx.snap.source_pos_and_shape(src_e) {
                if !in_source_reach(*pos, spos, shalf, is_box, ctx.stats.body_radius) {
                    *pos = move_toward(
                        ctx.faction,
                        ctx.territory,
                        ctx.nav,
                        nav_path,
                        *pos,
                        spos,
                        ctx.speed,
                        ctx.dt,
                        ctx.cfg,
                        ctx.stats.body_radius,
                    );
                    moved.moved = true;
                } else {
                    let want = inv.free_space().min(ctx.xfer_budget);
                    let taken = take_from_source_or_pile(
                        src_e,
                        ResourceKind::Metal,
                        want,
                        bldgs_q,
                        hubs_q,
                        piles_q,
                    );
                    inv.add_unfiltered(ResourceKind::Metal, taken);
                    if inv.free_space() <= 0.5 || taken <= 0.001 {
                        task.state = WorkerBehavior::Idle;
                    }
                }
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }
        WorkerBehavior::RepairingTarget(target_e) => {
            exec_repair_target(
                ctx, target_e, pos, power, fuel, inv, task, moved, nav_path, effects,
            );
        }
        WorkerBehavior::RefillingSupply(src_e) => {
            exec_refill_supply(ctx, src_e, pos, inv, task, moved, nav_path, bldgs_q, hubs_q);
        }
        WorkerBehavior::ResupplyingUnit(target_e) => {
            exec_resupply_unit(ctx, target_e, pos, inv, task, moved, nav_path, effects);
        }
        WorkerBehavior::FetchingDisabledUnit(u_entity) => {
            exec_fetch_disabled(
                ctx,
                u_entity,
                pos,
                task,
                moved,
                nav_path,
                effects,
                picked_up_this_tick,
            );
        }
        WorkerBehavior::DeliveringDisabledUnit { unit, station } => {
            exec_deliver_disabled(ctx, unit, station, pos, task, moved, nav_path, effects);
        }
        WorkerBehavior::TankerPickup {
            source,
            dest,
            fluid,
            amount,
        } => {
            if let Some(finv) = fluid_inv {
                exec_tanker_pickup(
                    ctx, source, dest, fluid, amount, pos, finv, task, moved, nav_path, bldgs_q,
                );
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }
        WorkerBehavior::TankerDeliver { dest, fluid } => {
            if let Some(finv) = fluid_inv {
                exec_tanker_deliver(ctx, dest, fluid, pos, finv, task, moved, nav_path, bldgs_q);
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }
        WorkerBehavior::TankerLoadFieldDiesel { source, target } => {
            if let Some(finv) = fluid_inv {
                exec_tanker_load_field_diesel(
                    ctx, source, target, pos, fuel, finv, task, moved, nav_path, bldgs_q,
                );
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }
        WorkerBehavior::RefuelingUnit(target_e) => {
            if let Some(finv) = fluid_inv {
                exec_refuel_unit(ctx, target_e, pos, finv, task, moved, nav_path, effects);
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }
        WorkerBehavior::ApcRefillAmmo(source) => {
            if let Some(mw) = mounted_weapon {
                exec_apc_refill_ammo(ctx, source, pos, mw, task, moved, nav_path, bldgs_q, hubs_q);
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }
        WorkerBehavior::ApcLoading { bg_id, pickup_pos } => {
            if let Some(tc) = carrier {
                exec_apc_loading(
                    ctx,
                    bg_id,
                    pickup_pos,
                    pos,
                    tc,
                    embarked,
                    task,
                    moved,
                    nav_path,
                    effects,
                    picked_up_this_tick,
                );
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }
        WorkerBehavior::ApcDelivering { bg_id } => {
            if let Some(tc) = carrier {
                exec_apc_delivering(
                    ctx, bg_id, pos, tc, embarked, task, moved, nav_path, effects,
                );
            } else {
                task.state = WorkerBehavior::Idle;
            }
        }
        WorkerBehavior::ApcReturningToHub => {
            exec_apc_returning_to_hub(ctx, pos, task, moved, nav_path);
        }
        WorkerBehavior::Idle
        | WorkerBehavior::MovingToPark(_)
        | WorkerBehavior::Parked(_)
        | WorkerBehavior::SeekingRecharge(_)
        | WorkerBehavior::SeekingFuel { .. } => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_raw_deposit(
    ctx: &WorkerExecCtx,
    dest_e: Entity,
    res: ResourceKind,
    unfiltered_kind: Option<BuildingKind>,
    pos: &mut Vec2,
    inv: &mut Inventory,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    bldgs_q: &mut BuildingQuery,
) {
    if inv.amount(res) <= 0.05 {
        task.state = WorkerBehavior::Idle;
    } else if let Ok((_, _, dest_bldg, dtf, _, _, _, mut dinv, demo, _, _, _, _, _)) =
        bldgs_q.get_mut(dest_e)
    {
        if demo.is_some() || dinv.is_marked_for_removal(res) {
            task.state = WorkerBehavior::Idle;
            return;
        }
        let dpos = dtf.translation.truncate();
        let dhalf = dest_bldg.kind.half_extents(ctx.cfg);
        if box_signed_distance(*pos, dpos, dhalf) > ctx.stats.body_radius + 18.0 {
            if dinv.free_space_for(res) < 0.5 {
                task.state = WorkerBehavior::Idle;
                return;
            }
            *pos = move_toward(
                ctx.faction,
                ctx.territory,
                ctx.nav,
                nav_path,
                *pos,
                dpos,
                ctx.speed,
                ctx.dt,
                ctx.cfg,
                ctx.stats.body_radius,
            );
            moved.moved = true;
        } else {
            let step = inv.amount(res).min(ctx.xfer_budget);
            let deposited = if unfiltered_kind == Some(dest_bldg.kind) {
                dinv.add_unfiltered(res, step)
            } else {
                dinv.add(res, step)
            };
            inv.take(res, deposited);
            // Stop immediately once cargo is empty OR destination filled up (do not camp at a full
            // building spoon-feeding tiny per-tick burn trickles like a running Power Plant's wood).
            if inv.amount(res) <= 0.05
                || deposited <= 0.001
                || (deposited + 0.001 < step && dinv.free_space_for(res) <= 0.05)
            {
                task.state = WorkerBehavior::Idle;
            }
        }
    } else {
        task.state = WorkerBehavior::Idle;
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_transport_pickup(
    ctx: &WorkerExecCtx,
    source: Entity,
    dest: Entity,
    resource: ResourceKind,
    amount: f32,
    pos: &mut Vec2,
    inv: &mut Inventory,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    sites_q: &mut SiteQuery,
    bldgs_q: &mut BuildingQuery,
    hubs_q: &mut HubQuery,
    piles_q: &mut PileQuery,
) {
    if ctx.kind == DroneKind::Transport && ctx.assigned_line.is_none() {
        task.state = WorkerBehavior::Idle;
        return;
    }
    if ctx.kind == DroneKind::Transport && !inv.accepts(resource) {
        task.state = if inv.amount(resource) > 0.001 {
            WorkerBehavior::TransportDeliver { dest, resource }
        } else {
            WorkerBehavior::Idle
        };
        return;
    }
    if !bldgs_q.contains(dest) && !hubs_q.contains(dest) && !sites_q.contains(dest) {
        task.state = WorkerBehavior::Idle;
        return;
    }
    if let Some(line) = ctx.assigned_line {
        let Some((dock_idx, dock_pos)) = line.dock_pos(source) else {
            task.state = WorkerBehavior::Idle;
            return;
        };
        if !line.is_downstream(source, dest) {
            task.state = WorkerBehavior::Idle;
            return;
        }
        if pos.distance(dock_pos) > 6.0 {
            let (next_pos, did_move) = move_along_line(
                &line.tiles,
                *pos,
                dock_idx,
                ctx.speed,
                ctx.dt,
                ctx.cfg.map.build_grid_size,
            );
            *pos = next_pos;
            moved.moved = did_move;
            return;
        }
        *pos = dock_pos;
    } else {
        let Some((spos, shalf, is_box)) = ctx.snap.source_pos_and_shape(source) else {
            task.state = WorkerBehavior::Idle;
            return;
        };
        if is_in_enemy_territory(ctx.faction, spos, ctx.territory) {
            task.state = WorkerBehavior::Idle;
            return;
        }
        if !in_source_reach(*pos, spos, shalf, is_box, ctx.stats.body_radius) {
            *pos = move_toward(
                ctx.faction,
                ctx.territory,
                ctx.nav,
                nav_path,
                *pos,
                spos,
                ctx.speed,
                ctx.dt,
                ctx.cfg,
                ctx.stats.body_radius,
            );
            moved.moved = true;
            return;
        }
    }

    let dest_live_space =
        if let Ok((_, _, dbldg, _, _, _, _, dinv, demo, _, _, dfac, _, (_, _, _, dchem, _, ddc))) =
            bldgs_q.get(dest)
        {
            if demo.is_some() || dinv.is_marked_for_removal(resource) {
                0.0
            } else {
                let rejected_storage = matches!(
                    dbldg.kind,
                    BuildingKind::Warehouse | BuildingKind::AmmoDepot | BuildingKind::SupplyCache
                ) && !dinv.accepts(resource);
                let rejected_factory = dbldg.kind == BuildingKind::Factory
                    && !dfac
                        .and_then(|f| f.effective_recipe())
                        .is_some_and(|r| r.requires_input(resource, ctx.cfg));
                let rejected_chem = dbldg.kind == BuildingKind::ChemicalPlant
                    && dchem.and_then(|c| c.selected).and_then(|r| r.solid_input())
                        != Some(resource);
                if rejected_storage || rejected_factory || rejected_chem {
                    0.0
                } else if dbldg.kind == BuildingKind::DroneCenter {
                    let want = ddc
                        .map(|dc| match resource {
                            ResourceKind::Metal => dc.needed_metal(ctx.cfg),
                            ResourceKind::CopperWire => dc.needed_copper_wire(ctx.cfg),
                            _ => 0.0,
                        })
                        .unwrap_or(0.0);
                    (want - dinv.amount(resource))
                        .max(0.0)
                        .min(dinv.free_space_for(resource))
                } else {
                    dinv.free_space_for(resource)
                }
            }
        } else if let Ok((_, _, _, _, _, hinv)) = hubs_q.get(dest) {
            if hinv.is_marked_for_removal(resource) {
                0.0
            } else {
                hinv.free_space_for(resource)
            }
        } else if let Ok((_, _, _, _, site, _, _, _)) = sites_q.get(dest) {
            if !site.cancelled && resource == ResourceKind::Metal {
                (site.metal_required - site.metal_delivered - inv.amount(ResourceKind::Metal))
                    .max(0.0)
            } else if !site.cancelled && resource == ResourceKind::CopperWire {
                (site.copper_wire_required
                    - site.copper_wire_delivered
                    - inv.amount(ResourceKind::CopperWire))
                .max(0.0)
            } else {
                0.0
            }
        } else {
            0.0
        };

    let remaining = amount.min(inv.free_space()).min(dest_live_space);
    if remaining <= 0.001 {
        task.state = if inv.amount(resource) > 0.001 {
            WorkerBehavior::TransportDeliver { dest, resource }
        } else {
            WorkerBehavior::Idle
        };
        return;
    }

    let step = remaining.min(ctx.xfer_budget);
    let taken = if let Ok((_, _, _, _, mut site, _, _, _)) = sites_q.get_mut(source) {
        if site.cancelled && resource == ResourceKind::Metal {
            let take = step.min(site.metal_delivered);
            site.metal_delivered = (site.metal_delivered - take).max(0.0);
            take
        } else if site.cancelled && resource == ResourceKind::CopperWire {
            let take = step.min(site.copper_wire_delivered);
            site.copper_wire_delivered = (site.copper_wire_delivered - take).max(0.0);
            take
        } else {
            0.0
        }
    } else {
        take_from_source_or_pile(source, resource, step, bldgs_q, hubs_q, piles_q)
    };
    inv.add_unfiltered(resource, taken);
    let new_amount = (amount - taken).max(0.0);
    let done = new_amount <= 0.001
        || inv.free_space() <= 0.001
        || (dest_live_space - taken) <= 0.001
        || taken <= 0.001;
    if done {
        task.state = if inv.amount(resource) > 0.001 {
            WorkerBehavior::TransportDeliver { dest, resource }
        } else {
            WorkerBehavior::Idle
        };
    } else {
        task.state = WorkerBehavior::TransportPickup {
            source,
            dest,
            resource,
            amount: new_amount,
        };
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_transport_deliver(
    ctx: &WorkerExecCtx,
    dest: Entity,
    resource: ResourceKind,
    pos: &mut Vec2,
    inv: &mut Inventory,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    sites_q: &mut SiteQuery,
    bldgs_q: &mut BuildingQuery,
    hubs_q: &mut HubQuery,
) {
    if ctx.kind == DroneKind::Transport && ctx.assigned_line.is_none() {
        task.state = WorkerBehavior::Idle;
        return;
    }
    let carry = inv.amount(resource);
    if carry <= 0.001 {
        task.state = WorkerBehavior::Idle;
        return;
    }
    if let Some(line) = ctx.assigned_line {
        let Some((dock_idx, dock_pos)) = line.dock_pos(dest) else {
            task.state = WorkerBehavior::Idle;
            return;
        };
        if pos.distance(dock_pos) > 6.0 {
            let (next_pos, did_move) = move_along_line(
                &line.tiles,
                *pos,
                dock_idx,
                ctx.speed,
                ctx.dt,
                ctx.cfg.map.build_grid_size,
            );
            *pos = next_pos;
            moved.moved = did_move;
            return;
        }
        *pos = dock_pos;
    }
    if let Ok((_, _, bldg, dtf, _, _, _, mut dinv, demo, _, _, dfac, _, (_, _, _, dchem, _, ddc))) =
        bldgs_q.get_mut(dest)
    {
        if demo.is_some() || dinv.is_marked_for_removal(resource) {
            task.state = WorkerBehavior::Idle;
            return;
        }
        if bldg.kind == BuildingKind::Factory
            && !dfac
                .and_then(|f| f.effective_recipe())
                .is_some_and(|r| r.requires_input(resource, ctx.cfg))
        {
            task.state = WorkerBehavior::Idle;
            return;
        }
        if bldg.kind == BuildingKind::ChemicalPlant
            && dchem.and_then(|c| c.selected).and_then(|r| r.solid_input()) != Some(resource)
        {
            task.state = WorkerBehavior::Idle;
            return;
        }
        if bldg.kind == BuildingKind::DroneCenter {
            let want = ddc
                .map(|dc| match resource {
                    ResourceKind::Metal => dc.needed_metal(ctx.cfg),
                    ResourceKind::CopperWire => dc.needed_copper_wire(ctx.cfg),
                    _ => 0.0,
                })
                .unwrap_or(0.0);
            if want <= 0.01 {
                task.state = WorkerBehavior::Idle;
                return;
            }
        }
        let dpos = dtf.translation.truncate();
        let dhalf = bldg.kind.half_extents(ctx.cfg);
        if ctx.assigned_line.is_none()
            && box_signed_distance(*pos, dpos, dhalf) > ctx.stats.body_radius + 18.0
        {
            if dinv.free_space_for(resource) < 0.05 {
                task.state = WorkerBehavior::Idle;
                return;
            }
            *pos = move_toward(
                ctx.faction,
                ctx.territory,
                ctx.nav,
                nav_path,
                *pos,
                dpos,
                ctx.speed,
                ctx.dt,
                ctx.cfg,
                ctx.stats.body_radius,
            );
            moved.moved = true;
        } else {
            let step = carry.min(ctx.xfer_budget);
            let delivered = if matches!(
                bldg.kind,
                BuildingKind::Warehouse | BuildingKind::AmmoDepot | BuildingKind::SupplyCache
            ) {
                dinv.add(resource, step)
            } else {
                dinv.add_unfiltered(resource, step)
            };
            inv.take(resource, delivered);
            if inv.amount(resource) <= 0.001
                || delivered <= 0.001
                || (delivered + 0.001 < step && dinv.free_space_for(resource) <= 0.05)
            {
                task.state = WorkerBehavior::Idle;
            }
        }
    } else if let Ok((_, _, htf, _, _, mut hinv)) = hubs_q.get_mut(dest) {
        if hinv.is_marked_for_removal(resource) {
            task.state = WorkerBehavior::Idle;
            return;
        }
        let dpos = htf.translation.truncate();
        let hhalf = hub_half_extents(ctx.cfg);
        if ctx.assigned_line.is_none()
            && box_signed_distance(*pos, dpos, hhalf) > ctx.stats.body_radius + 18.0
        {
            *pos = move_toward(
                ctx.faction,
                ctx.territory,
                ctx.nav,
                nav_path,
                *pos,
                dpos,
                ctx.speed,
                ctx.dt,
                ctx.cfg,
                ctx.stats.body_radius,
            );
            moved.moved = true;
        } else {
            let step = carry.min(ctx.xfer_budget);
            let delivered = hinv.add_unfiltered(resource, step);
            inv.take(resource, delivered);
            if inv.amount(resource) <= 0.001 || delivered <= 0.001 {
                task.state = WorkerBehavior::Idle;
            }
        }
    } else if let Ok((_, _, stf, _, mut site, dhalf_opt, _, pump_opt)) = sites_q.get_mut(dest) {
        if site.cancelled || !matches!(resource, ResourceKind::Metal | ResourceKind::CopperWire) {
            task.state = WorkerBehavior::Idle;
            return;
        }
        let need = if resource == ResourceKind::Metal {
            (site.metal_required - site.metal_delivered).max(0.0)
        } else {
            (site.copper_wire_required - site.copper_wire_delivered).max(0.0)
        };
        if need <= 0.001 {
            task.state = WorkerBehavior::Idle;
            return;
        }
        let dpos = stf.translation.truncate();
        let dhalf = dhalf_opt
            .map(|h| h.0)
            .unwrap_or_else(|| site.kind.half_extents(ctx.cfg));
        let approach_pos = pump_opt
            .map(|p| crate::map::build_grid_to_world(p.land_cell.0, p.land_cell.1, ctx.cfg))
            .unwrap_or(dpos);
        if ctx.assigned_line.is_none()
            && box_signed_distance(*pos, dpos, dhalf) > ctx.stats.body_radius + 18.0
        {
            *pos = move_toward(
                ctx.faction,
                ctx.territory,
                ctx.nav,
                nav_path,
                *pos,
                approach_pos,
                ctx.speed,
                ctx.dt,
                ctx.cfg,
                ctx.stats.body_radius,
            );
            moved.moved = true;
        } else {
            let step = carry.min(need).min(ctx.xfer_budget);
            let delivered = inv.take(resource, step);
            let remaining = if resource == ResourceKind::Metal {
                site.metal_delivered += delivered;
                (site.metal_required - site.metal_delivered).max(0.0)
            } else {
                site.copper_wire_delivered += delivered;
                (site.copper_wire_required - site.copper_wire_delivered).max(0.0)
            };
            if inv.amount(resource) <= 0.001 || remaining <= 0.001 || delivered <= 0.001 {
                task.state = WorkerBehavior::Idle;
            }
        }
    } else {
        task.state = WorkerBehavior::Idle;
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_tanker_load_field_diesel(
    ctx: &WorkerExecCtx,
    source: Entity,
    target: Entity,
    pos: &mut Vec2,
    mut fuel: Option<&mut Fuel>,
    fluid_inv: &mut FluidStorage,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    bldgs_q: &mut BuildingQuery,
) {
    let fl = FluidKind::Diesel;
    if !fluid_inv.accepts(fl) {
        task.state = WorkerBehavior::Idle;
        return;
    }
    let free = fluid_inv.free_space_for(fl);
    let own_need_init = fuel
        .as_deref()
        .map_or(0.0, |f| (f.max - f.current).max(0.0));
    if free <= 0.05 && own_need_init <= 0.05 {
        task.state = WorkerBehavior::RefuelingUnit(target);
        return;
    }
    let Ok((_, _, sbldg, stf, _, _, _, _, demo, .., (mut sf_opt, _, _, _, _, _))) =
        bldgs_q.get_mut(source)
    else {
        task.state = if fluid_inv.amount_of(fl) >= 1.0 {
            WorkerBehavior::RefuelingUnit(target)
        } else {
            WorkerBehavior::Idle
        };
        return;
    };
    if demo.is_some() || sbldg.kind != BuildingKind::StorageTank {
        task.state = if fluid_inv.amount_of(fl) >= 1.0 {
            WorkerBehavior::RefuelingUnit(target)
        } else {
            WorkerBehavior::Idle
        };
        return;
    }
    let spos = stf.translation.truncate();
    let shalf = sbldg.kind.half_extents(ctx.cfg);
    if box_signed_distance(*pos, spos, shalf) > ctx.stats.body_radius + 18.0 {
        *pos = move_toward(
            ctx.faction,
            ctx.territory,
            ctx.nav,
            nav_path,
            *pos,
            spos,
            ctx.speed,
            ctx.dt,
            ctx.cfg,
            ctx.stats.body_radius,
        );
        moved.moved = true;
        return;
    }

    let rate = ctx.stats.service_rate.max(ctx.cfg.logistics.transfer_rate);
    let step = free.min(rate * ctx.dt);
    let taken = sf_opt.as_mut().map(|f| f.take(fl, step)).unwrap_or(0.0);
    if taken > 0.0 {
        fluid_inv.add(fl, taken);
    }
    // Also top off the Tanker's own Fuel tank while docked at a Diesel StorageTank so Tankers
    // remain self-sustaining even when no FuelingStation exists (e.g. spawner mode).
    let mut own_taken = 0.0_f32;
    if let Some(ref mut own_fuel) = fuel {
        let own_need = (own_fuel.max - own_fuel.current).max(0.0);
        if own_need > 0.05 {
            let own_step = own_need.min(rate * ctx.dt);
            own_taken = sf_opt.as_mut().map(|f| f.take(fl, own_step)).unwrap_or(0.0);
            if own_taken > 0.0 {
                own_fuel.current = (own_fuel.current + own_taken).min(own_fuel.max);
            }
        }
    }
    let own_done = fuel.as_deref().is_none_or(|f| f.fraction() >= 0.95);
    let cargo_done = fluid_inv.free_space_for(fl) <= 0.05;
    if (cargo_done && own_done) || (taken <= 0.001 && own_taken <= 0.001) {
        if fluid_inv.amount_of(fl) >= 0.5 {
            task.state = WorkerBehavior::RefuelingUnit(target);
        } else {
            task.state = WorkerBehavior::Idle;
        }
    }
}

/// Transfers Diesel from the Tanker's large transport cargo tank (`fluid_inv`) into a
/// friendly Diesel-powered Support or Combat unit's `Fuel` tank in the field.
/// The Tanker's own small `Fuel` tank is completely separate and untouched here.
#[allow(clippy::too_many_arguments)]
fn exec_refuel_unit(
    ctx: &WorkerExecCtx,
    target_e: Entity,
    pos: &mut Vec2,
    fluid_inv: &mut FluidStorage,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    effects: &mut Vec<DeferredEffect>,
) {
    let avail = fluid_inv.amount_of(FluidKind::Diesel);
    if avail <= 0.05 {
        task.state = WorkerBehavior::Idle;
        return;
    }
    let Some(u) = ctx.snap.units.iter().find(|u| u.entity == target_e) else {
        task.state = WorkerBehavior::Idle;
        return;
    };
    if !u.kind.uses_diesel()
        || u.power_frac >= 0.96
        || u.is_carried
        || is_in_enemy_territory(ctx.faction, u.pos, ctx.territory)
    {
        task.state = WorkerBehavior::Idle;
        return;
    }
    if pos.distance(u.pos) > ctx.stats.service_radius * 0.85 {
        *pos = move_toward(
            ctx.faction,
            ctx.territory,
            ctx.nav,
            nav_path,
            *pos,
            u.pos,
            ctx.speed,
            ctx.dt,
            ctx.cfg,
            ctx.stats.body_radius,
        );
        moved.moved = true;
    } else if !(u.kind.is_combat() && u.is_moving) {
        let need = (u.power_max - u.power_current).max(0.0);
        if need <= 0.05 {
            task.state = WorkerBehavior::Idle;
            return;
        }
        let rate = ctx.stats.service_rate.max(ctx.cfg.logistics.transfer_rate);
        let give = (rate * ctx.dt).min(need).min(avail);
        let taken = fluid_inv.take(FluidKind::Diesel, give);
        if taken > 0.0 {
            effects.push(DeferredEffect::RefuelUnit {
                target: target_e,
                amount: taken,
            });
        }
        if fluid_inv.amount_of(FluidKind::Diesel) <= 0.05 || need - taken <= 0.05 {
            task.state = WorkerBehavior::Idle;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_repair_target(
    ctx: &WorkerExecCtx,
    target_e: Entity,
    pos: &mut Vec2,
    power: Option<&mut Power>,
    fuel: Option<&mut Fuel>,
    inv: &mut Inventory,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    effects: &mut Vec<DeferredEffect>,
) {
    if inv.amount(ResourceKind::Metal) < 0.2 {
        task.state = WorkerBehavior::Idle;
    } else if ctx.kind == DroneKind::Repair {
        let Some(u) = ctx.snap.units.iter().find(|u| u.entity == target_e) else {
            task.state = WorkerBehavior::Idle;
            return;
        };
        if !matches!(u.health_tier, DamageTier::Minor | DamageTier::Moderate)
            || u.is_carried
            || is_in_enemy_territory(ctx.faction, u.pos, ctx.territory)
        {
            task.state = WorkerBehavior::Idle;
        } else if pos.distance(u.pos) > ctx.stats.service_radius * 0.85 {
            *pos = move_toward(
                ctx.faction,
                ctx.territory,
                ctx.nav,
                nav_path,
                *pos,
                u.pos,
                ctx.speed,
                ctx.dt,
                ctx.cfg,
                ctx.stats.body_radius,
            );
            moved.moved = true;
        } else {
            let max_hp = ctx.stats.service_rate * ctx.dt;
            let metal_used = inv.take(ResourceKind::Metal, max_hp * ctx.stats.metal_per_hp);
            let hp = metal_used / ctx.stats.metal_per_hp.max(0.001);
            if let Some(f) = fuel {
                f.current = (f.current - hp * ctx.stats.power_per_hp).max(0.0);
            } else if let Some(p) = power {
                p.current = (p.current - hp * ctx.stats.power_per_hp).max(0.0);
            }
            effects.push(DeferredEffect::RepairUnit {
                target: target_e,
                amount: hp,
            });
        }
    } else if matches!(ctx.kind, DroneKind::Constructor | DroneKind::Worker) {
        let Some(b) = ctx
            .snap
            .bldgs
            .iter()
            .find(|b| b.entity == target_e && !b.has_demo)
        else {
            task.state = WorkerBehavior::Idle;
            return;
        };
        if b.health >= b.max_health - 0.5 {
            task.state = WorkerBehavior::Idle;
        } else if box_signed_distance(*pos, b.pos, b.half_extents) > ctx.stats.body_radius + 20.0 {
            *pos = move_toward(
                ctx.faction,
                ctx.territory,
                ctx.nav,
                nav_path,
                *pos,
                b.pos,
                ctx.speed,
                ctx.dt,
                ctx.cfg,
                ctx.stats.body_radius,
            );
            moved.moved = true;
        } else {
            let max_hp = (ctx.stats.service_rate * ctx.dt).min(b.max_health - b.health);
            let metal_used = inv.take(ResourceKind::Metal, max_hp * ctx.stats.metal_per_hp);
            let hp = metal_used / ctx.stats.metal_per_hp.max(0.001);
            if let Some(p) = power {
                p.current = (p.current - hp * ctx.stats.power_per_hp).max(0.0);
            }
            effects.push(DeferredEffect::RepairBuilding {
                target: target_e,
                amount: hp,
            });
        }
    } else {
        task.state = WorkerBehavior::Idle;
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_refill_supply(
    ctx: &WorkerExecCtx,
    src_e: Entity,
    pos: &mut Vec2,
    inv: &mut Inventory,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    bldgs_q: &mut BuildingQuery,
    hubs_q: &mut HubQuery,
) {
    let pack_space = if inv.accepts(ResourceKind::BatteryPack) {
        inv.free_space_for(ResourceKind::BatteryPack)
    } else {
        0.0
    };
    let allowed_ammo: Vec<ResourceKind> = ResourceKind::ACTIVE_AMMO_TYPES
        .iter()
        .copied()
        .filter(|ak| inv.accepts(*ak))
        .collect();
    let ammo_space = if allowed_ammo.is_empty() {
        0.0
    } else {
        inv.general_free_space()
    };
    if pack_space <= 0.01 && ammo_space <= 0.5 {
        task.state = WorkerBehavior::Idle;
        return;
    }
    let Some((spos, shalf, is_box)) = ctx.snap.source_pos_and_shape(src_e) else {
        task.state = WorkerBehavior::Idle;
        return;
    };
    if !in_source_reach(*pos, spos, shalf, is_box, ctx.stats.body_radius) {
        *pos = move_toward(
            ctx.faction,
            ctx.territory,
            ctx.nav,
            nav_path,
            *pos,
            spos,
            ctx.speed,
            ctx.dt,
            ctx.cfg,
            ctx.stats.body_radius,
        );
        moved.moved = true;
        return;
    }

    let mut budget = ctx.xfer_budget;
    let mut total_taken = 0.0_f32;
    if pack_space > 0.01 {
        let want_packs = if inv.dedicated_capacity(ResourceKind::BatteryPack) > 0.0 {
            pack_space.min(budget)
        } else {
            let fallback_cap = 12.0_f32.min(inv.capacity * 0.25);
            (fallback_cap - inv.amount(ResourceKind::BatteryPack))
                .max(0.0)
                .min(pack_space)
                .min(budget)
        };
        if want_packs > 0.001 {
            let taken = take_from_source(
                src_e,
                ResourceKind::BatteryPack,
                want_packs,
                bldgs_q,
                hubs_q,
            );
            inv.add_unfiltered(ResourceKind::BatteryPack, taken);
            if taken > 0.001 {
                budget -= taken;
                total_taken += taken;
            }
        }
    }
    if !allowed_ammo.is_empty() && budget > 0.001 {
        let ammo_cap = inv.general_capacity();
        let target_per_type = ammo_cap / allowed_ammo.len() as f32;
        for &ak in &allowed_ammo {
            if budget <= 0.001 {
                break;
            }
            let want = (target_per_type - inv.amount(ak))
                .max(0.0)
                .min(inv.free_space_for(ak))
                .min(budget);
            if want > 0.01 {
                let taken = take_from_source(src_e, ak, want, bldgs_q, hubs_q);
                inv.add_unfiltered(ak, taken);
                if taken > 0.001 {
                    budget -= taken;
                    total_taken += taken;
                }
            }
        }
        // Only overflow beyond the balanced per-type share if no other friendly ammo source
        // stocks an accepted ammo type we are still below `target_per_type` on.
        let other_missing_ammo_available =
            allowed_ammo.iter().any(|&ak| {
                inv.amount(ak) + 1.0 < target_per_type
                    && (ctx.snap.bldgs.iter().any(|b| {
                        b.faction == ctx.faction
                            && b.entity != src_e
                            && !b.has_demo
                            && matches!(b.kind, BuildingKind::AmmoDepot | BuildingKind::SupplyCache)
                            && b.amount(ak) >= 5.0
                    }) || ctx.snap.hubs.iter().any(|h| {
                        h.faction == ctx.faction && h.entity != src_e && h.amount(ak) >= 5.0
                    }))
            });
        if !other_missing_ammo_available {
            for &ak in &allowed_ammo {
                let want = inv.free_space_for(ak).min(budget);
                if want <= 0.01 {
                    break;
                }
                let taken = take_from_source(src_e, ak, want, bldgs_q, hubs_q);
                inv.add_unfiltered(ak, taken);
                if taken > 0.001 {
                    budget -= taken;
                    total_taken += taken;
                }
            }
        }
    }
    let rem_pack_space = if inv.accepts(ResourceKind::BatteryPack) {
        inv.free_space_for(ResourceKind::BatteryPack)
    } else {
        0.0
    };
    let rem_ammo_space = if allowed_ammo.is_empty() {
        0.0
    } else {
        inv.general_free_space()
    };
    if (rem_pack_space <= 0.01 && rem_ammo_space <= 0.5) || total_taken <= 0.001 {
        task.state = WorkerBehavior::Idle;
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_resupply_unit(
    ctx: &WorkerExecCtx,
    target_e: Entity,
    pos: &mut Vec2,
    inv: &mut Inventory,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    effects: &mut Vec<DeferredEffect>,
) {
    let Some(u) = ctx.snap.units.iter().find(|u| u.entity == target_e) else {
        task.state = WorkerBehavior::Idle;
        return;
    };
    if u.kind.is_combat() {
        task.servicing_bg = u.battle_group;
        task.last_resupply_pos = Some(u.pos);
    } else {
        task.servicing_bg = None;
        task.last_resupply_pos = None;
    }
    let can_give_battery = u.kind.uses_battery_packs()
        && u.power_frac < 0.65
        && inv.amount(ResourceKind::BatteryPack) >= 1.0;
    let can_give_ammo = u.kind.is_combat()
        && u.ammo_frac < 0.99
        && u.ammo_kind.is_some_and(|ak| inv.amount(ak) > 0.05);
    if (!can_give_battery && !can_give_ammo)
        || u.is_carried
        || is_in_enemy_territory(ctx.faction, u.pos, ctx.territory)
    {
        task.state = WorkerBehavior::Idle;
    } else if pos.distance(u.pos) > ctx.stats.service_radius * 0.85 {
        *pos = move_toward(
            ctx.faction,
            ctx.territory,
            ctx.nav,
            nav_path,
            *pos,
            u.pos,
            ctx.speed,
            ctx.dt,
            ctx.cfg,
            ctx.stats.body_radius,
        );
        moved.moved = true;
    } else if u.is_moving {
        // Target units must stop before receiving ammo or battery packs; wait in range until halted.
    } else {
        if can_give_battery {
            let used = inv.take(ResourceKind::BatteryPack, 1.0);
            if used >= 0.99 {
                if u.kind.is_combat() {
                    effects.push(DeferredEffect::GiveBatteryPack { target: target_e });
                } else {
                    effects.push(DeferredEffect::GiveWorkerBatteryPack { target: target_e });
                }
            }
        }
        let mut topped_off = !can_give_ammo;
        if can_give_ammo && let Some(ak) = u.ammo_kind {
            let need = (u.ammo_max - u.ammo_current).max(0.0);
            let give = inv.take(ak, (ctx.stats.service_rate * ctx.dt).min(need));
            if give > 0.001 {
                effects.push(DeferredEffect::GiveAmmo {
                    target: target_e,
                    amount: give,
                });
            }
            if u.ammo_current + give >= u.ammo_max * 0.99 || inv.amount(ak) <= 0.05 {
                topped_off = true;
            }
        }
        if topped_off {
            task.state = WorkerBehavior::Idle;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_fetch_disabled(
    ctx: &WorkerExecCtx,
    u_entity: Entity,
    pos: &mut Vec2,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    effects: &mut Vec<DeferredEffect>,
    picked_up_this_tick: &mut HashSet<Entity>,
) {
    let Some(u) = ctx.snap.units.iter().find(|u| u.entity == u_entity) else {
        task.state = WorkerBehavior::Idle;
        return;
    };
    let is_enemy = u.faction != ctx.faction;
    let for_decomm = is_enemy || u.marked_for_decommission;
    let bay_capture_r = ctx.cfg.map.build_grid_size.max(8.0) * 1.15;

    let valid = if for_decomm {
        let already_in_bay = ctx.snap.bldgs.iter().any(|b| {
            b.faction == ctx.faction
                && !b.has_demo
                && b.kind == BuildingKind::RecyclingPlant
                && u.pos
                    .distance(BuildingKind::recycling_decommission_bay(b.pos, ctx.cfg).0)
                    <= bay_capture_r
        });
        let immobile_ok = if is_enemy {
            u.health_tier == DamageTier::Heavy
                && is_enemy_salvage_safe(
                    ctx.faction,
                    u.pos,
                    &ctx.snap.units,
                    ctx.territory,
                    ctx.cfg,
                )
        } else {
            u.marked_for_decommission && (u.health_tier == DamageTier::Heavy || u.is_offline)
        };
        immobile_ok && !u.is_carried && !u.is_airborne && !already_in_bay
    } else {
        let already_at_station = ctx.snap.bldgs.iter().any(|b| {
            b.faction == ctx.faction
                && !b.has_demo
                && b.kind == BuildingKind::RepairStation
                && u.pos.distance(b.pos) <= b.service_radius
        });
        u.health_tier == DamageTier::Heavy && !u.is_carried && !u.is_airborne && !already_at_station
    };

    if !valid
        || picked_up_this_tick.contains(&u_entity)
        || is_in_enemy_territory(ctx.faction, u.pos, ctx.territory)
    {
        task.state = WorkerBehavior::Idle;
    } else if pos.distance(u.pos) > ctx.stats.body_radius + 18.0 {
        *pos = move_toward(
            ctx.faction,
            ctx.territory,
            ctx.nav,
            nav_path,
            *pos,
            u.pos,
            ctx.speed,
            ctx.dt,
            ctx.cfg,
            ctx.stats.body_radius,
        );
        moved.moved = true;
    } else if for_decomm {
        if let Some(st) = ctx
            .snap
            .bldgs
            .iter()
            .filter(|b| {
                b.faction == ctx.faction && !b.has_demo && b.kind == BuildingKind::RecyclingPlant
            })
            .min_by(|a, b| {
                a.recycling_decommission_busy
                    .cmp(&b.recycling_decommission_busy)
                    .then_with(|| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
            })
        {
            picked_up_this_tick.insert(u_entity);
            task.carrying_unit = Some(u_entity);
            task.state = WorkerBehavior::DeliveringDisabledUnit {
                unit: u_entity,
                station: st.entity,
            };
            effects.push(DeferredEffect::AttachCarry {
                unit: u_entity,
                hauler: ctx.entity,
            });
        } else {
            task.state = WorkerBehavior::Idle;
        }
    } else if let Some(st) = ctx
        .snap
        .bldgs
        .iter()
        .filter(|b| {
            b.faction == ctx.faction && !b.has_demo && b.kind == BuildingKind::RepairStation
        })
        .min_by(|a, b| pos.distance(a.pos).total_cmp(&pos.distance(b.pos)))
    {
        picked_up_this_tick.insert(u_entity);
        task.carrying_unit = Some(u_entity);
        task.state = WorkerBehavior::DeliveringDisabledUnit {
            unit: u_entity,
            station: st.entity,
        };
        effects.push(DeferredEffect::AttachCarry {
            unit: u_entity,
            hauler: ctx.entity,
        });
    } else {
        task.state = WorkerBehavior::Idle;
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_deliver_disabled(
    ctx: &WorkerExecCtx,
    unit: Entity,
    station: Entity,
    pos: &mut Vec2,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    effects: &mut Vec<DeferredEffect>,
) {
    if !ctx.snap.units.iter().any(|u| u.entity == unit) {
        task.carrying_unit = None;
        task.state = WorkerBehavior::Idle;
        return;
    }
    let Some(st) = ctx
        .snap
        .bldgs
        .iter()
        .find(|b| b.entity == station && !b.has_demo)
    else {
        task.carrying_unit = None;
        task.state = WorkerBehavior::Idle;
        effects.push(DeferredEffect::DropCarry { unit, pos: *pos });
        return;
    };

    if st.kind == BuildingKind::RecyclingPlant {
        let (bay_center, _) = BuildingKind::recycling_decommission_bay(st.pos, ctx.cfg);
        if pos.distance(bay_center) > 20.0 {
            *pos = move_toward(
                ctx.faction,
                ctx.territory,
                ctx.nav,
                nav_path,
                *pos,
                bay_center,
                ctx.speed,
                ctx.dt,
                ctx.cfg,
                ctx.stats.body_radius,
            );
            moved.moved = true;
            return;
        }
        task.carrying_unit = None;
        task.state = WorkerBehavior::Idle;
        let drop_pos = if st.recycling_decommission_busy {
            let slot = (unit.index_u32() % 4) as f32;
            let angle = slot * std::f32::consts::FRAC_PI_2 + 0.4;
            bay_center + Vec2::from_angle(angle) * (ctx.cfg.map.build_grid_size * 0.45)
        } else {
            bay_center
        };
        effects.push(DeferredEffect::DropCarry {
            unit,
            pos: drop_pos,
        });
        return;
    }

    let drop_dist = (st.radius + ctx.stats.body_radius + 16.0).min(st.service_radius * 0.90);
    if pos.distance(st.pos) > drop_dist {
        *pos = move_toward(
            ctx.faction,
            ctx.territory,
            ctx.nav,
            nav_path,
            *pos,
            st.pos,
            ctx.speed,
            ctx.dt,
            ctx.cfg,
            ctx.stats.body_radius,
        );
        moved.moved = true;
        return;
    }

    task.carrying_unit = None;
    task.state = WorkerBehavior::Idle;
    let drop_dir = (*pos - st.pos).normalize_or_zero();
    let base_angle = if drop_dir.length_squared() < 0.01 {
        0.0
    } else {
        drop_dir.y.atan2(drop_dir.x)
    };
    let max_r = (st.service_radius - 10.0).max(st.radius + 18.0);
    let ring_r = (st.radius + 22.0).min(max_r);

    let mut best_pos: Option<Vec2> = None;
    let mut best_score = f32::NEG_INFINITY;
    for step in 0..12 {
        let angle = base_angle + (step as f32) * std::f32::consts::TAU / 12.0;
        let cand = st.pos + Vec2::from_angle(angle) * ring_r;
        if ctx.nav.exact_clearance(cand) < 18.0 {
            continue;
        }
        let mut min_unit_dist = cand.distance(*pos);
        for other in &ctx.snap.units {
            if other.entity == unit || other.entity == ctx.entity || other.is_carried {
                continue;
            }
            min_unit_dist = min_unit_dist.min(cand.distance(other.pos));
        }
        if min_unit_dist > best_score {
            best_score = min_unit_dist;
            best_pos = Some(cand);
        }
    }
    let mut drop_pos = best_pos.unwrap_or_else(|| {
        let dir = if drop_dir.length_squared() < 0.01 {
            Vec2::X
        } else {
            drop_dir
        };
        ctx.nav
            .nearest_clear_point(st.pos + dir * ring_r, 14.0, Some(st.pos))
    });
    let off = drop_pos - st.pos;
    if off.length() > max_r {
        drop_pos = st.pos + off.normalize_or_zero() * max_r;
    }
    effects.push(DeferredEffect::DropCarry {
        unit,
        pos: drop_pos,
    });
}

#[allow(clippy::too_many_arguments)]
fn exec_pickup_from_drone(
    ctx: &WorkerExecCtx,
    source_drone: Entity,
    dest: Entity,
    resource: ResourceKind,
    amount: f32,
    pos: &mut Vec2,
    inv: &mut Inventory,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    effects: &mut Vec<DeferredEffect>,
) {
    let Some(u) = ctx.snap.units.iter().find(|u| u.entity == source_drone) else {
        task.state = if inv.amount(resource) > 0.05 {
            WorkerBehavior::TransportDeliver { dest, resource }
        } else {
            WorkerBehavior::Idle
        };
        return;
    };
    let avail = u
        .marked_removal_cargo
        .iter()
        .find(|(r, _)| *r == resource)
        .map(|(_, a)| *a)
        .unwrap_or(0.0);
    if avail <= 0.05 || inv.free_space() <= 0.1 || amount <= 0.05 || u.is_carried {
        task.state = if inv.amount(resource) > 0.05 {
            WorkerBehavior::TransportDeliver { dest, resource }
        } else {
            WorkerBehavior::Idle
        };
        return;
    }
    let reach = ctx.stats.body_radius + 26.0;
    if pos.distance(u.pos) > reach {
        *pos = move_toward(
            ctx.faction,
            ctx.territory,
            ctx.nav,
            nav_path,
            *pos,
            u.pos,
            ctx.speed,
            ctx.dt,
            ctx.cfg,
            ctx.stats.body_radius,
        );
        moved.moved = true;
    } else if u.kind == DroneKind::Transport && u.is_moving {
        // Transport drones must stop while a Worker removes items from them.
    } else {
        let step = amount.min(avail).min(inv.free_space()).min(ctx.xfer_budget);
        if step > 0.001 {
            effects.push(DeferredEffect::TakeFromDrone {
                source_drone,
                worker: ctx.entity,
                resource,
                amount: step,
            });
            let new_amount = (amount - step).max(0.0);
            if new_amount <= 0.05 || (inv.free_space() - step) <= 0.1 || (avail - step) <= 0.05 {
                task.state = WorkerBehavior::TransportDeliver { dest, resource };
            } else {
                task.state = WorkerBehavior::PickupFromDrone {
                    source_drone,
                    dest,
                    resource,
                    amount: new_amount,
                };
            }
        } else {
            task.state = if inv.amount(resource) > 0.05 {
                WorkerBehavior::TransportDeliver { dest, resource }
            } else {
                WorkerBehavior::Idle
            };
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_fetch_battery_for_worker(
    ctx: &WorkerExecCtx,
    source: Entity,
    target: Entity,
    pos: &mut Vec2,
    inv: &mut Inventory,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    bldgs_q: &mut BuildingQuery,
    hubs_q: &mut HubQuery,
) {
    if inv.amount(ResourceKind::BatteryPack) >= 1.0 {
        task.state = WorkerBehavior::DeliveringBatteryToWorker(target);
        return;
    }
    let Some(u) = ctx.snap.units.iter().find(|u| u.entity == target) else {
        task.state = WorkerBehavior::Idle;
        return;
    };
    if u.power_frac >= 0.85 || u.is_carried {
        task.state = WorkerBehavior::Idle;
        return;
    }
    let Some((spos, shalf, is_box)) = ctx.snap.source_pos_and_shape(source) else {
        task.state = WorkerBehavior::Idle;
        return;
    };
    if !in_source_reach(*pos, spos, shalf, is_box, ctx.stats.body_radius) {
        *pos = move_toward(
            ctx.faction,
            ctx.territory,
            ctx.nav,
            nav_path,
            *pos,
            spos,
            ctx.speed,
            ctx.dt,
            ctx.cfg,
            ctx.stats.body_radius,
        );
        moved.moved = true;
    } else {
        let want = (1.0 - inv.amount(ResourceKind::BatteryPack))
            .max(0.0)
            .min(inv.free_space())
            .min(ctx.xfer_budget);
        let taken = take_from_source(source, ResourceKind::BatteryPack, want, bldgs_q, hubs_q);
        inv.add_unfiltered(ResourceKind::BatteryPack, taken);
        if inv.amount(ResourceKind::BatteryPack) >= 0.99 {
            task.state = WorkerBehavior::DeliveringBatteryToWorker(target);
        } else if taken <= 0.001 {
            task.state = WorkerBehavior::Idle;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_deliver_battery_to_worker(
    ctx: &WorkerExecCtx,
    target_e: Entity,
    pos: &mut Vec2,
    inv: &mut Inventory,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    effects: &mut Vec<DeferredEffect>,
) {
    if inv.amount(ResourceKind::BatteryPack) < 0.99 {
        task.state = WorkerBehavior::Idle;
        return;
    }
    let Some(u) = ctx.snap.units.iter().find(|u| u.entity == target_e) else {
        task.state = WorkerBehavior::Idle;
        return;
    };
    if u.power_frac >= 0.90 || u.is_carried || u.is_airborne {
        task.state = WorkerBehavior::Idle;
        return;
    }
    let reach = if u.kind.is_aerial() {
        // Reachable from the perimeter of a 3x2 Launch Station even for interior pads
        (ctx.stats.service_radius * 0.95).max(82.0)
    } else {
        (ctx.stats.service_radius * 0.85).max(ctx.stats.body_radius + 24.0)
    };
    if pos.distance(u.pos) > reach {
        *pos = move_toward(
            ctx.faction,
            ctx.territory,
            ctx.nav,
            nav_path,
            *pos,
            u.pos,
            ctx.speed,
            ctx.dt,
            ctx.cfg,
            ctx.stats.body_radius,
        );
        moved.moved = true;
    } else if u.kind == DroneKind::Transport && u.is_moving {
        // Transport drones must stop to be resupplied with a Battery Pack.
    } else {
        let used = inv.take(ResourceKind::BatteryPack, 1.0);
        if used >= 0.99 {
            effects.push(DeferredEffect::GiveWorkerBatteryPack { target: target_e });
        }
        task.state = WorkerBehavior::Idle;
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_tanker_pickup(
    ctx: &WorkerExecCtx,
    source: Entity,
    dest: Entity,
    fluid: FluidKind,
    amount: f32,
    pos: &mut Vec2,
    fluid_inv: &mut FluidStorage,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    bldgs_q: &mut BuildingQuery,
) {
    if !fluid.is_tanker_fluid() || !fluid_inv.accepts(fluid) || !bldgs_q.contains(dest) {
        task.state = WorkerBehavior::Idle;
        return;
    }
    let Some((spos, shalf, is_box)) = ctx.snap.source_pos_and_shape(source) else {
        task.state = if fluid_inv.amount_of(fluid) > 0.05 {
            WorkerBehavior::TankerDeliver { dest, fluid }
        } else {
            WorkerBehavior::Idle
        };
        return;
    };
    if !in_source_reach(*pos, spos, shalf, is_box, ctx.stats.body_radius) {
        *pos = move_toward(
            ctx.faction,
            ctx.territory,
            ctx.nav,
            nav_path,
            *pos,
            spos,
            ctx.speed,
            ctx.dt,
            ctx.cfg,
            ctx.stats.body_radius,
        );
        moved.moved = true;
        return;
    }

    // Check destination still has live fluid space
    let dest_live_space = if let Ok((
        _,
        _,
        dbldg,
        _,
        _,
        _,
        _,
        _,
        demo,
        _,
        _,
        dfac,
        _,
        (df_opt, _, ref_opt, chem_opt, _, _),
    )) = bldgs_q.get(dest)
    {
        if demo.is_some() {
            0.0
        } else {
            match dbldg.kind {
                BuildingKind::Factory => {
                    let wants = dfac
                        .and_then(|f| f.effective_recipe())
                        .and_then(|r| r.required_fluid(ctx.cfg))
                        .is_some_and(|(fk, _)| fk == fluid);
                    if wants {
                        df_opt.map(|f| f.free_space_for(fluid)).unwrap_or(0.0)
                    } else {
                        0.0
                    }
                }
                BuildingKind::OilRefinery => {
                    if fluid == FluidKind::CrudeOil {
                        ref_opt.map(|r| r.crude_free_space()).unwrap_or(0.0)
                    } else {
                        0.0
                    }
                }
                BuildingKind::ChemicalPlant => chem_opt
                    .filter(|c| {
                        c.effective_recipe()
                            .is_some_and(|r| r.requires_fluid(fluid))
                    })
                    .map(|c| c.fluid_in_free_space(fluid))
                    .unwrap_or(0.0),
                BuildingKind::StorageTank => df_opt.map(|f| f.free_space_for(fluid)).unwrap_or(0.0),
                _ => 0.0,
            }
        }
    } else {
        0.0
    };

    let remaining = amount
        .min(fluid_inv.free_space_for(fluid))
        .min(dest_live_space);
    if remaining <= 0.001 {
        task.state = if fluid_inv.amount_of(fluid) > 0.05 {
            WorkerBehavior::TankerDeliver { dest, fluid }
        } else {
            WorkerBehavior::Idle
        };
        return;
    }

    let rate = ctx.stats.service_rate.max(ctx.cfg.logistics.transfer_rate);
    let step = remaining.min(rate * ctx.dt);
    let taken = if let Ok((
        _,
        _,
        sbldg,
        _,
        _,
        _,
        _,
        _,
        demo,
        _,
        _,
        _,
        _,
        (Some(mut sfluid), _, _, _, _, _),
    )) = bldgs_q.get_mut(source)
    {
        if sbldg.kind == BuildingKind::StorageTank && demo.is_none() {
            sfluid.take(fluid, step)
        } else {
            0.0
        }
    } else {
        0.0
    };
    fluid_inv.add(fluid, taken);

    let new_amount = (amount - taken).max(0.0);
    let done = new_amount <= 0.001
        || fluid_inv.free_space_for(fluid) <= 0.001
        || (dest_live_space - taken) <= 0.001
        || taken <= 0.001;
    if done {
        task.state = if fluid_inv.amount_of(fluid) > 0.05 {
            WorkerBehavior::TankerDeliver { dest, fluid }
        } else {
            WorkerBehavior::Idle
        };
    } else {
        task.state = WorkerBehavior::TankerPickup {
            source,
            dest,
            fluid,
            amount: new_amount,
        };
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_tanker_deliver(
    ctx: &WorkerExecCtx,
    dest: Entity,
    fluid: FluidKind,
    pos: &mut Vec2,
    fluid_inv: &mut FluidStorage,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    bldgs_q: &mut BuildingQuery,
) {
    let carry = fluid_inv.amount_of(fluid);
    if carry <= 0.001 {
        task.state = WorkerBehavior::Idle;
        return;
    }
    let Ok((
        _,
        _,
        bldg,
        dtf,
        _,
        _,
        _,
        _,
        demo,
        _,
        _,
        dfac,
        _,
        (mut df_opt, _, mut ref_opt, mut chem_opt, _, _),
    )) = bldgs_q.get_mut(dest)
    else {
        task.state = WorkerBehavior::Idle;
        return;
    };
    if demo.is_some() {
        task.state = WorkerBehavior::Idle;
        return;
    }
    let dpos = dtf.translation.truncate();
    let dhalf = bldg.kind.half_extents(ctx.cfg);
    if box_signed_distance(*pos, dpos, dhalf) > ctx.stats.body_radius + 18.0 {
        *pos = move_toward(
            ctx.faction,
            ctx.territory,
            ctx.nav,
            nav_path,
            *pos,
            dpos,
            ctx.speed,
            ctx.dt,
            ctx.cfg,
            ctx.stats.body_radius,
        );
        moved.moved = true;
        return;
    }

    let rate = ctx.stats.service_rate.max(ctx.cfg.logistics.transfer_rate);
    let step = carry.min(rate * ctx.dt);
    let delivered = match bldg.kind {
        BuildingKind::Factory => {
            let wants = dfac
                .and_then(|f| f.effective_recipe())
                .and_then(|r| r.required_fluid(ctx.cfg))
                .is_some_and(|(fk, _)| fk == fluid);
            if wants {
                df_opt.as_mut().map(|f| f.add(fluid, step)).unwrap_or(0.0)
            } else {
                0.0
            }
        }
        BuildingKind::OilRefinery => {
            if fluid == FluidKind::CrudeOil {
                ref_opt.as_mut().map(|r| r.add_crude(step)).unwrap_or(0.0)
            } else {
                0.0
            }
        }
        BuildingKind::ChemicalPlant => chem_opt
            .as_mut()
            .filter(|c| {
                c.effective_recipe()
                    .is_some_and(|r| r.requires_fluid(fluid))
            })
            .map(|c| c.add_fluid_in(fluid, step))
            .unwrap_or(0.0),
        BuildingKind::StorageTank => df_opt.as_mut().map(|f| f.add(fluid, step)).unwrap_or(0.0),
        _ => 0.0,
    };
    fluid_inv.take(fluid, delivered);
    if fluid_inv.amount_of(fluid) <= 0.05 || delivered <= 0.001 {
        task.state = WorkerBehavior::Idle;
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_apc_refill_ammo(
    ctx: &WorkerExecCtx,
    source: Entity,
    pos: &mut Vec2,
    mw: &mut MountedWeapon,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    bldgs_q: &mut BuildingQuery,
    hubs_q: &mut HubQuery,
) {
    if mw.ammo >= mw.max_ammo - 0.05 {
        task.state = WorkerBehavior::Idle;
        return;
    }
    // Preempt ammo top-off immediately if friendly LCDs are waiting for APC pickup.
    let has_waiting_lcd = ctx.snap.units.iter().any(|u| {
        u.faction == ctx.faction
            && u.kind == DroneKind::LightCombat
            && u.awaiting_apc_pickup
            && u.ready_to_deploy
            && u.battle_group.is_some()
            && !u.is_carried
            && !u.marked_for_decommission
            && !u.over_cap_disabled
            && u.health_tier != DamageTier::Heavy
            && !is_in_enemy_territory(ctx.faction, u.pos, ctx.territory)
    });
    if has_waiting_lcd {
        task.state = WorkerBehavior::Idle;
        return;
    }
    let Some((spos, shalf, is_box)) = ctx.snap.source_pos_and_shape(source) else {
        task.state = WorkerBehavior::Idle;
        return;
    };
    if !in_source_reach(*pos, spos, shalf, is_box, ctx.stats.body_radius) {
        *pos = move_toward(
            ctx.faction,
            ctx.territory,
            ctx.nav,
            nav_path,
            *pos,
            spos,
            ctx.speed,
            ctx.dt,
            ctx.cfg,
            ctx.stats.body_radius,
        );
        moved.moved = true;
        return;
    }
    let want = (mw.max_ammo - mw.ammo).min(ctx.xfer_budget.max(1.0));
    let taken = take_from_source(source, mw.ammo_kind, want, bldgs_q, hubs_q);
    mw.ammo = (mw.ammo + taken).min(mw.max_ammo);
    if mw.ammo >= mw.max_ammo - 0.05 || taken <= 0.001 {
        task.state = WorkerBehavior::Idle;
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_apc_loading(
    ctx: &WorkerExecCtx,
    bg_id: u32,
    _pickup_pos: Vec2,
    pos: &mut Vec2,
    carrier: &mut TroopCarrier,
    embarked: Option<&EmbarkedTroops>,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    effects: &mut Vec<DeferredEffect>,
    claimed_boarders: &mut HashSet<Entity>,
) {
    carrier.ferry_bg = Some(bg_id);
    let mut current_count = embarked.map_or(0, |e| e.len());
    let board_radius = ctx.stats.body_radius + ctx.cfg.drones.light_combat.body_radius + 32.0;

    let mut waiting: Vec<(Entity, Vec2)> = ctx
        .snap
        .units
        .iter()
        .filter(|u| {
            u.faction == ctx.faction
                && u.kind == DroneKind::LightCombat
                && u.awaiting_apc_pickup
                && u.ready_to_deploy
                && u.battle_group == Some(bg_id)
                && !u.is_carried
                && !u.marked_for_decommission
                && !u.over_cap_disabled
                && u.health_tier != DamageTier::Heavy
                && !claimed_boarders.contains(&u.entity)
                && !is_in_enemy_territory(ctx.faction, u.pos, ctx.territory)
        })
        .map(|u| (u.entity, u.pos))
        .collect();
    waiting.sort_by(|a, b| {
        pos.distance_squared(a.1)
            .total_cmp(&pos.distance_squared(b.1))
            .then_with(|| a.0.index().cmp(&b.0.index()))
    });

    for &(ue, upos) in &waiting {
        if current_count >= carrier.capacity {
            break;
        }
        if pos.distance(upos) <= board_radius {
            claimed_boarders.insert(ue);
            effects.push(DeferredEffect::BoardApc {
                passenger: ue,
                apc: ctx.entity,
                pos: *pos,
            });
            current_count += 1;
            carrier.load_wait_timer = 0.0;
        }
    }

    if current_count >= carrier.capacity {
        carrier.load_wait_timer = 0.0;
        carrier.total_wait_timer = 0.0;
        task.state = WorkerBehavior::ApcDelivering { bg_id };
        return;
    }

    let remaining_nearest = waiting
        .into_iter()
        .find(|(ue, _)| !claimed_boarders.contains(ue));

    if let Some((_, next_pos)) = remaining_nearest {
        task.state = WorkerBehavior::ApcLoading {
            bg_id,
            pickup_pos: next_pos,
        };
        if pos.distance(next_pos) > board_radius * 0.7 {
            *pos = move_toward(
                ctx.faction,
                ctx.territory,
                ctx.nav,
                nav_path,
                *pos,
                next_pos,
                ctx.speed,
                ctx.dt,
                ctx.cfg,
                ctx.stats.body_radius,
            );
            moved.moved = true;
        }
        if current_count > 0 {
            carrier.total_wait_timer += ctx.dt;
            if carrier.total_wait_timer >= ctx.cfg.drones.apc.apc_max_wait_secs {
                carrier.load_wait_timer = 0.0;
                carrier.total_wait_timer = 0.0;
                task.state = WorkerBehavior::ApcDelivering { bg_id };
            }
        }
    } else if current_count > 0 {
        // Hold briefly to batch additional newly produced/spawned LCDs for the same BG,
        // without waiting indefinitely.
        carrier.load_wait_timer += ctx.dt;
        carrier.total_wait_timer += ctx.dt;
        if carrier.load_wait_timer >= ctx.cfg.drones.apc.apc_batch_wait_secs
            || carrier.total_wait_timer >= ctx.cfg.drones.apc.apc_max_wait_secs
        {
            carrier.load_wait_timer = 0.0;
            carrier.total_wait_timer = 0.0;
            task.state = WorkerBehavior::ApcDelivering { bg_id };
        }
    } else {
        carrier.ferry_bg = None;
        carrier.load_wait_timer = 0.0;
        carrier.total_wait_timer = 0.0;
        task.state = WorkerBehavior::Idle;
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_apc_delivering(
    ctx: &WorkerExecCtx,
    bg_id: u32,
    pos: &mut Vec2,
    carrier: &mut TroopCarrier,
    embarked: Option<&EmbarkedTroops>,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
    effects: &mut Vec<DeferredEffect>,
) {
    let passengers: Vec<Entity> = embarked.map(|e| e.iter().collect()).unwrap_or_default();
    if passengers.is_empty() {
        carrier.ferry_bg = None;
        carrier.load_wait_timer = 0.0;
        carrier.total_wait_timer = 0.0;
        task.state = WorkerBehavior::Idle;
        return;
    }

    let hub_pos = ctx.territory.front(ctx.faction).hub_pos;
    let mut delivery_target = ctx
        .snap
        .bg_delivery_anchors
        .get(&(ctx.faction, bg_id))
        .copied()
        .or(hub_pos)
        .unwrap_or(*pos);

    // Keep APC delivery anchor on the friendly/neutral side if BG anchor ever strays into enemy territory.
    if is_in_enemy_territory(ctx.faction, delivery_target, ctx.territory)
        && let Some(hp) = hub_pos
    {
        let dir = (hp - delivery_target).normalize_or_zero();
        for step in 1..=8 {
            let cand = delivery_target + dir * (step as f32 * 64.0);
            if !is_in_enemy_territory(ctx.faction, cand, ctx.territory) {
                delivery_target = cand;
                break;
            }
        }
    }

    let in_bg_sector = ctx
        .snap
        .bg_hold_cells
        .get(&(ctx.faction, bg_id))
        .is_some_and(|cells| {
            let cur_cell = crate::battle_groups::sector_cell_for_pos(*pos, ctx.cfg);
            cells.contains(&cur_cell)
        });
    let dist = pos.distance(delivery_target);
    let arrived = dist <= 135.0 || (in_bg_sector && dist <= 260.0);

    if arrived {
        let light_r = ctx.cfg.drones.light_combat.body_radius;
        let hw = ctx.cfg.map.width * 0.5 - (light_r + 12.0);
        let hh = ctx.cfg.map.height * 0.5 - (light_r + 12.0);
        let total = passengers.len().max(1);
        for (idx, pe) in passengers.into_iter().enumerate() {
            let angle = (idx as f32 / total as f32) * std::f32::consts::TAU;
            let ring_r = ctx.stats.body_radius + light_r + 10.0;
            let raw = (*pos + Vec2::from_angle(angle) * ring_r)
                .clamp(Vec2::new(-hw, -hh), Vec2::new(hw, hh));
            let slot = ctx.nav.nearest_clear_point(raw, light_r, Some(*pos));
            effects.push(DeferredEffect::DismountApc {
                passenger: pe,
                pos: slot,
            });
        }
        carrier.ferry_bg = None;
        carrier.load_wait_timer = 0.0;
        carrier.total_wait_timer = 0.0;
        task.state = WorkerBehavior::ApcReturningToHub;
    } else {
        *pos = move_toward(
            ctx.faction,
            ctx.territory,
            ctx.nav,
            nav_path,
            *pos,
            delivery_target,
            ctx.speed,
            ctx.dt,
            ctx.cfg,
            ctx.stats.body_radius,
        );
        moved.moved = true;
    }
}

fn exec_apc_returning_to_hub(
    ctx: &WorkerExecCtx,
    pos: &mut Vec2,
    task: &mut WorkerTask,
    moved: &mut MovementFlag,
    nav_path: &mut NavPath,
) {
    let Some(hub_pos) = ctx.territory.front(ctx.faction).hub_pos.or_else(|| {
        ctx.snap
            .hubs
            .iter()
            .find(|h| h.faction == ctx.faction)
            .map(|h| h.pos)
    }) else {
        task.state = WorkerBehavior::Idle;
        return;
    };

    // Stage in a deterministic golden-angle ring around the Hub so multiple returning APCs
    // spread out cleanly in the Hub's general area without crowding the Hub's docking face.
    let hub_r = ctx.cfg.drones.hub.body_radius;
    let ring_r = hub_r + ctx.stats.body_radius + 95.0;
    let angle = (ctx.entity.index_u32() as f32 * 2.399_963_2) % std::f32::consts::TAU;
    let raw_spot = hub_pos + Vec2::from_angle(angle) * ring_r;
    let target = ctx
        .nav
        .nearest_clear_point(raw_spot, ctx.stats.body_radius, Some(hub_pos));

    let dist_hub = pos.distance(hub_pos);
    let arrive_hub_r = (ring_r + 80.0).max(240.0);
    let min_hub_clear = hub_r + ctx.stats.body_radius + 24.0;
    if pos.distance(target) <= 28.0 || (dist_hub <= arrive_hub_r && dist_hub >= min_hub_clear) {
        nav_path.waypoints.clear();
        nav_path.stuck_timer = 0.0;
        task.state = WorkerBehavior::Idle;
        return;
    }

    *pos = move_toward(
        ctx.faction,
        ctx.territory,
        ctx.nav,
        nav_path,
        *pos,
        target,
        ctx.speed,
        ctx.dt,
        ctx.cfg,
        ctx.stats.body_radius,
    );
    moved.moved = true;
}

#[allow(clippy::too_many_arguments)]
pub fn apply_deferred_effects(
    effects: Vec<DeferredEffect>,
    cfg: &GameConfig,
    commands: &mut Commands,
    bldgs_q: &mut BuildingQuery,
    combat_q: &mut CombatQuery,
    workers_q: &mut WorkerQuery,
    aerial_q: &mut AerialLogisticsQuery,
    piles_q: &mut PileQuery,
    forest_q: &ForestQuery,
) {
    let mut demolished_buildings: HashSet<Entity> = HashSet::new();
    let mut pending_new_piles: HashMap<((i32, i32), ResourceKind), f32> = HashMap::new();
    for eff in effects {
        match eff {
            DeferredEffect::RefuelUnit { target, amount } => {
                if let Ok((_, _, _, _, _, (_, Some(mut fl)), _, _, _, _)) = combat_q.get_mut(target)
                {
                    fl.current = (fl.current + amount).min(fl.max);
                } else if let Ok((_, _, _, _, _, (_, Some(mut fl)), _, _, _, _, _, _, _)) =
                    workers_q.get_mut(target)
                {
                    fl.current = (fl.current + amount).min(fl.max);
                }
            }
            DeferredEffect::RepairUnit { target, amount } => {
                if let Ok((_, _, _, _, mut h, _, _, _, _, _)) = combat_q.get_mut(target) {
                    h.current = (h.current + amount).min(h.max);
                } else if let Ok((_, _, _, _, mut h, _, _, _, _, _, _, _, _)) =
                    workers_q.get_mut(target)
                {
                    h.current = (h.current + amount).min(h.max);
                } else if let Ok((_, _, _, _, mut h, _, _, _, _, _)) = aerial_q.get_mut(target) {
                    h.current = (h.current + amount).min(h.max);
                }
            }
            DeferredEffect::RepairBuilding { target, amount } => {
                if let Ok((_, _, _, _, _, mut h, _, _, _, _, _, _, _, _)) = bldgs_q.get_mut(target)
                {
                    h.current = (h.current + amount).min(h.max);
                }
            }
            DeferredEffect::GiveAmmo { target, amount } => {
                if let Ok((_, _, _, _, _, _, mut c, _, _, _)) = combat_q.get_mut(target) {
                    c.ammo = (c.ammo + amount).min(c.max_ammo);
                    if c.ammo >= c.max_ammo * 0.65 {
                        c.ready_to_deploy = true;
                    }
                } else if let Ok((
                    _,
                    _,
                    _,
                    _,
                    _,
                    _,
                    _,
                    _,
                    _,
                    _,
                    _,
                    (_, _, _, _, _, _, Some(mut mw), _, _),
                    _,
                )) = workers_q.get_mut(target)
                {
                    mw.ammo = (mw.ammo + amount).min(mw.max_ammo);
                }
            }
            DeferredEffect::GiveBatteryPack { target } => {
                if let Ok((_, _, _, _, _, (Some(mut p), _), _, _, _, _)) = combat_q.get_mut(target)
                {
                    p.current = p.max;
                } else if let Ok((_, _, _, _, _, (Some(mut p), _), _, _, _, _, _, _, _)) =
                    workers_q.get_mut(target)
                {
                    p.current = p.max;
                }
            }
            DeferredEffect::GiveWorkerBatteryPack { target } => {
                if let Ok((_, _, _, _, _, (Some(mut p), _), _, _, _, _, _, _, _)) =
                    workers_q.get_mut(target)
                {
                    p.current = p.max;
                } else if let Ok((_, _, _, _, _, Some(mut p), _, _, _, _)) =
                    aerial_q.get_mut(target)
                {
                    p.current = p.max;
                }
            }
            DeferredEffect::TakeFromDrone {
                source_drone,
                worker,
                resource,
                amount,
            } => {
                if source_drone != worker
                    && let Ok([mut src_row, mut wrk_row]) =
                        workers_q.get_many_mut([source_drone, worker])
                {
                    let free = wrk_row.6.free_space();
                    let want = amount.min(free);
                    if want > 0.001 {
                        let taken = src_row.6.take(resource, want);
                        wrk_row.6.add_unfiltered(resource, taken);
                    }
                }
            }
            DeferredEffect::ParkAt { station, worker } => {
                if let Ok((_, _, _, _, _, _, _, _, _, Some(mut p), _, _, _, _)) =
                    bldgs_q.get_mut(station)
                    && !p.parked.contains(&worker)
                {
                    p.parked.push(worker);
                }
            }
            DeferredEffect::UnparkFrom { station, worker } => {
                if let Ok((_, _, _, _, _, _, _, _, _, Some(mut p), _, _, _, _)) =
                    bldgs_q.get_mut(station)
                {
                    p.parked.retain(|&e| e != worker);
                }
            }
            DeferredEffect::AttachCarry { unit, hauler } => {
                commands.entity(unit).try_insert(CarriedBy(hauler));
            }
            DeferredEffect::DropCarry { unit, pos } => {
                let mut alive = false;
                if let Ok((_, _, _, mut tf, h, _, _, _, _, _)) = combat_q.get_mut(unit) {
                    if !h.is_destroyed() {
                        tf.translation.x = pos.x;
                        tf.translation.y = pos.y;
                        alive = true;
                    }
                } else if let Ok((_, _, _, mut tf, h, _, _, _, _, _, _, _, _)) =
                    workers_q.get_mut(unit)
                {
                    if !h.is_destroyed() {
                        tf.translation.x = pos.x;
                        tf.translation.y = pos.y;
                        alive = true;
                    }
                } else if let Ok((_, _, _, mut tf, h, _, _, _, _, _)) = aerial_q.get_mut(unit)
                    && !h.is_destroyed()
                {
                    tf.translation.x = pos.x;
                    tf.translation.y = pos.y;
                    alive = true;
                }
                if alive {
                    commands.entity(unit).try_remove::<CarriedBy>();
                }
            }
            DeferredEffect::DespawnDemolished { building } => {
                if demolished_buildings.insert(building) {
                    commands.entity(building).try_despawn();
                }
            }
            DeferredEffect::JettisonResource { cell, kind, amount } => {
                if amount <= 0.05 {
                    continue;
                }
                let mut merged = false;
                for (_, _, _, mut pile) in piles_q.iter_mut() {
                    if pile.cell == cell && !pile.is_wreckage && pile.amount > 0.05 {
                        pile.add(kind, amount);
                        merged = true;
                        break;
                    }
                }
                if !merged {
                    *pending_new_piles.entry((cell, kind)).or_insert(0.0) += amount;
                }
            }
            DeferredEffect::BoardApc {
                passenger,
                apc,
                pos,
            } => {
                if let Ok((_, _, _, mut tf, h, _, mut c, _, carried, (_, _, _, is_embarked))) =
                    combat_q.get_mut(passenger)
                    && !h.is_destroyed()
                    && carried.is_none()
                    && !is_embarked
                    && c.awaiting_apc_pickup
                {
                    tf.translation.x = pos.x;
                    tf.translation.y = pos.y;
                    c.move_target = None;
                    c.on_frontline = false;
                    c.trench = None;
                    commands.entity(passenger).try_insert(EmbarkedIn(apc));
                }
            }
            DeferredEffect::DismountApc { passenger, pos } => {
                if let Ok((_, _, _, mut tf, h, _, mut c, _, _, _)) = combat_q.get_mut(passenger)
                    && !h.is_destroyed()
                {
                    tf.translation.x = pos.x;
                    tf.translation.y = pos.y;
                    c.awaiting_apc_pickup = false;
                    c.joined_bg_formation = true;
                    c.move_target = None;
                }
                commands.entity(passenger).try_remove::<EmbarkedIn>();
            }
        }
    }
    for ((cell, kind), amount) in pending_new_piles {
        if amount > 0.05 {
            spawn_resource_pile(commands, cfg, kind, amount, cell);
        }
    }
    for (pe, _, _, pile) in piles_q.iter() {
        if pile.amount <= 0.05 {
            commands.entity(pe).try_despawn();
        }
    }
    for (fe, ftf, forest) in forest_q.iter() {
        if forest.remaining <= 0.05 {
            let fpos = ftf.translation.truncate();
            let pid = forest.patch_id;
            for (we, _, _, _, _, _, _, _, _, _, _, (_, miner_assign, _, _, _, _, _, _, _), _) in
                workers_q.iter()
            {
                if miner_assign.is_some_and(|a| a.ore_deposit == fe) {
                    let next_in_patch = if pid != 0 {
                        forest_q
                            .iter()
                            .filter(|(oe, _, of)| {
                                *oe != fe && of.patch_id == pid && of.remaining > 0.05
                            })
                            .min_by(|(_, a, _), (_, b, _)| {
                                fpos.distance(a.translation.truncate())
                                    .total_cmp(&fpos.distance(b.translation.truncate()))
                            })
                            .map(|(oe, _, _)| oe)
                    } else {
                        None
                    };
                    if let Some(next_fe) = next_in_patch {
                        commands.entity(we).try_insert(MinerAssignment {
                            ore_deposit: next_fe,
                        });
                    } else {
                        commands.entity(we).try_remove::<MinerAssignment>();
                    }
                }
            }
            commands.entity(fe).try_despawn();
        }
    }
}
