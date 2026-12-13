use bevy::prelude::*;
use std::collections::{HashMap, HashSet, VecDeque};

use crate::config::GameConfig;
use crate::enemy_ai::economy::AiWorldEval;
use crate::enemy_ai::{EnemyAiBuildingQuery, EnemyAiNodes, EnemyAiSiteQuery};
use crate::fog::FogOfWar;
use crate::map::{
    build_grid_to_world, clamp_to_map, overlaps_box_footprint, spawn_pipe_site,
    spawn_power_pole_site, world_to_build_grid,
};
use crate::types::*;
use crate::water::footprint_grid_cells;

/// Finds the best valid 1x2 shoreline `(land_cell, water_cell, body_id)` for a Red `WaterPump`
/// closest to `hub_pos` on revealed active water tiles.
pub(crate) fn find_red_water_pump_spot(
    hub_pos: Vec2,
    fog: &FogOfWar,
    eval: &AiWorldEval,
    nodes: &EnemyAiNodes,
    cfg: &GameConfig,
) -> Option<WaterPumpState> {
    const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    let g = cfg.map.build_grid_size.max(8.0);
    let tile_half = Vec2::splat(g * 0.5);

    let mut water_map: HashMap<(i32, i32), u32> = HashMap::new();
    for (_, w) in nodes.water_q.iter() {
        if w.remaining > WATER_DRY_EPS {
            water_map.insert(w.cell, w.body_id);
        }
    }

    let mut best: Option<(WaterPumpState, f32)> = None;
    for (wtf, w) in nodes.water_q.iter() {
        if w.remaining <= WATER_DRY_EPS {
            continue;
        }
        let wpos = wtf.translation.truncate();
        if !fog.is_revealed(Faction::Red, wpos) {
            continue;
        }
        for (dx, dy) in DIRS {
            let land_cell = (w.cell.0 + dx, w.cell.1 + dy);
            if water_map.contains_key(&land_cell) {
                continue;
            }
            let lpos = build_grid_to_world(land_cell.0, land_cell.1, cfg);
            // Land cell must not overlap any existing building, site, hub, ore, scrap, forest, or water
            let land_blocked = overlaps_box_footprint(
                lpos,
                tile_half,
                eval.occupied_circles.iter().copied(),
                eval.occupied_boxes.iter().copied(),
            );
            if land_blocked {
                continue;
            }
            // Water cell must not overlap any existing non-water building/pump
            let water_blocked = eval.occupied_boxes.iter().any(|&(bp, bhalf)| {
                // Skip the water tile's own box entry
                if (bp - wpos).length_squared() < 1.0 && (bhalf - tile_half).length_squared() < 1.0
                {
                    return false;
                }
                (wpos.x - bp.x).abs() < tile_half.x + bhalf.x - 0.5
                    && (wpos.y - bp.y).abs() < tile_half.y + bhalf.y - 0.5
            });
            if water_blocked {
                continue;
            }
            let dist = lpos.distance(hub_pos);
            if best.is_none_or(|(_, bd)| dist < bd) {
                best = Some((WaterPumpState::new(land_cell, w.cell, w.body_id), dist));
            }
        }
    }
    best.map(|(p, _)| p)
}

/// Ensures every Red `PowerPlant` (completed or queued) has a continuous orthogonal Pipe path
/// connecting it to a Red `WaterPump`, queueing only missing Pipe cells via bounded BFS.
#[allow(clippy::too_many_arguments)]
pub(crate) fn queue_missing_red_pipes(
    commands: &mut Commands,
    cfg: &GameConfig,
    queue_counter: &mut BuildQueueCounter,
    eval: &AiWorldEval,
    nodes: &EnemyAiNodes,
    bldgs_q: &EnemyAiBuildingQuery,
    sites_q: &EnemyAiSiteQuery,
) {
    if eval.water_pumps.is_empty() || eval.power_plants.is_empty() {
        return;
    }
    const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    let g = cfg.map.build_grid_size.max(8.0);
    let tile_half = Vec2::splat(g * 0.5);

    // Collect existing + queued Red pipe cells
    let mut existing_pipes: HashSet<(i32, i32)> = HashSet::new();
    for (_, f, b, tf, _, _, _, _, _, _, pipe_opt, _) in bldgs_q.iter() {
        if *f == Faction::Red && b.kind == BuildingKind::Pipe {
            let cell = pipe_opt
                .map(|p| p.cell)
                .unwrap_or_else(|| world_to_build_grid(tf.translation.truncate(), cfg));
            existing_pipes.insert(cell);
        }
    }
    for (f, tf, s, _, _, pipe_opt, _) in sites_q.iter() {
        if *f == Faction::Red && !s.cancelled && s.kind == BuildingKind::Pipe {
            let cell = pipe_opt
                .map(|p| p.cell)
                .unwrap_or_else(|| world_to_build_grid(tf.translation.truncate(), cfg));
            existing_pipes.insert(cell);
        }
    }

    // Collect Red PowerPlant footprints (completed + queued)
    let mut plant_footprints: Vec<(Vec2, Vec<(i32, i32)>)> = Vec::new();
    for (_, f, b, tf, _, _, _, _, half_opt, _, _, _) in bldgs_q.iter() {
        if *f == Faction::Red && b.kind == BuildingKind::PowerPlant {
            let pos = tf.translation.truncate();
            let half = half_opt
                .map(|h| h.0)
                .unwrap_or_else(|| b.kind.half_extents(cfg));
            plant_footprints.push((pos, footprint_grid_cells(pos, half, cfg)));
        }
    }
    for (f, tf, s, half_opt, _, _, _) in sites_q.iter() {
        if *f == Faction::Red && !s.cancelled && s.kind == BuildingKind::PowerPlant {
            let pos = tf.translation.truncate();
            let half = half_opt
                .map(|h| h.0)
                .unwrap_or_else(|| s.kind.half_extents(cfg));
            plant_footprints.push((pos, footprint_grid_cells(pos, half, cfg)));
        }
    }
    if plant_footprints.is_empty() {
        return;
    }

    // Collect solid grid cells where pipes cannot be placed (water, non-pipe buildings/sites, nodes)
    let mut water_set: HashSet<(i32, i32)> = HashSet::new();
    for (_, w) in nodes.water_q.iter() {
        if w.remaining > WATER_DRY_EPS {
            water_set.insert(w.cell);
        }
    }
    let is_pipe_blocked = |cell: (i32, i32)| -> bool {
        if existing_pipes.contains(&cell) {
            return false;
        }
        if water_set.contains(&cell) {
            return true;
        }
        let pos = build_grid_to_world(cell.0, cell.1, cfg);
        overlaps_box_footprint(
            pos,
            tile_half,
            eval.occupied_circles.iter().copied(),
            eval.occupied_boxes.iter().copied(),
        )
    };

    // BFS over existing_pipes from all Red WaterPumps to see which plants are already connected
    let mut pump_reach_pipes: HashSet<(i32, i32)> = HashSet::new();
    let mut pump_cells: HashSet<(i32, i32)> = HashSet::new();
    let mut pq = VecDeque::new();
    for &(_, lcell) in &eval.water_pumps {
        pump_cells.insert(lcell);
        for (dx, dy) in DIRS {
            let nb = (lcell.0 + dx, lcell.1 + dy);
            if existing_pipes.contains(&nb) && pump_reach_pipes.insert(nb) {
                pq.push_back(nb);
            }
        }
    }
    while let Some(c) = pq.pop_front() {
        for (dx, dy) in DIRS {
            let nb = (c.0 + dx, c.1 + dy);
            if existing_pipes.contains(&nb) && pump_reach_pipes.insert(nb) {
                pq.push_back(nb);
            }
        }
    }

    for (plant_pos, pcells) in &plant_footprints {
        let plant_pos = *plant_pos;
        let already_connected = pcells.iter().any(|&pc| {
            DIRS.iter().any(|&(dx, dy)| {
                let nb = (pc.0 + dx, pc.1 + dy);
                pump_reach_pipes.contains(&nb) || pump_cells.contains(&nb)
            })
        });
        if already_connected {
            continue;
        }

        // Start cells: all valid free/existing-pipe cells adjacent to the nearest WaterPump
        let Some(&(_, pump_cell)) = eval
            .water_pumps
            .iter()
            .min_by(|a, b| plant_pos.distance(a.0).total_cmp(&plant_pos.distance(b.0)))
        else {
            continue;
        };

        let mut goal_cells: HashSet<(i32, i32)> = HashSet::new();
        for &pc in pcells {
            for (dx, dy) in DIRS {
                let nb = (pc.0 + dx, pc.1 + dy);
                if !is_pipe_blocked(nb) {
                    goal_cells.insert(nb);
                }
            }
        }
        if goal_cells.is_empty() {
            continue;
        }

        let mut came_from: HashMap<(i32, i32), Option<(i32, i32)>> = HashMap::new();
        let mut q: VecDeque<(i32, i32)> = VecDeque::new();
        for (dx, dy) in DIRS {
            let nb = (pump_cell.0 + dx, pump_cell.1 + dy);
            if !is_pipe_blocked(nb) && !came_from.contains_key(&nb) {
                came_from.insert(nb, None);
                q.push_back(nb);
            }
        }

        let mut found_goal: Option<(i32, i32)> = None;
        let mut expanded = 0usize;
        while let Some(cur) = q.pop_front() {
            if goal_cells.contains(&cur) {
                found_goal = Some(cur);
                break;
            }
            expanded += 1;
            if expanded > 450 {
                break;
            }
            for (dx, dy) in DIRS {
                let nb = (cur.0 + dx, cur.1 + dy);
                if came_from.contains_key(&nb) {
                    continue;
                }
                if (nb.0 - pump_cell.0).abs() > 28 || (nb.1 - pump_cell.1).abs() > 28 {
                    continue;
                }
                if !is_pipe_blocked(nb) {
                    came_from.insert(nb, Some(cur));
                    q.push_back(nb);
                }
            }
        }

        if let Some(mut cur) = found_goal {
            let mut path = Vec::new();
            loop {
                path.push(cur);
                match came_from.get(&cur).copied().flatten() {
                    Some(prev) => cur = prev,
                    None => break,
                }
            }
            path.reverse();
            for cell in path {
                if existing_pipes.insert(cell) {
                    spawn_pipe_site(commands, cfg, queue_counter, Faction::Red, cell);
                }
            }
            // Queue pipes for one disconnected PowerPlant per AI decision tick
            return;
        }
    }

    // Also connect any extra WaterPump that isn't yet joined to the plant pipe network
    // (e.g. a 2nd WaterPump added when 4+ PowerPlants exceed a single pump's flow rate).
    let mut plant_reach_pipes: HashSet<(i32, i32)> = HashSet::new();
    let mut plant_cell_set: HashSet<(i32, i32)> = HashSet::new();
    let mut plq = VecDeque::new();
    for (_, pcells) in &plant_footprints {
        for &pc in pcells {
            plant_cell_set.insert(pc);
            for (dx, dy) in DIRS {
                let nb = (pc.0 + dx, pc.1 + dy);
                if existing_pipes.contains(&nb) && plant_reach_pipes.insert(nb) {
                    plq.push_back(nb);
                }
            }
        }
    }
    while let Some(c) = plq.pop_front() {
        for (dx, dy) in DIRS {
            let nb = (c.0 + dx, c.1 + dy);
            if existing_pipes.contains(&nb) && plant_reach_pipes.insert(nb) {
                plq.push_back(nb);
            }
        }
    }

    for &(pump_pos, pump_cell) in &eval.water_pumps {
        let pump_connected = DIRS.iter().any(|&(dx, dy)| {
            let nb = (pump_cell.0 + dx, pump_cell.1 + dy);
            plant_reach_pipes.contains(&nb) || plant_cell_set.contains(&nb)
        });
        if pump_connected {
            continue;
        }

        let mut goal_cells: HashSet<(i32, i32)> = plant_reach_pipes.clone();
        for (_, pcells) in &plant_footprints {
            for &pc in pcells {
                for (dx, dy) in DIRS {
                    let nb = (pc.0 + dx, pc.1 + dy);
                    if !is_pipe_blocked(nb) {
                        goal_cells.insert(nb);
                    }
                }
            }
        }
        if goal_cells.is_empty() {
            continue;
        }

        let _ = pump_pos;
        let mut came_from: HashMap<(i32, i32), Option<(i32, i32)>> = HashMap::new();
        let mut q: VecDeque<(i32, i32)> = VecDeque::new();
        for (dx, dy) in DIRS {
            let nb = (pump_cell.0 + dx, pump_cell.1 + dy);
            if !is_pipe_blocked(nb) && !came_from.contains_key(&nb) {
                came_from.insert(nb, None);
                q.push_back(nb);
            }
        }

        let mut found_goal: Option<(i32, i32)> = None;
        let mut expanded = 0usize;
        while let Some(cur) = q.pop_front() {
            if goal_cells.contains(&cur) {
                found_goal = Some(cur);
                break;
            }
            expanded += 1;
            if expanded > 450 {
                break;
            }
            for (dx, dy) in DIRS {
                let nb = (cur.0 + dx, cur.1 + dy);
                if came_from.contains_key(&nb) {
                    continue;
                }
                if (nb.0 - pump_cell.0).abs() > 28 || (nb.1 - pump_cell.1).abs() > 28 {
                    continue;
                }
                if !is_pipe_blocked(nb) {
                    came_from.insert(nb, Some(cur));
                    q.push_back(nb);
                }
            }
        }

        if let Some(mut cur) = found_goal {
            let mut path = Vec::new();
            loop {
                path.push(cur);
                match came_from.get(&cur).copied().flatten() {
                    Some(prev) => cur = prev,
                    None => break,
                }
            }
            path.reverse();
            for cell in path {
                if existing_pipes.insert(cell) {
                    spawn_pipe_site(commands, cfg, queue_counter, Faction::Red, cell);
                }
            }
            return;
        }
    }
}

/// Places one Red `PowerPole` chained within `wire_max_distance` from an existing Red PowerPlant
/// or PowerPole toward the nearest uncovered powered building (or opening base anchor).
pub(crate) fn queue_red_power_pole(
    commands: &mut Commands,
    cfg: &GameConfig,
    queue_counter: &mut BuildQueueCounter,
    eval: &AiWorldEval,
    bldgs_q: &mut EnemyAiBuildingQuery,
    sites_q: &mut EnemyAiSiteQuery,
) {
    if eval.power_plants.is_empty() {
        return;
    }
    let wire_max = cfg.buildings.power_pole.wire_max_distance.max(80.0);
    let pole_half = BuildingKind::PowerPole.half_extents(cfg);

    let target = eval
        .uncovered_powered_positions
        .first()
        .copied()
        .or_else(|| {
            eval.nearest_resource_pos
                .map(|rp| eval.hub_pos.lerp(rp, 0.45))
        })
        .unwrap_or(eval.hub_pos + Vec2::new(-110.0, 0.0));

    // Anchor candidates:
    // - For the very first PowerPole, anchor from the nearest Red PowerPlant (auto-wired by distance).
    // - Once at least one PowerPole exists, ALWAYS anchor from existing Red PowerPoles so every
    //   new pole extends a single unified electrical tree (never creating an isolated PowerPlant island!).
    struct PoleAnchor {
        pos: Vec2,
        pole_cell: Option<(i32, i32)>,
        dist: f32,
    }
    let mut best_anchor: Option<PoleAnchor> = None;
    if eval.power_poles.is_empty() {
        for &pp in &eval.power_plants {
            let d = pp.distance(target);
            if best_anchor.as_ref().is_none_or(|b| d < b.dist) {
                best_anchor = Some(PoleAnchor {
                    pos: pp,
                    pole_cell: None,
                    dist: d,
                });
            }
        }
    } else {
        for &(pole_pos, pole_cell) in &eval.power_poles {
            let d = pole_pos.distance(target);
            if best_anchor.as_ref().is_none_or(|b| d < b.dist) {
                best_anchor = Some(PoleAnchor {
                    pos: pole_pos,
                    pole_cell: Some(pole_cell),
                    dist: d,
                });
            }
        }
    }
    let Some(PoleAnchor {
        pos: anchor_pos,
        pole_cell: anchor_pole_cell,
        dist: dist_to_target,
    }) = best_anchor
    else {
        return;
    };

    let desired_pos = if dist_to_target <= wire_max * 0.84 {
        target
    } else {
        let dir = (target - anchor_pos).normalize_or_zero();
        anchor_pos + dir * (wire_max * 0.80)
    };
    let clamped = clamp_to_map(desired_pos, cfg, 80.0);
    let base_cell = world_to_build_grid(clamped, cfg);

    // Search expanding rings around `base_cell` for an unobstructed cell strictly within `wire_max`
    let mut chosen: Option<(i32, i32)> = None;
    'search: for ring in 0..=6i32 {
        let mut ring_best: Option<((i32, i32), f32)> = None;
        for dx in -ring..=ring {
            for dy in -ring..=ring {
                if dx.abs().max(dy.abs()) != ring {
                    continue;
                }
                let cell = (base_cell.0 + dx, base_cell.1 + dy);
                if anchor_pole_cell == Some(cell) {
                    continue;
                }
                let pos = build_grid_to_world(cell.0, cell.1, cfg);
                if pos.distance(anchor_pos) > wire_max - 8.0 {
                    continue;
                }
                let blocked = overlaps_box_footprint(
                    pos,
                    pole_half,
                    eval.occupied_circles.iter().copied(),
                    eval.occupied_boxes.iter().copied(),
                );
                if !blocked {
                    let score = pos.distance(target);
                    if ring_best.is_none_or(|(_, bs)| score < bs) {
                        ring_best = Some((cell, score));
                    }
                }
            }
        }
        if let Some((cell, _)) = ring_best {
            chosen = Some(cell);
            break 'search;
        }
    }

    let Some(new_cell) = chosen else {
        return;
    };

    let new_pos = build_grid_to_world(new_cell.0, new_cell.1, cfg);
    let mut links = Vec::new();
    if let Some(prev_cell) = anchor_pole_cell {
        links.push(prev_cell);
    }
    // Also bridge to the nearest existing Red PowerPole within wire_max so multiple PowerPlants
    // share one unified electrical grid instead of forming isolated islands.
    if let Some((_, bridge_cell)) = eval
        .power_poles
        .iter()
        .copied()
        .filter(|&(pp, pc)| {
            pc != new_cell && !links.contains(&pc) && pp.distance(new_pos) <= wire_max - 8.0
        })
        .min_by(|a, b| new_pos.distance(a.0).total_cmp(&new_pos.distance(b.0)))
    {
        links.push(bridge_cell);
    }

    if !links.is_empty() {
        for (_, f, b, _, _, _, _, _, _, _, _, pole_opt) in bldgs_q.iter_mut() {
            if *f == Faction::Red
                && b.kind == BuildingKind::PowerPole
                && let Some(mut pn) = pole_opt
                && links.contains(&pn.cell)
            {
                pn.add_link(new_cell);
            }
        }
        for (f, _, s, _, _, _, pole_opt) in sites_q.iter_mut() {
            if *f == Faction::Red
                && s.kind == BuildingKind::PowerPole
                && let Some(mut pn) = pole_opt
                && links.contains(&pn.cell)
            {
                pn.add_link(new_cell);
            }
        }
    }

    spawn_power_pole_site(
        commands,
        cfg,
        queue_counter,
        Faction::Red,
        PowerPoleNode::new(new_cell, links),
    );
}
