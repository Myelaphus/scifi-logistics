use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

use crate::config::GameConfig;
use crate::logistics::snapshot::{BuildingSnap, HubSnap, SiteSnap, WorldSnapshot};
use crate::types::*;

/// Connection metadata for an entity touching a Transport Line.
#[derive(Clone, Copy, Debug)]
pub struct LineConnection {
    /// Tile index along `TransportLineSnap::tiles` where the transporter docks to load/unload.
    pub dock_idx: usize,
    /// Average index of all tiles touched by this entity (defines strict start -> end ordering).
    pub order_rank: f32,
}

/// Snapshot of a single completed Transport Line (`line_id`) for one logistics tick.
#[derive(Clone, Debug)]
pub struct TransportLineSnap {
    pub line_id: u64,
    pub faction: Faction,
    /// World centers of completed 1x1 tiles sorted in drawn path order (`Start -> End`).
    pub tiles: Vec<Vec2>,
    /// Representative electrical efficiency across tiles on this line (`0.0..=1.0`).
    pub power_eff: f32,
    /// Maps each friendly building, deployed Hub, or construction site touching this line
    /// to its docking tile index and upstream/downstream rank along the line.
    pub connections: HashMap<Entity, LineConnection>,
}

impl TransportLineSnap {
    #[inline]
    pub fn dock_pos(&self, entity: Entity) -> Option<(usize, Vec2)> {
        let conn = self.connections.get(&entity)?;
        self.tiles
            .get(conn.dock_idx)
            .copied()
            .map(|p| (conn.dock_idx, p))
    }

    #[inline]
    pub fn is_connected(&self, entity: Entity) -> bool {
        self.connections.contains_key(&entity)
    }

    /// True if `dest` lies strictly downstream of `source` along the line's Start -> End direction.
    #[inline]
    pub fn is_downstream(&self, source: Entity, dest: Entity) -> bool {
        if source == dest {
            return false;
        }
        let (Some(sc), Some(dc)) = (self.connections.get(&source), self.connections.get(&dest))
        else {
            return false;
        };
        sc.order_rank + 0.01 < dc.order_rank
    }
}

type GroupedTileMap = HashMap<(Faction, u64), Vec<(usize, Vec2, f32)>>;

fn compute_connection(
    tiles: &[Vec2],
    touch_margin: f32,
    dist_fn: impl Fn(Vec2) -> f32,
) -> Option<LineConnection> {
    let mut best_dock: Option<(usize, f32)> = None;
    let mut rank_sum = 0.0_f32;
    let mut touch_count = 0usize;
    for (ti, &tp) in tiles.iter().enumerate() {
        let d = dist_fn(tp);
        if d <= touch_margin {
            rank_sum += ti as f32;
            touch_count += 1;
            if best_dock.is_none_or(|x| d < x.1) {
                best_dock = Some((ti, d));
            }
        }
    }
    let (dock_idx, _) = best_dock?;
    Some(LineConnection {
        dock_idx,
        order_rank: rank_sum / touch_count.max(1) as f32,
    })
}

/// Builds per-line snapshots (ordered tiles, power efficiency, and all adjacent buildings/hubs/sites).
pub fn build_transport_line_snaps(
    tile_entries: &[(Faction, u64, usize, Vec2, f32)],
    bldgs: &[BuildingSnap],
    hubs: &[HubSnap],
    sites: &[SiteSnap],
    cfg: &GameConfig,
) -> HashMap<(Faction, u64), TransportLineSnap> {
    let mut grouped: GroupedTileMap = HashMap::new();
    for &(faction, line_id, order, pos, eff) in tile_entries {
        grouped
            .entry((faction, line_id))
            .or_default()
            .push((order, pos, eff));
    }

    let grid = cfg.map.build_grid_size.max(8.0);
    // An orthogonally edge-adjacent 1x1 tile center is `0.5 * grid` from a building face,
    // whereas a diagonally corner-touching tile is `sqrt(2) * 0.5 * grid` (~0.707 * grid).
    // Using `0.60 * grid` connects strictly edge-adjacent structures (including the grid-snapped
    // Hub) without leaking across diagonal corners between flush-adjacent buildings.
    let box_touch_margin = grid * 0.60;

    let mut out = HashMap::with_capacity(grouped.len());
    for ((faction, line_id), mut raw_tiles) in grouped {
        raw_tiles.sort_by_key(|(ord, _, _)| *ord);
        let tiles: Vec<Vec2> = raw_tiles.iter().map(|(_, p, _)| *p).collect();
        let power_eff = raw_tiles.iter().map(|(_, _, e)| *e).fold(0.0_f32, f32::max);

        let mut connections: HashMap<Entity, LineConnection> = HashMap::new();

        for b in bldgs {
            if b.faction != faction
                || matches!(
                    b.kind,
                    BuildingKind::Trench | BuildingKind::TransportLine | BuildingKind::Road
                )
            {
                continue;
            }
            if let Some(conn) = compute_connection(&tiles, box_touch_margin, |tp| {
                box_signed_distance(tp, b.pos, b.half_extents)
            }) {
                connections.insert(b.entity, conn);
            }
        }

        for h in hubs {
            if h.faction != faction {
                continue;
            }
            if let Some(conn) = compute_connection(&tiles, box_touch_margin, |tp| {
                box_signed_distance(tp, h.pos, h.half_extents)
            }) {
                connections.insert(h.entity, conn);
            }
        }

        for s in sites {
            if s.faction != faction || s.kind == BuildingKind::TransportLine {
                continue;
            }
            if let Some(conn) = compute_connection(&tiles, box_touch_margin, |tp| {
                box_signed_distance(tp, s.pos, s.half_extents)
            }) {
                connections.insert(s.entity, conn);
            }
        }

        out.insert(
            (faction, line_id),
            TransportLineSnap {
                line_id,
                faction,
                tiles,
                power_eff,
                connections,
            },
        );
    }

    out
}

/// Projects `pos` onto the nearest point of the rail polyline `tiles`.
/// Returns `(closest_point, base_tile_index, distance)` where `base_tile_index` is the
/// starting index of the segment containing `closest_point` (or the nearest tile index).
pub fn project_onto_line(tiles: &[Vec2], pos: Vec2, grid_size: f32) -> (Vec2, usize, f32) {
    if tiles.is_empty() {
        return (pos, 0, f32::MAX);
    }
    if tiles.len() == 1 {
        let p = tiles[0];
        return (p, 0, pos.distance(p));
    }

    let max_edge = grid_size * 1.25;
    let mut best_pt = tiles[0];
    let mut best_idx = 0usize;
    let mut best_dist_sq = pos.distance_squared(tiles[0]);

    for i in 0..tiles.len() {
        let d_sq = pos.distance_squared(tiles[i]);
        if d_sq < best_dist_sq {
            best_dist_sq = d_sq;
            best_pt = tiles[i];
            best_idx = i;
        }
        if i + 1 < tiles.len() && tiles[i].distance(tiles[i + 1]) <= max_edge {
            let a = tiles[i];
            let b = tiles[i + 1];
            let ab = b - a;
            let len_sq = ab.length_squared();
            if len_sq > 0.0001 {
                let t = ((pos - a).dot(ab) / len_sq).clamp(0.0, 1.0);
                let proj = a + ab * t;
                let p_sq = pos.distance_squared(proj);
                if p_sq < best_dist_sq {
                    best_dist_sq = p_sq;
                    best_pt = proj;
                    best_idx = i;
                }
            }
        }
    }

    (best_pt, best_idx, best_dist_sq.sqrt())
}

/// Moves a rail-snapped Transport Drone strictly along the centerline of `tiles` toward
/// `target_tile_idx`. Returns `(new_pos, moved)`.
pub fn move_along_line(
    tiles: &[Vec2],
    pos: Vec2,
    target_tile_idx: usize,
    speed: f32,
    dt: f32,
    grid_size: f32,
) -> (Vec2, bool) {
    if tiles.is_empty() {
        return (pos, false);
    }
    let target_idx = target_tile_idx.min(tiles.len() - 1);
    let target_pos = tiles[target_idx];
    let (mut cur, seg_idx, _) = project_onto_line(tiles, pos, grid_size);

    if cur.distance(target_pos) <= 0.5 {
        return (target_pos, false);
    }

    let max_edge = grid_size * 1.25;
    let mut budget = (speed * dt).max(0.0);
    if budget <= 0.0001 {
        return (cur, false);
    }

    let mut waypoints: Vec<Vec2> = Vec::new();
    if target_idx > seg_idx {
        for k in (seg_idx + 1)..=target_idx {
            if tiles[k - 1].distance(tiles[k]) > max_edge {
                break;
            }
            waypoints.push(tiles[k]);
        }
    } else {
        waypoints.push(tiles[seg_idx]);
        for k in (target_idx..seg_idx).rev() {
            if tiles[k + 1].distance(tiles[k]) > max_edge {
                break;
            }
            waypoints.push(tiles[k]);
        }
    }

    let start_pos = cur;
    for wp in waypoints {
        if budget <= 0.0001 {
            break;
        }
        let delta = wp - cur;
        let dist = delta.length();
        if dist <= 0.0001 {
            cur = wp;
            continue;
        }
        if dist <= budget {
            cur = wp;
            budget -= dist;
        } else {
            cur += (delta / dist) * budget;
            budget = 0.0;
        }
    }

    (cur, cur.distance_squared(start_pos) > 0.0001)
}

/// Returns the inclusive `[lo, hi]` range of contiguous adjacent tiles reachable from `start_idx`.
fn contiguous_tile_range(tiles: &[Vec2], start_idx: usize, grid_size: f32) -> (usize, usize) {
    if tiles.is_empty() {
        return (0, 0);
    }
    let idx = start_idx.min(tiles.len() - 1);
    let max_edge = grid_size * 1.25;
    let mut lo = idx;
    while lo > 0 && tiles[lo].distance(tiles[lo - 1]) <= max_edge {
        lo -= 1;
    }
    let mut hi = idx;
    while hi + 1 < tiles.len() && tiles[hi].distance(tiles[hi + 1]) <= max_edge {
        hi += 1;
    }
    (lo, hi)
}

/// Returns `(receiver_priority_tier, free_space)` if `dest` wants to receive `res` on a directed line.
/// Lower priority tier = served first.
fn receiver_demand(
    entity: Entity,
    res: ResourceKind,
    bldgs: &[&BuildingSnap],
    hubs: &[&HubSnap],
    sites: &[&SiteSnap],
) -> Option<(u8, f32)> {
    if let Some(h) = hubs.iter().find(|h| h.entity == entity) {
        if h.removal_marks.contains(res) {
            return None;
        }
        if res == ResourceKind::Metal && h.free_space >= 1.0 {
            if !h.is_paused && h.metal_deficit() > 0.01 {
                return Some((0, h.metal_deficit().min(h.free_space)));
            }
            return Some((6, h.free_space));
        }
        if res == ResourceKind::BatteryPack && h.battery_free_space >= 1.0 {
            if !h.is_paused && h.battery_deficit() > 0.01 {
                return Some((0, h.battery_deficit().min(h.battery_free_space)));
            }
            return Some((5, h.battery_free_space));
        }
        return None;
    }
    if let Some(s) = sites.iter().find(|s| s.entity == entity) {
        if res == ResourceKind::Metal && s.uncovered_metal() > 0.01 {
            return Some((3, s.uncovered_metal()));
        }
        return None;
    }
    if let Some(b) = bldgs.iter().find(|b| b.entity == entity) {
        if !b.accepts_as_input(res, 1.0) {
            return None;
        }
        let space = b.free_space_for(res);
        if space < 1.0 {
            return None;
        }
        let tier = match b.kind {
            BuildingKind::Factory
            | BuildingKind::Smelter
            | BuildingKind::RecyclingPlant
            | BuildingKind::PowerPlant
            | BuildingKind::ChemicalPlant
            | BuildingKind::RepairStation
            | BuildingKind::DroneCenter => {
                if b.is_paused {
                    6
                } else {
                    2
                }
            }
            BuildingKind::AmmoDepot | BuildingKind::SupplyCache => 4,
            BuildingKind::Warehouse => 5,
            BuildingKind::WaterPump
            | BuildingKind::Pipe
            | BuildingKind::PowerPole
            | BuildingKind::ParkingStation
            | BuildingKind::Trench
            | BuildingKind::TransportLine
            | BuildingKind::Pumpjack
            | BuildingKind::StorageTank
            | BuildingKind::OilRefinery
            | BuildingKind::FuelingStation
            | BuildingKind::LaunchStation
            | BuildingKind::Road => return None,
        };
        return Some((tier, space));
    }
    None
}

/// Returns `(available_amount, is_rejected_evacuation)` if `source` can supply `res` downstream.
fn source_supply(
    entity: Entity,
    res: ResourceKind,
    bldgs: &[&BuildingSnap],
    hubs: &[&HubSnap],
) -> Option<(f32, bool)> {
    if let Some(b) = bldgs.iter().find(|b| b.entity == entity) {
        if let Some(&(_, rej_amt)) = b.rejected_resources.iter().find(|(r, _)| *r == res)
            && rej_amt >= 1.0
        {
            return Some((rej_amt, true));
        }
        if b.offers_as_output(res, 1.0) {
            return Some((b.amount(res), false));
        }
        return None;
    }
    if let Some(h) = hubs.iter().find(|h| h.entity == entity) {
        if let Some(&(_, rej_amt)) = h.rejected_resources.iter().find(|(r, _)| *r == res)
            && rej_amt > 0.05
        {
            return Some((rej_amt, true));
        }
        let avail = if res == ResourceKind::Metal {
            h.metal_surplus()
        } else if res == ResourceKind::BatteryPack {
            (h.amount(res) - h.queued_battery_needed - h.battery_outgoing).max(0.0)
        } else {
            h.amount(res)
        };
        if avail >= 1.0 {
            return Some((avail, false));
        }
    }
    None
}

/// Computes per-entity `(transporter_serviced_out, transporter_serviced_in)` resource masks
/// from all active Transport Lines that have at least one assigned Transport Drone.
///
/// For each assigned drone `(faction, line_id, pos, allowed)` on a line, every strictly
/// upstream -> downstream pair `(src, dst)` on that drone's contiguous rail segment marks:
/// - `src.transporter_serviced_out` with every resource that the drone allows, `src` can supply,
///   and `dst` can receive;
/// - `dst.transporter_serviced_in` with the same resource.
pub fn apply_transporter_service_masks(
    lines: &HashMap<(Faction, u64), TransportLineSnap>,
    assigned_drones: &[(Faction, u64, Vec2, ResourceMask)],
    bldgs: &mut [BuildingSnap],
    hubs: &mut [HubSnap],
    sites: &[SiteSnap],
    cfg: &GameConfig,
) {
    let grid = cfg.map.build_grid_size.max(8.0);
    let bldg_idx: HashMap<Entity, usize> = bldgs
        .iter()
        .enumerate()
        .map(|(i, b)| (b.entity, i))
        .collect();
    let hub_idx: HashMap<Entity, usize> = hubs
        .iter()
        .enumerate()
        .map(|(i, h)| (h.entity, i))
        .collect();
    let site_idx: HashMap<Entity, usize> = sites
        .iter()
        .enumerate()
        .map(|(i, s)| (s.entity, i))
        .collect();

    let mut out_masks: HashMap<Entity, ResourceMask> = HashMap::new();
    let mut in_masks: HashMap<Entity, ResourceMask> = HashMap::new();

    for &(faction, line_id, drone_pos, drone_allowed) in assigned_drones {
        if drone_allowed.count() == 0 {
            continue;
        }
        let Some(line) = lines.get(&(faction, line_id)) else {
            continue;
        };
        if line.tiles.is_empty() {
            continue;
        }
        let (_, cur_idx, _) = project_onto_line(&line.tiles, drone_pos, grid);
        let (lo, hi) = contiguous_tile_range(&line.tiles, cur_idx, grid);

        // Precompute (entity, order_rank, supply_mask, receive_mask) for reachable entities
        let mut nodes: Vec<(Entity, f32, ResourceMask, ResourceMask)> = Vec::new();
        for (&entity, conn) in &line.connections {
            if conn.dock_idx < lo || conn.dock_idx > hi {
                continue;
            }
            let mut supply_bits = 0u32;
            let mut recv_bits = 0u32;
            if let Some(&bi) = bldg_idx.get(&entity) {
                let b = &bldgs[bi];
                if b.faction != faction {
                    continue;
                }
                for &res in &ResourceKind::ALL {
                    if !drone_allowed.contains(res) {
                        continue;
                    }
                    if b.can_supply_for_line(res) {
                        supply_bits |= res.bit();
                    }
                    if b.can_receive_for_line(res) {
                        recv_bits |= res.bit();
                    }
                }
            } else if let Some(&hi_idx) = hub_idx.get(&entity) {
                let h = &hubs[hi_idx];
                if h.faction != faction {
                    continue;
                }
                for &res in &ResourceKind::ALL {
                    if !drone_allowed.contains(res) {
                        continue;
                    }
                    if h.can_supply_for_line(res) {
                        supply_bits |= res.bit();
                    }
                    if h.can_receive_for_line(res) {
                        recv_bits |= res.bit();
                    }
                }
            } else if let Some(&si) = site_idx.get(&entity) {
                let s = &sites[si];
                if s.faction != faction || s.cancelled {
                    continue;
                }
                if drone_allowed.contains(ResourceKind::Metal) && s.metal_needed > 0.01 {
                    recv_bits |= ResourceKind::Metal.bit();
                }
            } else {
                continue;
            }
            nodes.push((
                entity,
                conn.order_rank,
                ResourceMask(supply_bits),
                ResourceMask(recv_bits),
            ));
        }

        for &(src_e, srank, src_supply, _) in &nodes {
            if src_supply.0 == 0 {
                continue;
            }
            for &(dst_e, drank, _, dst_recv) in &nodes {
                if srank + 0.01 >= drank || dst_recv.0 == 0 {
                    continue;
                }
                let flow = src_supply.0 & dst_recv.0;
                if flow != 0 {
                    out_masks.entry(src_e).or_insert(ResourceMask::EMPTY).0 |= flow;
                    in_masks.entry(dst_e).or_insert(ResourceMask::EMPTY).0 |= flow;
                }
            }
        }
    }

    for b in bldgs.iter_mut() {
        if let Some(&m) = out_masks.get(&b.entity) {
            b.transporter_serviced_out.0 |= m.0;
        }
        if let Some(&m) = in_masks.get(&b.entity) {
            b.transporter_serviced_in.0 |= m.0;
        }
    }
    for h in hubs.iter_mut() {
        if let Some(&m) = out_masks.get(&h.entity) {
            h.transporter_serviced_out.0 |= m.0;
        }
        if let Some(&m) = in_masks.get(&h.entity) {
            h.transporter_serviced_in.0 |= m.0;
        }
    }
}

/// Picks a strictly **directed (Start -> End)** demand-driven transport job restricted to
/// entities touching the contiguous section of `line` where the drone is currently snapped.
///
/// Resources only flow from upstream sources to downstream consumers (`src.order_rank < dst.order_rank`),
/// enabling clean Warehouse -> Warehouse transfers as well as producer -> consumer chains.
pub fn pick_line_transport_job(
    faction: Faction,
    pos: Vec2,
    inv: &Inventory,
    line: &TransportLineSnap,
    snap: &WorldSnapshot,
    cfg: &GameConfig,
) -> Option<WorkerBehavior> {
    if line.tiles.is_empty() {
        return None;
    }
    let grid = cfg.map.build_grid_size.max(8.0);
    let (_, cur_idx, _) = project_onto_line(&line.tiles, pos, grid);
    let (lo, hi) = contiguous_tile_range(&line.tiles, cur_idx, grid);

    let reachable: HashSet<Entity> = line
        .connections
        .iter()
        .filter_map(|(&e, conn)| (conn.dock_idx >= lo && conn.dock_idx <= hi).then_some(e))
        .collect();

    if reachable.is_empty() {
        return None;
    }

    let sub_bldgs: Vec<&BuildingSnap> = snap
        .bldgs
        .iter()
        .filter(|b| b.faction == faction && reachable.contains(&b.entity))
        .collect();
    let sub_hubs: Vec<&HubSnap> = snap
        .hubs
        .iter()
        .filter(|h| h.faction == faction && reachable.contains(&h.entity))
        .collect();
    let sub_sites: Vec<&SiteSnap> = snap
        .sites
        .iter()
        .filter(|s| s.faction == faction && reachable.contains(&s.entity))
        .collect();

    // Ordered list of all connected entities sorted from Start -> End along the line
    let mut connected: Vec<(Entity, f32)> = reachable
        .iter()
        .filter_map(|&e| line.connections.get(&e).map(|c| (e, c.order_rank)))
        .collect();
    connected.sort_by(|a, b| {
        a.1.total_cmp(&b.1)
            .then_with(|| a.0.index().cmp(&b.0.index()))
    });

    // 0. Deliver any already-carried cargo to the best downstream (or fallback connected) receiver
    //    (prioritizing manually marked removal items first).
    let cur_rank = cur_idx as f32;
    let mut carried_kinds: Vec<ResourceKind> = ResourceKind::ALL
        .into_iter()
        .filter(|&res| inv.amount(res) > 0.05)
        .collect();
    carried_kinds.sort_by_key(|&res| !inv.is_marked_for_removal(res));
    for res in carried_kinds {
        let mut best_dest: Option<(Entity, bool, u8, f32)> = None;
        for &(de, drank) in &connected {
            let Some((tier, _)) = receiver_demand(de, res, &sub_bldgs, &sub_hubs, &sub_sites)
            else {
                continue;
            };
            let is_ahead = drank + 0.01 >= cur_rank;
            let better = match best_dest {
                None => true,
                Some((_, b_ahead, b_tier, b_rank)) => {
                    (is_ahead && !b_ahead)
                        || (is_ahead == b_ahead
                            && (tier < b_tier || (tier == b_tier && drank < b_rank)))
                }
            };
            if better {
                best_dest = Some((de, is_ahead, tier, drank));
            }
        }
        if let Some((dest, _, _, _)) = best_dest {
            return Some(WorkerBehavior::TransportDeliver {
                dest,
                resource: res,
            });
        }
    }

    let cap = inv.free_space();
    if cap < 1.0 {
        return None;
    }

    // 1. Evaluate all strictly upstream -> downstream (source -> dest) pairs for valid demanded resources
    let mut best_job: Option<(u8, f32, WorkerBehavior)> = None;
    for &(src, srank) in &connected {
        for &(dst, drank) in &connected {
            if srank + 0.01 >= drank {
                continue;
            }
            for &res in &ResourceKind::ALL {
                if !inv.accepts(res) {
                    continue;
                }
                let Some((avail, is_evac)) = source_supply(src, res, &sub_bldgs, &sub_hubs) else {
                    continue;
                };
                let Some((recv_tier, space)) =
                    receiver_demand(dst, res, &sub_bldgs, &sub_hubs, &sub_sites)
                else {
                    continue;
                };
                let amt = cap.min(avail).min(space);
                if amt < 0.5 {
                    continue;
                }
                let eff_tier = if is_evac && recv_tier > 1 {
                    1
                } else {
                    recv_tier
                };
                // Tie-break within the same tier by shortest distance from current drone tile,
                // then earliest upstream source.
                let dist_score = (srank - cur_rank).abs() + (drank - srank) * 0.01;
                let better = match &best_job {
                    None => true,
                    Some((b_tier, b_score, _)) => {
                        eff_tier < *b_tier || (eff_tier == *b_tier && dist_score < *b_score)
                    }
                };
                if better {
                    best_job = Some((
                        eff_tier,
                        dist_score,
                        WorkerBehavior::TransportPickup {
                            source: src,
                            dest: dst,
                            resource: res,
                            amount: amt,
                        },
                    ));
                }
            }
        }
    }

    best_job.map(|(_, _, job)| job)
}
