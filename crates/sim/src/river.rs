use bevy::prelude::*;
use rand::RngExt;
use std::collections::{HashMap, HashSet};

use crate::config::GameConfig;
use crate::map::{build_grid_to_world, world_to_build_grid};

const CARDINAL_DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

/// A single procedurally generated snaking river with variable width and optional shallow crossings.
#[derive(Clone, Debug, Default)]
pub struct GeneratedRiver {
    /// All 4-connected build-grid cells belonging to this river.
    pub cells: Vec<(i32, i32)>,
    /// Subset of `cells` that form shallow passable ford crossings.
    pub shallow_crossings: HashSet<(i32, i32)>,
    /// Indices into the input `lakes` slice that this river touches or flows through.
    pub connected_lakes: Vec<usize>,
    /// True if this river spans all the way across the map from North edge to South edge.
    pub divides_map_ns: bool,
}

/// Final merged water feature (standalone lake, standalone river, or seamlessly connected
/// lake+river system) ready to be spawned as a single unified `WaterBody`.
#[derive(Clone, Debug)]
pub struct MergedWaterFeature {
    pub cells: Vec<(i32, i32)>,
    pub shallow_crossings: HashSet<(i32, i32)>,
    pub water_per_tile: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RiverArchetype {
    /// Snakes from North map edge to South map edge (vertical or diagonal), optionally through a lake.
    EdgeToEdgeNS,
    /// Anchors inside a scattered lake and flows outward to a map edge.
    LakeToEdge,
    /// Connects two scattered lakes with a winding inland river channel.
    LakeToLake,
    /// Sweeps diagonally across a flank corner (edge-to-adjacent-edge) without dividing the Hubs.
    DiagonalCornerArc,
}

/// Deterministically generates optional procedural rivers that snake naturally with variable
/// courses and variable widths, optionally connecting seamlessly to scattered lakes and carving
/// 1–2 shallow passable crossings (for dividing rivers, at least 1 crossing is guaranteed so
/// ground armies can always traverse the map).
pub fn generate_procedural_rivers(
    lakes: &[Vec<(i32, i32)>],
    protected_cells: &HashSet<(i32, i32)>,
    keep_clear: &[(Vec2, f32)],
    cfg: &GameConfig,
    rng: &mut impl rand::Rng,
) -> Vec<GeneratedRiver> {
    if !cfg.map.rivers_enabled || cfg.map.rivers_max == 0 || cfg.map.river_spawn_chance <= 0.0 {
        return Vec::new();
    }
    if rng.random_range(0.0_f32..1.0_f32) >= cfg.map.river_spawn_chance {
        return Vec::new();
    }

    let min_r = cfg.map.rivers_min.min(cfg.map.rivers_max);
    let max_r = cfg.map.rivers_max.max(min_r);
    let target_count = if max_r == 0 {
        0
    } else {
        rng.random_range(min_r..=max_r)
    };
    if target_count == 0 {
        return Vec::new();
    }

    let lake_sets: Vec<HashSet<(i32, i32)>> = lakes
        .iter()
        .map(|cells| cells.iter().copied().collect())
        .collect();
    let lake_centers: Vec<Vec2> = lakes
        .iter()
        .map(|cells| {
            if cells.is_empty() {
                Vec2::ZERO
            } else {
                let sum: Vec2 = cells
                    .iter()
                    .map(|&(gx, gy)| build_grid_to_world(gx, gy, cfg))
                    .sum();
                sum / cells.len() as f32
            }
        })
        .collect();

    let mut rivers: Vec<GeneratedRiver> = Vec::with_capacity(target_count);
    let mut used_ns_corridors: Vec<f32> = Vec::new();
    let mut used_lake_starts: HashSet<usize> = HashSet::new();

    for river_idx in 0..target_count {
        let already_divides_ns = rivers.iter().any(|r| r.divides_map_ns);
        for _attempt in 0..10 {
            let archetype = choose_archetype(
                river_idx,
                already_divides_ns,
                lakes.len(),
                &used_lake_starts,
                rng,
            );
            if let Some((river, corridor_x, lake_anchor)) = build_single_river(
                archetype,
                &lake_sets,
                &lake_centers,
                &used_ns_corridors,
                &used_lake_starts,
                protected_cells,
                keep_clear,
                cfg,
                rng,
            ) {
                if let Some(cx) = corridor_x {
                    used_ns_corridors.push(cx);
                }
                if let Some(li) = lake_anchor {
                    used_lake_starts.insert(li);
                }
                rivers.push(river);
                break;
            }
        }
    }

    rivers
}

/// Merges scattered lakes and generated rivers into unified connected `MergedWaterFeature`s
/// whenever a river touches or overlaps a lake (or another river), producing seamless shared
/// shorelines, depth basins, and water reservoirs with zero seam artifacts.
pub fn merge_lakes_and_rivers(
    lakes: Vec<Vec<(i32, i32)>>,
    rivers: Vec<GeneratedRiver>,
    cfg: &GameConfig,
) -> Vec<MergedWaterFeature> {
    let n_lakes = lakes.len();
    let n_total = n_lakes + rivers.len();
    if n_total == 0 {
        return Vec::new();
    }

    let mut parent: Vec<usize> = (0..n_total).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    let union = |parent: &mut [usize], a: usize, b: usize| {
        let ra = find(parent, a);
        let rb = find(parent, b);
        if ra != rb {
            parent[rb] = ra;
        }
    };

    // Map each water cell to its first owning feature index; union any features sharing a cell
    // or touching across a 4-orthogonal edge.
    let mut cell_owner: HashMap<(i32, i32), usize> = HashMap::new();
    for (idx, cells) in lakes.iter().enumerate() {
        for &c in cells {
            if let Some(&other) = cell_owner.get(&c) {
                union(&mut parent, idx, other);
            } else {
                cell_owner.insert(c, idx);
            }
        }
    }
    for (r_idx, river) in rivers.iter().enumerate() {
        let fid = n_lakes + r_idx;
        for &c in &river.cells {
            if let Some(&other) = cell_owner.get(&c) {
                union(&mut parent, fid, other);
            } else {
                cell_owner.insert(c, fid);
            }
            for (dx, dy) in CARDINAL_DIRS {
                if let Some(&other) = cell_owner.get(&(c.0 + dx, c.1 + dy)) {
                    union(&mut parent, fid, other);
                }
            }
        }
    }

    // Group cells by union-find root (preserving deterministic order by smallest root index).
    // Original lake tiles are never turned into shallow crossings even if a river passes through.
    let mut lake_cell_all: HashSet<(i32, i32)> = HashSet::new();
    for cells in &lakes {
        lake_cell_all.extend(cells.iter().copied());
    }

    #[derive(Default)]
    struct MergeAcc {
        seen: HashSet<(i32, i32)>,
        cells: Vec<(i32, i32)>,
        crossings: HashSet<(i32, i32)>,
        has_river: bool,
    }
    let mut groups: HashMap<usize, MergeAcc> = HashMap::new();
    for (idx, cells) in lakes.into_iter().enumerate() {
        let root = find(&mut parent, idx);
        let entry = groups.entry(root).or_default();
        for c in cells {
            if entry.seen.insert(c) {
                entry.cells.push(c);
            }
        }
    }
    for (r_idx, river) in rivers.into_iter().enumerate() {
        let root = find(&mut parent, n_lakes + r_idx);
        let entry = groups.entry(root).or_default();
        entry.has_river = true;
        for c in river.cells {
            if entry.seen.insert(c) {
                entry.cells.push(c);
            }
        }
        for c in river.shallow_crossings {
            if !lake_cell_all.contains(&c) && entry.seen.contains(&c) {
                entry.crossings.insert(c);
            }
        }
    }

    let mut ordered_roots: Vec<usize> = groups.keys().copied().collect();
    ordered_roots.sort_unstable();
    ordered_roots
        .into_iter()
        .filter_map(|root| {
            let acc = groups.remove(&root)?;
            if acc.cells.is_empty() {
                return None;
            }
            let water_per_tile = if acc.has_river {
                cfg.map.river_water_per_tile.max(cfg.map.water_per_tile)
            } else {
                cfg.map.water_per_tile
            };
            Some(MergedWaterFeature {
                cells: acc.cells,
                shallow_crossings: acc.crossings,
                water_per_tile,
            })
        })
        .collect()
}

fn choose_archetype(
    river_idx: usize,
    already_divides_ns: bool,
    lake_count: usize,
    used_lake_starts: &HashSet<usize>,
    rng: &mut impl rand::Rng,
) -> RiverArchetype {
    let available_lakes = lake_count.saturating_sub(used_lake_starts.len());
    let roll: f32 = rng.random_range(0.0..1.0);
    if river_idx == 0 {
        if roll < 0.50 {
            RiverArchetype::EdgeToEdgeNS
        } else if roll < 0.75 && available_lakes >= 1 {
            RiverArchetype::LakeToEdge
        } else if roll < 0.90 && available_lakes >= 2 {
            RiverArchetype::LakeToLake
        } else {
            RiverArchetype::DiagonalCornerArc
        }
    } else if already_divides_ns {
        if roll < 0.45 && available_lakes >= 1 {
            RiverArchetype::LakeToEdge
        } else if roll < 0.72 && available_lakes >= 2 {
            RiverArchetype::LakeToLake
        } else if roll < 0.90 {
            RiverArchetype::DiagonalCornerArc
        } else {
            RiverArchetype::EdgeToEdgeNS
        }
    } else if roll < 0.55 {
        RiverArchetype::EdgeToEdgeNS
    } else if roll < 0.80 && available_lakes >= 1 {
        RiverArchetype::LakeToEdge
    } else {
        RiverArchetype::DiagonalCornerArc
    }
}

#[allow(clippy::too_many_arguments)]
fn build_single_river(
    archetype: RiverArchetype,
    lake_sets: &[HashSet<(i32, i32)>],
    lake_centers: &[Vec2],
    used_ns_corridors: &[f32],
    used_lake_starts: &HashSet<usize>,
    protected_cells: &HashSet<(i32, i32)>,
    keep_clear: &[(Vec2, f32)],
    cfg: &GameConfig,
    rng: &mut impl rand::Rng,
) -> Option<(GeneratedRiver, Option<f32>, Option<usize>)> {
    let g = cfg.map.build_grid_size.max(8.0);
    let hw = cfg.map.width * 0.5;
    let hh = cfg.map.height * 0.5;
    let max_x_span = (crate::map::effective_start_x_offset(cfg) * 0.62)
        .min(hw - 360.0)
        .max(200.0);

    let mut corridor_x: Option<f32> = None;
    let mut lake_anchor_used: Option<usize> = None;
    let mut divides_map_ns = false;

    // 1. Pick anchor endpoints `(start, optional_mid_lake, end)` for this course archetype
    let (start_pt, mid_lake_idx, end_pt): (Vec2, Option<usize>, Vec2) = match archetype {
        RiverArchetype::EdgeToEdgeNS => {
            let mut sx = rng.random_range(-max_x_span..=max_x_span);
            // Keep multiple N-S rivers separated across the battlefield
            for _ in 0..12 {
                if used_ns_corridors
                    .iter()
                    .all(|&ux| (sx - ux).abs() >= 1100.0)
                {
                    break;
                }
                sx = rng.random_range(-max_x_span..=max_x_span);
            }
            let drift = rng.random_range(-1600.0_f32..=1600.0_f32);
            let ex = (sx + drift).clamp(-max_x_span, max_x_span);
            let s = Vec2::new(sx, hh - g * 0.5);
            let e = Vec2::new(ex, -hh + g * 0.5);
            corridor_x = Some((sx + ex) * 0.5);
            divides_map_ns = true;

            // ~60% chance to snake seamlessly through a scattered lake near the course
            let mid_lake = if !lake_centers.is_empty() && rng.random_range(0.0_f32..1.0) < 0.60 {
                lake_centers
                    .iter()
                    .enumerate()
                    .filter(|(_, lc)| {
                        lc.x.abs() <= max_x_span + 300.0
                            && lc.y.abs() <= hh * 0.72
                            && point_to_segment_dist(**lc, s, e) <= 1150.0
                    })
                    .min_by(|(_, a), (_, b)| {
                        point_to_segment_dist(**a, s, e)
                            .total_cmp(&point_to_segment_dist(**b, s, e))
                    })
                    .map(|(i, _)| i)
            } else {
                None
            };
            (s, mid_lake, e)
        }
        RiverArchetype::LakeToEdge => {
            let candidates: Vec<usize> = (0..lake_centers.len())
                .filter(|i| !used_lake_starts.contains(i))
                .collect();
            if candidates.is_empty() {
                return None;
            }
            let li = candidates[rng.random_range(0..candidates.len())];
            let s = lake_centers[li];
            lake_anchor_used = Some(li);

            // Exit to North or South edge (biased toward the closer vertical map edge, or angled)
            let go_north = if s.y.abs() > hh * 0.35 {
                s.y > 0.0
            } else {
                rng.random_range(0u8..2) == 0
            };
            let exit_y = if go_north {
                hh - g * 0.5
            } else {
                -hh + g * 0.5
            };
            let exit_x = (s.x + rng.random_range(-1500.0_f32..=1500.0_f32))
                .clamp(-max_x_span - 240.0, max_x_span + 240.0);
            let e = Vec2::new(exit_x, exit_y);
            if s.distance(e) < 650.0 {
                return None;
            }
            (s, None, e)
        }
        RiverArchetype::LakeToLake => {
            let mut pairs: Vec<(usize, usize)> = Vec::new();
            for i in 0..lake_centers.len() {
                for j in (i + 1)..lake_centers.len() {
                    let d = lake_centers[i].distance(lake_centers[j]);
                    if (650.0..=4500.0).contains(&d) {
                        pairs.push((i, j));
                    }
                }
            }
            if pairs.is_empty() {
                return None;
            }
            let (i, j) = pairs[rng.random_range(0..pairs.len())];
            lake_anchor_used = Some(i);
            (lake_centers[i], None, lake_centers[j])
        }
        RiverArchetype::DiagonalCornerArc => {
            let north = rng.random_range(0u8..2) == 0;
            let east_side = rng.random_range(0u8..2) == 0;
            let edge_y = if north { hh - g * 0.5 } else { -hh + g * 0.5 };
            let start_x = rng.random_range(-max_x_span * 0.7..=max_x_span * 0.7);
            let end_x = if east_side {
                hw - g * 0.5
            } else {
                -hw + g * 0.5
            };
            let end_y = if north {
                rng.random_range(hh * 0.38..=hh * 0.82)
            } else {
                rng.random_range(-hh * 0.82..=-hh * 0.38)
            };
            (Vec2::new(start_x, edge_y), None, Vec2::new(end_x, end_y))
        }
    };

    // 2. Build meandering Catmull-Rom control points (with variable S-bends & Hub avoidance)
    let mut base_anchors: Vec<Vec2> = vec![start_pt];
    if let Some(mi) = mid_lake_idx {
        base_anchors.push(lake_centers[mi]);
    }
    base_anchors.push(end_pt);

    let min_hw = cfg.map.river_half_width_min.max(0.5);
    let max_hw = cfg.map.river_half_width_max.max(min_hw);
    let max_river_rad = max_hw * g;

    let ctrl_pts = build_meander_control_points(&base_anchors, keep_clear, max_river_rad, cfg, rng);
    if ctrl_pts.len() < 3 {
        return None;
    }
    let samples = sample_catmull_rom_polyline(&ctrl_pts, (g * 0.35).max(8.0));
    if samples.len() < 12 {
        return None;
    }

    // Cumulative arc length along the smooth centerline
    let mut arc_s: Vec<f32> = Vec::with_capacity(samples.len());
    arc_s.push(0.0);
    for i in 1..samples.len() {
        let prev = arc_s[i - 1];
        arc_s.push(prev + samples[i - 1].distance(samples[i]));
    }
    let total_len = *arc_s.last().unwrap_or(&0.0);
    if total_len < g * 8.0 {
        return None;
    }

    // 3. Smooth multi-harmonic variable width profile along `t in 0..=1`
    let wf1 = rng.random_range(4.0_f32..=9.5_f32);
    let wp1 = rng.random_range(0.0_f32..std::f32::consts::TAU);
    let wf2 = rng.random_range(10.0_f32..=18.0_f32);
    let wp2 = rng.random_range(0.0_f32..std::f32::consts::TAU);
    let width_bias = rng.random_range(-0.12_f32..=0.12_f32);

    let local_half_width = |idx: usize| -> f32 {
        let t = (arc_s[idx] / total_len).clamp(0.0, 1.0);
        let wave = 0.50 + width_bias + 0.34 * (t * wf1 + wp1).sin() + 0.22 * (t * wf2 + wp2).sin();
        let mut w = min_hw + (max_hw - min_hw) * wave.clamp(0.0, 1.0);
        // Gentle mouth flare when entering/exiting a connected lake
        let p = samples[idx];
        if lake_centers.iter().any(|&lc| p.distance(lc) <= 220.0) {
            w = (w + 0.45).min(max_hw + 0.45);
        }
        w
    };

    // 4. Plan 0–2 shallow crossings along non-lake river segments. When `river_crossings_max > 0`,
    //    dividing N-S rivers guarantee >= 1 crossing; setting `river_crossings_max = 0` allows
    //    fully impassable 0-crossing rivers (for future buildable bridges or custom maps).
    let min_c = if divides_map_ns && cfg.map.river_crossings_max > 0 {
        cfg.map
            .river_crossings_min
            .max(1)
            .min(cfg.map.river_crossings_max)
    } else {
        cfg.map.river_crossings_min.min(cfg.map.river_crossings_max)
    };
    let max_c = cfg.map.river_crossings_max.max(min_c);
    let target_crossings = if max_c == 0 {
        0
    } else {
        rng.random_range(min_c..=max_c)
    };

    let all_lake_cells: HashSet<(i32, i32)> = lake_sets.iter().flatten().copied().collect();
    let crossing_indices = pick_crossing_sample_indices(
        &samples,
        &arc_s,
        total_len,
        target_crossings,
        &all_lake_cells,
        protected_cells,
        keep_clear,
        &local_half_width,
        cfg,
        rng,
    );
    if divides_map_ns && min_c > 0 && crossing_indices.is_empty() {
        // Never emit a dividing map-spanning river without at least one navigable crossing when configured
        return None;
    }

    // 5. Rasterize variable-width river onto build grid (strictly avoiding Hubs & protected nodes)
    let cell_allowed = |cell: (i32, i32)| -> bool {
        if protected_cells.contains(&cell) {
            return false;
        }
        let wpos = build_grid_to_world(cell.0, cell.1, cfg);
        if wpos.x.abs() > hw - g * 0.25 || wpos.y.abs() > hh - g * 0.25 {
            return false;
        }
        keep_clear.iter().all(|&(cp, cr)| wpos.distance(cp) >= cr)
    };

    let mut cell_set: HashSet<(i32, i32)> = HashSet::new();
    let mut cells: Vec<(i32, i32)> = Vec::new();
    let mut push_cell = |c: (i32, i32)| {
        if cell_allowed(c) && cell_set.insert(c) {
            cells.push(c);
        }
    };

    let mut prev_center_cell: Option<(i32, i32)> = None;
    for (i, &p) in samples.iter().enumerate() {
        let cc = world_to_build_grid(p, cfg);
        // Ensure strict 4-orthogonal continuity along the centerline so units can't squeeze through
        // diagonal corners of narrow chutes.
        if let Some(prev) = prev_center_cell {
            let mut cur = prev;
            while cur != cc {
                if (cc.0 - cur.0).abs() >= (cc.1 - cur.1).abs() {
                    cur.0 += (cc.0 - cur.0).signum();
                } else {
                    cur.1 += (cc.1 - cur.1).signum();
                }
                push_cell(cur);
            }
        }
        prev_center_cell = Some(cc);

        // Gently pinch width slightly at crossings so fords read as crisp tactical chokepoints
        let mut r_tiles = local_half_width(i);
        let near_crossing = crossing_indices
            .iter()
            .any(|&ci| (arc_s[i] - arc_s[ci]).abs() <= g * 3.0);
        if near_crossing {
            r_tiles = r_tiles.min((min_hw + max_hw) * 0.55).max(0.85);
        }
        let r_world = r_tiles * g;
        let r_sq = r_world * r_world;
        let span = r_tiles.ceil() as i32 + 1;
        for dy in -span..=span {
            for dx in -span..=span {
                let c = (cc.0 + dx, cc.1 + dy);
                let wpos = build_grid_to_world(c.0, c.1, cfg);
                if wpos.distance_squared(p) <= r_sq {
                    push_cell(c);
                }
            }
        }
    }

    // Fill 1-tile enclosed dry pinholes inside the river
    let mut holes: Vec<(i32, i32)> = Vec::new();
    let mut checked: HashSet<(i32, i32)> = HashSet::new();
    for &(cx, cy) in &cells {
        for (dx, dy) in CARDINAL_DIRS {
            let nb = (cx + dx, cy + dy);
            if checked.insert(nb)
                && !cell_set.contains(&nb)
                && cell_allowed(nb)
                && CARDINAL_DIRS
                    .iter()
                    .all(|&(ox, oy)| cell_set.contains(&(nb.0 + ox, nb.1 + oy)))
            {
                holes.push(nb);
            }
        }
    }
    for hole in holes {
        if cell_set.insert(hole) {
            cells.push(hole);
        }
    }

    if cells.len() < 16 {
        return None;
    }

    // 6. Stamp shallow crossings across the full river channel at each selected `crossing_indices`
    let cross_half_len = (cfg.map.river_crossing_length_tiles.max(2) as f32 * 0.5) * g;
    let mut shallow_crossings: HashSet<(i32, i32)> = HashSet::new();
    for &ci in &crossing_indices {
        let p = samples[ci];
        let p_prev = samples[ci.saturating_sub(2)];
        let p_next = samples[(ci + 2).min(samples.len() - 1)];
        let tang = (p_next - p_prev).normalize_or_zero();
        if tang.length_squared() < 0.001 {
            continue;
        }
        let perp = Vec2::new(-tang.y, tang.x);
        let max_perp = (local_half_width(ci) + 2.0) * g;
        for &c in &cells {
            if all_lake_cells.contains(&c) {
                continue;
            }
            let w = build_grid_to_world(c.0, c.1, cfg);
            let rel = w - p;
            if rel.dot(tang).abs() <= cross_half_len && rel.dot(perp).abs() <= max_perp {
                shallow_crossings.insert(c);
            }
        }
    }

    if divides_map_ns && shallow_crossings.is_empty() {
        return None;
    }

    // 7. Record all scattered lakes touched or overlapped by this river
    let mut connected_lakes: Vec<usize> = Vec::new();
    for (li, lset) in lake_sets.iter().enumerate() {
        let touches = cells.iter().any(|&c| {
            lset.contains(&c)
                || CARDINAL_DIRS
                    .iter()
                    .any(|&(dx, dy)| lset.contains(&(c.0 + dx, c.1 + dy)))
        });
        if touches {
            connected_lakes.push(li);
        }
    }

    Some((
        GeneratedRiver {
            cells,
            shallow_crossings,
            connected_lakes,
            divides_map_ns,
        },
        corridor_x,
        lake_anchor_used,
    ))
}

fn build_meander_control_points(
    anchors: &[Vec2],
    keep_clear: &[(Vec2, f32)],
    max_river_rad: f32,
    cfg: &GameConfig,
    rng: &mut impl rand::Rng,
) -> Vec<Vec2> {
    let g = cfg.map.build_grid_size.max(8.0);
    let hw = cfg.map.width * 0.5 - g * 0.5;
    let hh = cfg.map.height * 0.5 - g * 0.5;
    let mut pts: Vec<Vec2> = Vec::new();

    for seg in anchors.windows(2) {
        let a = seg[0];
        let b = seg[1];
        let chord = b - a;
        let len = chord.length();
        if len < g * 4.0 {
            continue;
        }
        let dir = chord / len;
        let perp = Vec2::new(-dir.y, dir.x);
        let sub_segs = ((len / 720.0).round() as usize).clamp(4, 8);
        let freq1 = rng.random_range(1.6_f32..=3.2_f32) * std::f32::consts::PI;
        let phase1 = rng.random_range(0.0_f32..std::f32::consts::TAU);
        let amp1 = rng.random_range(220.0_f32..=520.0_f32).min(len * 0.24);
        let freq2 = freq1 * rng.random_range(1.8_f32..=2.4_f32);
        let phase2 = rng.random_range(0.0_f32..std::f32::consts::TAU);
        let amp2 = amp1 * 0.28;

        for k in 0..sub_segs {
            if !pts.is_empty() && k == 0 {
                continue;
            }
            let u = k as f32 / sub_segs as f32;
            let envelope = (u * std::f32::consts::PI).sin();
            let offset = if k == 0 {
                0.0
            } else {
                let wave = (u * freq1 + phase1).sin() * amp1
                    + (u * freq2 + phase2).sin() * amp2
                    + rng.random_range(-75.0_f32..=75.0_f32);
                wave * envelope
            };
            let mut p = a.lerp(b, u) + perp * offset;
            // Gently deflect interior bends away from Hub keep-clear zones
            if k > 0 {
                for &(cp, cr) in keep_clear {
                    let safe_r = cr + max_river_rad + 80.0;
                    let delta = p - cp;
                    let d = delta.length();
                    if d < safe_r {
                        let push_dir = if d > 1.0 { delta / d } else { perp };
                        p = cp + push_dir * safe_r;
                    }
                }
                p.x = p.x.clamp(-hw, hw);
                p.y = p.y.clamp(-hh, hh);
            }
            pts.push(p);
        }
    }
    if let Some(&last) = anchors.last() {
        pts.push(last);
    }
    pts
}

/// Evaluates a uniform centripetal-style Catmull-Rom spline along `ctrl`, returning densely
/// spaced world points approximately `step_world` apart.
fn sample_catmull_rom_polyline(ctrl: &[Vec2], step_world: f32) -> Vec<Vec2> {
    if ctrl.len() < 2 {
        return ctrl.to_vec();
    }
    let mut out = Vec::new();
    let n = ctrl.len();
    for i in 0..(n - 1) {
        let p0 = if i == 0 {
            ctrl[0] + (ctrl[0] - ctrl[1])
        } else {
            ctrl[i - 1]
        };
        let p1 = ctrl[i];
        let p2 = ctrl[i + 1];
        let p3 = if i + 2 >= n {
            ctrl[n - 1] + (ctrl[n - 1] - ctrl[n - 2])
        } else {
            ctrl[i + 2]
        };
        let seg_len = p1.distance(p2).max(step_world);
        let steps = ((seg_len / step_world).ceil() as usize).clamp(4, 128);
        for s in 0..steps {
            if i > 0 && s == 0 {
                continue;
            }
            let t = s as f32 / steps as f32;
            let t2 = t * t;
            let t3 = t2 * t;
            let pt = 0.5
                * ((2.0 * p1)
                    + (-p0 + p2) * t
                    + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
                    + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3);
            out.push(pt);
        }
    }
    out.push(*ctrl.last().unwrap());
    out
}

#[allow(clippy::too_many_arguments)]
fn pick_crossing_sample_indices(
    samples: &[Vec2],
    arc_s: &[f32],
    total_len: f32,
    count: usize,
    all_lake_cells: &HashSet<(i32, i32)>,
    protected_cells: &HashSet<(i32, i32)>,
    keep_clear: &[(Vec2, f32)],
    local_half_width: &impl Fn(usize) -> f32,
    cfg: &GameConfig,
    rng: &mut impl rand::Rng,
) -> Vec<usize> {
    if count == 0 || samples.len() < 12 || total_len <= 1.0 {
        return Vec::new();
    }
    let g = cfg.map.build_grid_size.max(8.0);
    let edge_margin = 260.0_f32
        .min(cfg.map.width * 0.12)
        .min(cfg.map.height * 0.12);
    let hw = cfg.map.width * 0.5 - edge_margin;
    let hh = cfg.map.height * 0.5 - edge_margin;

    let targets: Vec<f32> = if count == 1 {
        vec![rng.random_range(0.30_f32..=0.70_f32)]
    } else {
        let mut ts = Vec::with_capacity(count);
        for k in 0..count {
            let lo = (k as f32 + 0.18) / count as f32;
            let hi = (k as f32 + 0.82) / count as f32;
            ts.push(rng.random_range(lo.clamp(0.16, 0.84)..=hi.clamp(0.16, 0.84)));
        }
        ts
    };

    let idx_at_t = |t: f32| -> usize {
        let target_s = t.clamp(0.05, 0.95) * total_len;
        arc_s
            .binary_search_by(|s| s.total_cmp(&target_s))
            .unwrap_or_else(|i| i)
            .clamp(2, samples.len() - 3)
    };

    let is_valid_crossing_idx = |ci: usize, chosen: &[usize]| -> bool {
        let p = samples[ci];
        if p.x.abs() > hw || p.y.abs() > hh {
            return false;
        }
        if keep_clear
            .iter()
            .any(|&(cp, cr)| p.distance(cp) < cr + 60.0)
        {
            return false;
        }
        if chosen
            .iter()
            .any(|&other| (arc_s[ci] - arc_s[other]).abs() < (total_len * 0.22).max(320.0))
        {
            return false;
        }
        let c = world_to_build_grid(p, cfg);
        if all_lake_cells.contains(&c) || protected_cells.contains(&c) {
            return false;
        }
        // Check that both dry banks flanking the ford are clear of lakes and inside the map
        let tang = (samples[(ci + 2).min(samples.len() - 1)] - samples[ci.saturating_sub(2)])
            .normalize_or_zero();
        if tang.length_squared() < 0.001 {
            return false;
        }
        let perp = Vec2::new(-tang.y, tang.x);
        let bank_dist = (local_half_width(ci) + 2.2) * g;
        for sign in [-1.0_f32, 1.0_f32] {
            let bp = p + perp * (sign * bank_dist);
            if bp.x.abs() > cfg.map.width * 0.5 - g * 2.0
                || bp.y.abs() > cfg.map.height * 0.5 - g * 2.0
            {
                return false;
            }
            let bc = world_to_build_grid(bp, cfg);
            if all_lake_cells.contains(&bc) {
                return false;
            }
        }
        true
    };

    let mut chosen: Vec<usize> = Vec::with_capacity(count);
    for t0 in targets {
        for delta in [0.0_f32, 0.04, -0.04, 0.09, -0.09, 0.15, -0.15, 0.22, -0.22] {
            let t = t0 + delta;
            if !(0.10..=0.90).contains(&t) {
                continue;
            }
            let ci = idx_at_t(t);
            if is_valid_crossing_idx(ci, &chosen) {
                chosen.push(ci);
                break;
            }
        }
    }
    chosen
}

fn point_to_segment_dist(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let len_sq = ab.length_squared();
    let t = if len_sq > 0.0001 {
        ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    p.distance(a + ab * t)
}
