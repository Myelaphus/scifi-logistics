use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

use sim::battle_groups::{
    BattleGroupMember, BattleGroupsState, ResolvedSectorLine, is_sector_known_majority_lake,
    is_valid_retreat_sector, sector_cell_center, sector_cell_for_pos, sector_cell_size,
    sector_grid_dims,
};
use sim::config::GameConfig;
use sim::flight::{can_reach_surveil_target, effective_surveil_power, resolve_aerial_return_pos};
use sim::fluids::{NetFluid, PipeFluidPreview, fixed_building_fluid, resolve_pumpjack_placement};
use sim::fog::FogOfWar;
use sim::map::{
    build_grid_to_world, build_road_cells, build_transport_line_cells,
    compute_best_road_chunk_segment, compute_best_transport_line_segment, compute_trench_line,
    expand_road_chunk_cells, is_trench_cell_blocked, overlaps_box_footprint, snap_building_to_grid,
    snap_cell_to_road_chunk, snap_to_build_grid, world_to_build_grid,
};
use sim::nav::{FactionNavGrids, NavGrid};
use sim::perf::{PerfCollector, PerfScope};
use sim::territory::TerritoryState;
use sim::types::*;
use sim::water::{footprint_grid_cells, resolve_water_pump_placement};

use crate::visuals::{FactionColors, fluid_color};
use crate::{
    PlayerControl, RightMenu, SectorAssignMode, TransportLineEndpoints, TransportLineExtendEnd,
};

pub struct RenderOverlayPlugin;

impl Plugin for RenderOverlayPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (draw_world_overlays, draw_aerial_flight_and_surveil_overlays),
        );
    }
}

type RenderBuildingQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static BodyRadius,
        &'static Health,
        &'static PowerStatus,
        Option<&'static DemolitionOrder>,
        Option<&'static TrenchState>,
        Option<&'static ProductionPaused>,
        Option<&'static FactoryState>,
        Option<&'static TransportLineTile>,
    ),
>;

type RenderSiteQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Transform,
        &'static BodyRadius,
        &'static ConstructionSite,
        Option<&'static BodyHalfExtents>,
        Option<&'static TransportLineTile>,
        Option<&'static PipeTile>,
        Option<&'static PowerPoleNode>,
    ),
>;

type RenderDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static BodyRadius,
        &'static Health,
        (Option<&'static Power>, Option<&'static Fuel>),
        Option<&'static HubState>,
        Option<&'static CombatUnit>,
        Option<&'static WorkerTask>,
        Option<&'static ProductionPaused>,
        Option<&'static TransportAssignment>,
        Option<&'static MinerAssignment>,
        Option<&'static RecyclingAssignment>,
        (
            Option<&'static FluidStorage>,
            Has<OverCapDisabled>,
            Option<&'static BattleGroupMember>,
            Has<EmbarkedIn>,
            Option<&'static TroopCarrier>,
            Option<&'static EmbarkedTroops>,
            Option<&'static MountedWeapon>,
        ),
    ),
>;

type RenderBuildingExtrasQuery<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static BodyHalfExtents>,
        Option<&'static WaterPumpState>,
        Option<&'static PipeTile>,
        Option<&'static PowerPlantState>,
        Option<&'static PowerPoleNode>,
        Option<&'static RecyclingPlantState>,
        (
            Option<&'static PumpjackState>,
            Option<&'static FluidStorage>,
            Option<&'static OilRefineryState>,
            Option<&'static ChemicalPlantState>,
            Option<&'static FuelingStationState>,
            Option<&'static LaunchStationState>,
            Option<&'static DroneCenterState>,
        ),
    ),
    With<Building>,
>;

#[derive(SystemParam)]
struct RenderWorldNodes<'w, 's> {
    ores_q: Query<'w, 's, (Entity, &'static Transform, &'static OreDeposit)>,
    scraps_q: Query<'w, 's, (Entity, &'static Transform, &'static ScrapHeap)>,
    forests_q: Query<'w, 's, (Entity, &'static Transform, &'static ForestTile)>,
    waters_q: Query<'w, 's, (Entity, &'static Transform, &'static WaterTile)>,
    oil_wells_q: Query<'w, 's, (Entity, &'static Transform, &'static OilWell)>,
    oil_reservoirs: Res<'w, OilReservoirs>,
    piles_q: Query<
        'w,
        's,
        (
            Entity,
            &'static Transform,
            &'static BodyRadius,
            &'static ResourcePile,
        ),
    >,
    bldg_extras_q: RenderBuildingExtrasQuery<'w, 's>,
    pipe_net: Res<'w, PipeNetworkState>,
    terrain: Option<Res<'w, sim::cliffs::TerrainElevation>>,
    faction_nav: Option<Res<'w, FactionNavGrids>>,
    camera_q: Query<'w, 's, (&'static GlobalTransform, &'static Projection), With<Camera2d>>,
    perf: Option<Res<'w, PerfCollector>>,
}

/// World-space 2D camera AABB and orthographic scale used to frustum-cull and LOD gizmo overlays.
#[derive(Clone, Copy)]
struct ViewBounds {
    min: Vec2,
    max: Vec2,
    scale: f32,
}

impl ViewBounds {
    fn from_camera(
        camera_q: &Query<(&GlobalTransform, &Projection), With<Camera2d>>,
        cfg: &GameConfig,
    ) -> Self {
        let pad = 160.0;
        if let Some((cam_tf, Projection::Orthographic(ortho))) = camera_q.iter().next()
            && ortho.area.width() > 1.0
            && ortho.area.height() > 1.0
        {
            let center = cam_tf.translation().truncate();
            return Self {
                min: center + ortho.area.min - Vec2::splat(pad),
                max: center + ortho.area.max + Vec2::splat(pad),
                scale: ortho.scale.max(0.1),
            };
        }
        let hw = cfg.map.width * 0.5 + pad;
        let hh = cfg.map.height * 0.5 + pad;
        Self {
            min: Vec2::new(-hw, -hh),
            max: Vec2::new(hw, hh),
            scale: 1.25,
        }
    }

    #[inline]
    fn contains(&self, p: Vec2, margin: f32) -> bool {
        p.x + margin >= self.min.x
            && p.x - margin <= self.max.x
            && p.y + margin >= self.min.y
            && p.y - margin <= self.max.y
    }

    #[inline]
    fn intersects_segment(&self, a: Vec2, b: Vec2, margin: f32) -> bool {
        a.x.max(b.x) + margin >= self.min.x
            && a.x.min(b.x) - margin <= self.max.x
            && a.y.max(b.y) + margin >= self.min.y
            && a.y.min(b.y) - margin <= self.max.y
    }
}

fn build_render_pipe_preview(
    bldgs_q: &RenderBuildingQuery,
    sites_q: &RenderSiteQuery,
    nodes: &RenderWorldNodes,
    cfg: &GameConfig,
) -> PipeFluidPreview {
    let mut existing_blue_pipes: HashSet<(i32, i32)> = HashSet::new();
    let mut endpoint_fluids: HashMap<(i32, i32), FluidKind> = HashMap::new();
    for (be, f, b, tf, ..) in bldgs_q.iter() {
        if *f != Faction::Blue {
            continue;
        }
        let extras = nodes.bldg_extras_q.get(be).ok();
        if b.kind == BuildingKind::Pipe {
            let c = extras
                .and_then(|e| e.2)
                .map(|p| p.cell)
                .unwrap_or_else(|| world_to_build_grid(tf.translation.truncate(), cfg));
            existing_blue_pipes.insert(c);
        } else if let Some(fl) = fixed_building_fluid(b.kind, extras.and_then(|e| e.6.1)) {
            let bh = extras
                .and_then(|e| e.0)
                .map(|h| h.0)
                .unwrap_or_else(|| b.kind.half_extents(cfg));
            for c in footprint_grid_cells(tf.translation.truncate(), bh, cfg) {
                endpoint_fluids.insert(c, fl);
            }
        }
    }
    for (_, f, tf, _, s, half_opt, _, pipe_opt, _) in sites_q.iter() {
        if *f != Faction::Blue || s.cancelled {
            continue;
        }
        if s.kind == BuildingKind::Pipe {
            let c = pipe_opt
                .map(|p| p.cell)
                .unwrap_or_else(|| world_to_build_grid(tf.translation.truncate(), cfg));
            existing_blue_pipes.insert(c);
        } else if let Some(fl) = fixed_building_fluid(s.kind, None) {
            let sh = half_opt
                .map(|h| h.0)
                .unwrap_or_else(|| s.kind.half_extents(cfg));
            for c in footprint_grid_cells(tf.translation.truncate(), sh, cfg) {
                endpoint_fluids.insert(c, fl);
            }
        }
    }
    PipeFluidPreview::build(&existing_blue_pipes, &nodes.pipe_net, endpoint_fluids)
}

#[allow(clippy::too_many_arguments)]
fn draw_world_overlays(
    mut gizmos: Gizmos,
    cfg: Res<GameConfig>,
    fog: Res<FogOfWar>,
    territory: Res<TerritoryState>,
    battle_groups: Res<BattleGroupsState>,
    nav: Option<Res<NavGrid>>,
    control: Res<PlayerControl>,
    nodes: RenderWorldNodes,
    sites_q: RenderSiteQuery,
    bldgs_q: RenderBuildingQuery,
    drones_q: RenderDroneQuery,
    proj_q: Query<(&Transform, &Projectile)>,
    fx_q: Query<(&Transform, &ExplosionFx)>,
) {
    let _perf = nodes
        .perf
        .as_deref()
        .map(|p| p.scope(PerfScope::AppRenderOverlays));
    let view = ViewBounds::from_camera(&nodes.camera_q, &cfg);
    let draw_tile_detail = view.scale < 3.0;
    let draw_micro_bars = view.scale < 3.6;

    // 1. Map boundary outline (drawn as `line_2d` segments so it shares the deterministic
    //    `LineList` order with other world overlays instead of competing with `LineStrip` at z=0)
    let map_half = Vec2::new(cfg.map.width * 0.5, cfg.map.height * 0.5);
    let border_col = Color::srgb(0.32, 0.25, 0.18);
    let bl = Vec2::new(-map_half.x, -map_half.y);
    let br = Vec2::new(map_half.x, -map_half.y);
    let tr = Vec2::new(map_half.x, map_half.y);
    let tl = Vec2::new(-map_half.x, map_half.y);
    gizmos.line_2d(bl, br, border_col);
    gizmos.line_2d(br, tr, border_col);
    gizmos.line_2d(tr, tl, border_col);
    gizmos.line_2d(tl, bl, border_col);

    // 1b. Strategic Map Sector Grid (visible while Army menu is open)
    if control.open_menu == Some(RightMenu::Army) {
        let (cols, rows) = sector_grid_dims(&cfg);
        let cell_sz = sector_cell_size(&cfg);
        let hw = cfg.map.width * 0.5;
        let hh = cfg.map.height * 0.5;
        let grid_col = Color::srgba(0.62, 0.74, 0.88, 0.26);

        for c in 1..cols {
            let x = -hw + c as f32 * cell_sz.x;
            gizmos.line_2d(Vec2::new(x, -hh), Vec2::new(x, hh), grid_col);
        }
        for r in 1..rows {
            let y = -hh + r as f32 * cell_sz.y;
            gizmos.line_2d(Vec2::new(-hw, y), Vec2::new(hw, y), grid_col);
        }

        let blue_hub_pos = territory
            .blue_front
            .hub_pos
            .or_else(|| {
                drones_q
                    .iter()
                    .find(|(_, f, d, ..)| **f == Faction::Blue && d.kind == DroneKind::Hub)
                    .map(|(_, _, _, tf, ..)| tf.translation.truncate())
            })
            .unwrap_or_else(|| Vec2::new(-sim::map::effective_start_x_offset(&cfg), 0.0));

        // Shade eligible Retreat sectors for the active battle group when drawing Retreat line
        if let Some((gid, SectorAssignMode::Retreat)) = control.assigning_sector
            && let Some(group) = battle_groups.group(Faction::Blue, gid)
            && !group.hold_sector_line.is_empty()
        {
            let eligible_col = Color::srgba(1.0, 0.78, 0.25, 0.22);
            let box_sz = (cell_sz - Vec2::splat(16.0)).max(Vec2::splat(8.0));
            for r in 0..rows {
                for c in 0..cols {
                    if !battle_groups.is_sector_taken_by_other_group(Faction::Blue, gid, (c, r))
                        && !nav.as_deref().is_some_and(|n| {
                            is_sector_known_majority_lake((c, r), Faction::Blue, n, &fog, &cfg)
                        })
                        && is_valid_retreat_sector(
                            blue_hub_pos,
                            &group.hold_sector_line,
                            (c, r),
                            &cfg,
                        )
                    {
                        let center = sector_cell_center((c, r), &cfg);
                        gizmos.rect_2d(Isometry2d::from_translation(center), box_sz, eligible_col);
                    }
                }
            }
        }

        let draw_sector_boxes =
            |gizmos: &mut Gizmos, cells: &[(usize, usize)], box_col: Color, inset: f32| {
                let box_sz = (cell_sz - Vec2::splat(inset)).max(Vec2::splat(8.0));
                let inner_sz = (box_sz - Vec2::splat(14.0)).max(Vec2::splat(4.0));
                for &cell in cells {
                    let center = sector_cell_center(cell, &cfg);
                    gizmos.rect_2d(Isometry2d::from_translation(center), box_sz, box_col);
                    gizmos.rect_2d(
                        Isometry2d::from_translation(center),
                        inner_sz,
                        box_col.with_alpha(box_col.alpha() * 0.45),
                    );
                }
            };

        let draw_resolved_line = |gizmos: &mut Gizmos,
                                  cells: &[(usize, usize)],
                                  resolved: &ResolvedSectorLine,
                                  box_col: Color,
                                  line_col: Color,
                                  inset: f32| {
            if cells.is_empty() {
                return;
            }
            draw_sector_boxes(gizmos, cells, box_col, inset);
            let tick_col = line_col.with_alpha(line_col.alpha() * 0.85);
            let submerged_col = line_col.with_alpha(line_col.alpha() * 0.24);
            let is_water = |p: Vec2| {
                fog.is_revealed(Faction::Blue, p)
                    && nav
                        .as_deref()
                        .is_some_and(|ng| ng.is_impassable_terrain_at(p))
            };
            for (seg, &n) in resolved.points.windows(2).zip(&resolved.segment_normals) {
                let a = seg[0];
                let b = seg[1];
                let seg_len = a.distance(b);
                let sub_steps = (seg_len / 24.0).ceil().clamp(1.0, 48.0) as usize;
                for k in 0..sub_steps {
                    let p0 = a.lerp(b, k as f32 / sub_steps as f32);
                    let p1 = a.lerp(b, (k + 1) as f32 / sub_steps as f32);
                    let col = if is_water((p0 + p1) * 0.5) {
                        submerged_col
                    } else {
                        line_col
                    };
                    gizmos.line_2d(p0, p1, col);
                }
                // Small enemy-facing tick(s) along dry portions of each segment so N/S, E/W,
                // flexed curves, and L-corner facing direction stay crisp without crowding.
                let ticks = if resolved.points.len() <= 3 {
                    ((seg_len / 160.0).round() as usize).clamp(1, 3)
                } else if seg_len >= 85.0 {
                    ((seg_len / 180.0).round() as usize).clamp(1, 3)
                } else {
                    0
                };
                let tangent = (b - a).normalize_or_zero();
                for t_idx in 0..ticks {
                    let frac = (t_idx as f32 + 0.5) / ticks as f32;
                    let base = a.lerp(b, frac);
                    if is_water(base) {
                        continue;
                    }
                    let tip = base + n * 18.0;
                    gizmos.line_2d(base, tip, tick_col);
                    gizmos.line_2d(tip, tip - n * 5.0 + tangent * 4.0, tick_col);
                    gizmos.line_2d(tip, tip - n * 5.0 - tangent * 4.0, tick_col);
                }
            }
        };

        // Draw every Blue battle group's Hold (cyan) and Retreat (amber) sector lines using
        // neighbor-aware resolved geometry so adjacent corners connect in seamless L-shapes.
        // The selected BG (in the Army menu) is drawn last in yellow/gold (`1.0, 0.95, 0.3`)
        // matching all other selected entities so both its Hold and Retreat sectors stand out.
        let blue_fwd = territory.blue_front.normalized_front_dir();
        let enemy_hub = territory.red_front.hub_pos;
        let blue_nav: Option<&NavGrid> = nodes
            .faction_nav
            .as_deref()
            .map(|fnv| &fnv.blue)
            .or(nav.as_deref());
        let active_gid = control
            .assigning_sector
            .map(|(gid, _)| gid)
            .or(control.selected_battle_group);
        for draw_selected_pass in [false, true] {
            for g in &battle_groups.blue_groups {
                let is_active = active_gid == Some(g.id);
                if is_active != draw_selected_pass {
                    continue;
                }
                let alpha_mult = if is_active || active_gid.is_none() {
                    1.0
                } else {
                    0.42
                };
                if let Some(hold_res) = battle_groups.resolve_group_line_with_nav(
                    Faction::Blue,
                    g.id,
                    false,
                    enemy_hub,
                    blue_fwd,
                    blue_nav,
                    &cfg,
                ) {
                    let (box_col, line_col) = if is_active {
                        (
                            Color::srgba(1.0, 0.95, 0.3, 0.95),
                            Color::srgba(1.0, 0.95, 0.3, 1.0),
                        )
                    } else {
                        (
                            Color::srgba(0.25, 0.88, 1.0, 0.85 * alpha_mult),
                            Color::srgba(0.35, 0.95, 1.0, 0.95 * alpha_mult),
                        )
                    };
                    draw_resolved_line(
                        &mut gizmos,
                        &g.hold_sector_line,
                        &hold_res,
                        box_col,
                        line_col,
                        6.0,
                    );
                }
                if let Some(ret_res) = battle_groups.resolve_group_line_with_nav(
                    Faction::Blue,
                    g.id,
                    true,
                    enemy_hub,
                    blue_fwd,
                    blue_nav,
                    &cfg,
                ) {
                    let (box_col, line_col) = if is_active {
                        (
                            Color::srgba(1.0, 0.95, 0.3, 0.88),
                            Color::srgba(1.0, 0.90, 0.25, 0.95),
                        )
                    } else {
                        (
                            Color::srgba(1.0, 0.62, 0.18, 0.88 * alpha_mult),
                            Color::srgba(1.0, 0.72, 0.25, 0.95 * alpha_mult),
                        )
                    };
                    draw_resolved_line(
                        &mut gizmos,
                        &g.retreat_sector_line,
                        &ret_res,
                        box_col,
                        line_col,
                        6.0,
                    );
                }
            }
        }

        // Active click-and-drag draft line (bright green, with exact L-corners and facing arrows)
        if let Some((gid, mode)) = control.assigning_sector
            && !control.sector_line_draft.is_empty()
        {
            let is_retreat = mode == SectorAssignMode::Retreat;
            let auto_north = territory.suggest_ew_facing_north(
                Faction::Blue,
                &control.sector_line_draft,
                enemy_hub,
                &cfg,
            );
            if let Some(draft_res) = battle_groups.preview_group_line_with_nav(
                Faction::Blue,
                gid,
                is_retreat,
                &control.sector_line_draft,
                control.single_sector_orientation,
                Some(auto_north),
                control.sector_flip_facing,
                enemy_hub,
                blue_fwd,
                blue_nav,
                &cfg,
            ) {
                draw_resolved_line(
                    &mut gizmos,
                    &control.sector_line_draft,
                    &draft_res,
                    Color::srgba(0.32, 1.0, 0.55, 0.92),
                    Color::srgba(0.55, 1.0, 0.68, 0.98),
                    12.0,
                );
            }
        }

        // Hovered sector preview while assigning Hold or Retreat for a battle group
        if let Some((gid, mode)) = control.assigning_sector
            && let Some(wpos) = control.cursor_world
        {
            let hovered = sector_cell_for_pos(wpos, &cfg);
            let max_len = cfg.battle_groups.max_sectors_per_group.max(1);
            let taken_by_other =
                battle_groups.is_sector_taken_by_other_group(Faction::Blue, gid, hovered);
            let known_lake = nav.as_deref().is_some_and(|n| {
                is_sector_known_majority_lake(hovered, Faction::Blue, n, &fog, &cfg)
            });
            let in_draft = control.sector_line_draft.contains(&hovered);
            let at_cap = control.sector_line_draft.len() >= max_len && !in_draft;
            let valid = !taken_by_other
                && !known_lake
                && !at_cap
                && match mode {
                    SectorAssignMode::Hold => true,
                    SectorAssignMode::Retreat => {
                        battle_groups.group(Faction::Blue, gid).is_some_and(|g| {
                            is_valid_retreat_sector(
                                blue_hub_pos,
                                &g.hold_sector_line,
                                hovered,
                                &cfg,
                            )
                        })
                    }
                };
            let center = sector_cell_center(hovered, &cfg);
            let box_sz = (cell_sz - Vec2::splat(10.0)).max(Vec2::splat(8.0));
            let preview_col = if valid {
                Color::srgba(0.32, 1.0, 0.55, 0.92)
            } else {
                Color::srgba(1.0, 0.25, 0.22, 0.92)
            };
            if valid && control.sector_line_draft.is_empty() {
                // Preview exact resolved orientation, neighbor L-corner, and facing arrows before clicking
                let is_retreat = mode == SectorAssignMode::Retreat;
                let auto_north =
                    territory.suggest_ew_facing_north(Faction::Blue, &[hovered], enemy_hub, &cfg);
                if let Some(preview_res) = battle_groups.preview_group_line(
                    Faction::Blue,
                    gid,
                    is_retreat,
                    &[hovered],
                    control.single_sector_orientation,
                    Some(auto_north),
                    control.sector_flip_facing,
                    enemy_hub,
                    blue_fwd,
                    &cfg,
                ) {
                    draw_resolved_line(
                        &mut gizmos,
                        &[hovered],
                        &preview_res,
                        preview_col,
                        Color::srgba(0.55, 1.0, 0.68, 0.98),
                        10.0,
                    );
                } else {
                    gizmos.rect_2d(Isometry2d::from_translation(center), box_sz, preview_col);
                }
            } else {
                gizmos.rect_2d(Isometry2d::from_translation(center), box_sz, preview_col);
                if !valid {
                    let half = box_sz * 0.35;
                    gizmos.line_2d(
                        center + Vec2::new(-half.x, -half.y),
                        center + Vec2::new(half.x, half.y),
                        preview_col,
                    );
                    gizmos.line_2d(
                        center + Vec2::new(-half.x, half.y),
                        center + Vec2::new(half.x, -half.y),
                        preview_col,
                    );
                }
            }
        }
    }

    // 2. Dynamic Territory / Frontline Borders (strictly fog-fair unless FoW debug reveal is ON)
    let (blue_segs, red_segs) = if fog.debug_reveal_all {
        (
            &territory.blue_border_segments,
            &territory.red_border_segments,
        )
    } else {
        (
            &territory.blue_known_blue_border_segments,
            &territory.blue_known_red_border_segments,
        )
    };
    for &(a, b) in blue_segs {
        if view.intersects_segment(a, b, 24.0) {
            gizmos.line_2d(a, b, Color::srgba(0.25, 0.62, 1.0, 0.85));
        }
    }
    for &(a, b) in red_segs {
        if view.intersects_segment(a, b, 24.0) {
            let mid = (a + b) * 0.5;
            let alpha = if fog.debug_reveal_all || fog.is_visible(Faction::Blue, mid) {
                0.85
            } else {
                0.45
            };
            gizmos.line_2d(a, b, Color::srgba(1.0, 0.28, 0.25, alpha));
        }
    }

    // 3. Contiguous Ore deposit patches (unified outer border + flowing golden mineral veins)
    {
        let g = cfg.map.build_grid_size.max(8.0);
        let half = g * 0.5;
        let mut active_ore_cells: HashSet<(i32, i32)> = HashSet::new();
        let mut selected_patch_id: Option<u32> = None;
        for (entity, tf, ore) in nodes.ores_q.iter() {
            if ore.remaining > 0.05 {
                let pos = tf.translation.truncate();
                if control.selected == Some(entity) && ore.patch_id != 0 {
                    selected_patch_id = Some(ore.patch_id);
                }
                if view.contains(pos, g * 2.5) {
                    let cell = world_to_build_grid(pos, &cfg);
                    active_ore_cells.insert(cell);
                }
            }
        }
        let border_col = Color::srgba(0.92, 0.76, 0.30, 0.85);
        let sel_patch_col = Color::srgba(1.0, 0.95, 0.35, 0.92);
        for (entity, tf, ore) in nodes.ores_q.iter() {
            let pos = tf.translation.truncate();
            if !view.contains(pos, g * 1.5) || !fog.is_revealed(Faction::Blue, pos) {
                continue;
            }
            let frac = (ore.remaining / ore.max_ore.max(1.0)).clamp(0.0, 1.0);
            if frac <= 0.01 {
                continue;
            }
            let cell = world_to_build_grid(pos, &cfg);
            let is_patch_selected = ore.patch_id != 0 && selected_patch_id == Some(ore.patch_id);
            let edge_col = if is_patch_selected {
                sel_patch_col
            } else {
                border_col
            };
            draw_patch_perimeter_edges(
                &mut gizmos,
                pos,
                cell,
                half,
                map_half,
                &active_ore_cells,
                edge_col,
            );

            // Organic golden crystalline mineral veins inside the contiguous ore patch (zoom LOD)
            if draw_tile_detail {
                let h1 = cell_hash(cell.0, cell.1, 1);
                let h2 = cell_hash(cell.0, cell.1, 2);
                let vein_col = Color::srgba(0.94, 0.78, 0.32, 0.45 + 0.45 * frac);
                let glint_col = Color::srgba(1.0, 0.90, 0.48, 0.35 + 0.50 * frac);
                let jitter = Vec2::new((h1 - 0.5) * half * 0.55, (h2 - 0.5) * half * 0.55);
                let c = pos + jitter;
                let s = half * (0.26 + 0.30 * frac);
                // Small crystal facet diamond
                gizmos.line_2d(
                    c + Vec2::new(-s, 0.0),
                    c + Vec2::new(0.0, s * 0.8),
                    glint_col,
                );
                gizmos.line_2d(
                    c + Vec2::new(0.0, s * 0.8),
                    c + Vec2::new(s, 0.0),
                    glint_col,
                );
                gizmos.line_2d(
                    c + Vec2::new(s, 0.0),
                    c + Vec2::new(0.0, -s * 0.8),
                    glint_col,
                );
                gizmos.line_2d(
                    c + Vec2::new(0.0, -s * 0.8),
                    c + Vec2::new(-s, 0.0),
                    glint_col,
                );
                // Cross-tile mineral seam connecting smoothly to adjacent Ore tiles
                if active_ore_cells.contains(&(cell.0 + 1, cell.1)) && h1 > 0.32 {
                    gizmos.line_2d(c, pos + Vec2::new(half * 1.15, jitter.y * 0.5), vein_col);
                }
                if active_ore_cells.contains(&(cell.0, cell.1 + 1)) && h2 > 0.32 {
                    gizmos.line_2d(c, pos + Vec2::new(jitter.x * 0.5, half * 1.15), vein_col);
                }
            }

            if control.selected == Some(entity) {
                gizmos.rect_2d(
                    Isometry2d::from_translation(pos),
                    Vec2::splat(g - 3.0),
                    Color::srgb(1.0, 0.95, 0.3),
                );
            }
        }
    }

    // 3b. Contiguous Scrap heap patches (unified rusted perimeter + overlapping wreckage beams)
    {
        let g = cfg.map.build_grid_size.max(8.0);
        let half = g * 0.5;
        let mut active_scrap_cells: HashSet<(i32, i32)> = HashSet::new();
        let mut selected_patch_id: Option<u32> = None;
        for (entity, tf, scrap) in nodes.scraps_q.iter() {
            if scrap.remaining > 0.05 {
                let pos = tf.translation.truncate();
                if control.selected == Some(entity) && scrap.patch_id != 0 {
                    selected_patch_id = Some(scrap.patch_id);
                }
                if view.contains(pos, g * 2.5) {
                    let cell = world_to_build_grid(pos, &cfg);
                    active_scrap_cells.insert(cell);
                }
            }
        }
        let border_col = Color::srgba(0.84, 0.48, 0.25, 0.85);
        let sel_patch_col = Color::srgba(1.0, 0.95, 0.35, 0.92);
        for (entity, tf, scrap) in nodes.scraps_q.iter() {
            let pos = tf.translation.truncate();
            if !view.contains(pos, g * 1.5) || !fog.is_revealed(Faction::Blue, pos) {
                continue;
            }
            let frac = (scrap.remaining / scrap.max_scrap.max(1.0)).clamp(0.0, 1.0);
            if frac <= 0.01 {
                continue;
            }
            let cell = world_to_build_grid(pos, &cfg);
            let is_patch_selected =
                scrap.patch_id != 0 && selected_patch_id == Some(scrap.patch_id);
            let edge_col = if is_patch_selected {
                sel_patch_col
            } else {
                border_col
            };
            draw_patch_perimeter_edges(
                &mut gizmos,
                pos,
                cell,
                half,
                map_half,
                &active_scrap_cells,
                edge_col,
            );

            // Overlapping wreckage girders & rusted metal shards spanning across the patch (zoom LOD)
            if draw_tile_detail {
                let h1 = cell_hash(cell.0, cell.1, 11);
                let h2 = cell_hash(cell.0, cell.1, 12);
                let h3 = cell_hash(cell.0, cell.1, 13);
                let beam_col = Color::srgba(0.85, 0.48, 0.25, 0.42 + 0.45 * frac);
                let steel_col = Color::srgba(0.62, 0.56, 0.52, 0.35 + 0.40 * frac);
                let off = Vec2::new((h1 - 0.5) * half * 0.50, (h2 - 0.5) * half * 0.50);
                let c = pos + off;
                let s = half * (0.28 + 0.34 * frac);
                let ang1 = h3 * std::f32::consts::PI;
                let d1 = Vec2::from_angle(ang1) * s;
                let d2 = Vec2::from_angle(ang1 + 1.25) * (s * 0.82);
                gizmos.line_2d(c - d1, c + d1, beam_col);
                gizmos.line_2d(c - d2, c + d2, steel_col);
                // Cross-tile wreckage beams tying adjacent scrap tiles into one unified heap
                if active_scrap_cells.contains(&(cell.0 + 1, cell.1)) && h1 > 0.25 {
                    let bridge_y = (h2 - 0.5) * half * 0.7;
                    gizmos.line_2d(
                        pos + Vec2::new(half * 0.35, bridge_y - 4.0),
                        pos + Vec2::new(half * 1.45, bridge_y + 4.0),
                        beam_col,
                    );
                }
                if active_scrap_cells.contains(&(cell.0, cell.1 + 1)) && h2 > 0.25 {
                    let bridge_x = (h1 - 0.5) * half * 0.7;
                    gizmos.line_2d(
                        pos + Vec2::new(bridge_x - 4.0, half * 0.35),
                        pos + Vec2::new(bridge_x + 4.0, half * 1.45),
                        steel_col,
                    );
                }
            }

            if control.selected == Some(entity) {
                gizmos.rect_2d(
                    Isometry2d::from_translation(pos),
                    Vec2::splat(g - 3.0),
                    Color::srgb(1.0, 0.95, 0.3),
                );
            }
        }
    }

    // 3b2. Contiguous Forest patches (unified canopy outline + overlapping organic tree crowns)
    {
        let g = cfg.map.build_grid_size.max(8.0);
        let half = g * 0.5;
        let mut active_forest_cells: HashSet<(i32, i32)> = HashSet::new();
        let mut selected_patch_id: Option<u32> = None;
        for (entity, tf, forest) in nodes.forests_q.iter() {
            if forest.remaining > 0.05 {
                let pos = tf.translation.truncate();
                if control.selected == Some(entity) && forest.patch_id != 0 {
                    selected_patch_id = Some(forest.patch_id);
                }
                if view.contains(pos, g * 2.5) {
                    let cell = world_to_build_grid(pos, &cfg);
                    active_forest_cells.insert(cell);
                }
            }
        }
        let border_col = Color::srgba(0.28, 0.68, 0.26, 0.82);
        let sel_patch_col = Color::srgba(1.0, 0.95, 0.35, 0.92);
        for (entity, tf, forest) in nodes.forests_q.iter() {
            let pos = tf.translation.truncate();
            if !view.contains(pos, g * 1.5) || !fog.is_revealed(Faction::Blue, pos) {
                continue;
            }
            let frac = (forest.remaining / forest.max_wood.max(1.0)).clamp(0.0, 1.0);
            if frac <= 0.01 {
                continue;
            }
            let cell = world_to_build_grid(pos, &cfg);
            let is_patch_selected =
                forest.patch_id != 0 && selected_patch_id == Some(forest.patch_id);
            let edge_col = if is_patch_selected {
                sel_patch_col
            } else {
                border_col
            };
            draw_patch_perimeter_edges(
                &mut gizmos,
                pos,
                cell,
                half,
                map_half,
                &active_forest_cells,
                edge_col,
            );

            // Organic overlapping canopy clusters (zoom LOD + compact 10-12 segment circles so
            // zoomed-out views don't submit tens of thousands of sub-pixel circle segments)
            if view.scale < 2.5 {
                let h1 = cell_hash(cell.0, cell.1, 21);
                let h2 = cell_hash(cell.0, cell.1, 22);
                let h3 = cell_hash(cell.0, cell.1, 23);
                let canopy_col = Color::srgba(0.28, 0.68, 0.25, 0.42 + 0.38 * frac);
                let highlight_col = Color::srgba(0.42, 0.82, 0.32, 0.32 + 0.42 * frac);
                let crown_r = half * (0.28 + 0.32 * frac);
                let off1 = Vec2::new((h1 - 0.5) * half * 0.55, (h2 - 0.5) * half * 0.55);
                let off2 = Vec2::new((h2 - 0.5) * half * 0.65, (h3 - 0.5) * half * 0.65);
                gizmos
                    .circle_2d(
                        Isometry2d::from_translation(pos + off1),
                        crown_r,
                        canopy_col,
                    )
                    .resolution(12);
                gizmos
                    .circle_2d(
                        Isometry2d::from_translation(pos - off2 * 0.85),
                        crown_r * 0.78,
                        highlight_col,
                    )
                    .resolution(12);
                // Seam-bridging canopy crown between adjacent forest tiles so woodlands merge seamlessly
                if active_forest_cells.contains(&(cell.0 + 1, cell.1)) && h3 > 0.30 {
                    let by = (h1 - 0.5) * half * 0.70;
                    gizmos
                        .circle_2d(
                            Isometry2d::from_translation(pos + Vec2::new(half, by)),
                            crown_r * 0.72,
                            canopy_col,
                        )
                        .resolution(10);
                }
                if active_forest_cells.contains(&(cell.0, cell.1 + 1)) && h1 > 0.30 {
                    let bx = (h2 - 0.5) * half * 0.70;
                    gizmos
                        .circle_2d(
                            Isometry2d::from_translation(pos + Vec2::new(bx, half)),
                            crown_r * 0.68,
                            highlight_col,
                        )
                        .resolution(10);
                }
            } else if view.scale < 4.5 && (cell.0 + cell.1).rem_euclid(2) == 0 {
                let canopy_col = Color::srgba(0.32, 0.74, 0.28, 0.45 + 0.35 * frac);
                let crown_r = half * (0.34 + 0.28 * frac);
                gizmos
                    .circle_2d(Isometry2d::from_translation(pos), crown_r, canopy_col)
                    .resolution(10);
            }

            if control.selected == Some(entity) {
                gizmos.rect_2d(
                    Isometry2d::from_translation(pos),
                    Vec2::splat(g - 3.0),
                    Color::srgb(1.0, 0.95, 0.3),
                );
            }
        }
    }

    // 3b2b. Procedural Cliffs, Plateaus & Carved Ramps (pure top-down topographic contours:
    // bright uphill ridge lines, dark lower escarpment edges + downhill hachures, graded ramps)
    if let Some(terrain) = nodes.terrain.as_deref()
        && (!terrain.cliff_cells.is_empty() || !terrain.ramp_cells.is_empty())
    {
        use sim::cliffs::{CliffTileKind, DIR_E, DIR_N, DIR_S, DIR_W};
        let g = terrain.cell_size;
        let half = g * 0.5;
        let ix0 = (((view.min.x / g).floor() as i32) - terrain.min_gx - 1)
            .clamp(0, terrain.cols as i32 - 1) as usize;
        let ix1 = (((view.max.x / g).ceil() as i32) - terrain.min_gx + 1)
            .clamp(0, terrain.cols as i32 - 1) as usize;
        let iy0 = (((view.min.y / g).floor() as i32) - terrain.min_gy - 1)
            .clamp(0, terrain.rows as i32 - 1) as usize;
        let iy1 = (((view.max.y / g).ceil() as i32) - terrain.min_gy + 1)
            .clamp(0, terrain.rows as i32 - 1) as usize;

        let ridge_t1 = Color::srgba(0.74, 0.73, 0.70, 0.84);
        let ridge_t2 = Color::srgba(0.86, 0.84, 0.80, 0.88);
        let foot_col = Color::srgba(0.40, 0.39, 0.37, 0.82);
        let hachure_col = Color::srgba(0.56, 0.55, 0.52, 0.62);
        let ramp_cheek_col = Color::srgba(0.72, 0.69, 0.59, 0.80);
        let ramp_grade_col = Color::srgba(0.84, 0.80, 0.68, 0.65);
        let draw_hachures = view.scale < 3.6;
        let draw_ramp_detail = view.scale < 4.5;

        for iy in iy0..=iy1 {
            let gy = terrain.min_gy + iy as i32;
            let wy = (gy as f32 + 0.5) * g;
            let row_off = iy * terrain.cols;
            for ix in ix0..=ix1 {
                let idx = row_off + ix;
                let kind = terrain.kind[idx];
                if kind == CliffTileKind::Flat {
                    continue;
                }
                let gx = terrain.min_gx + ix as i32;
                let wx = (gx as f32 + 0.5) * g;
                let pos = Vec2::new(wx, wy);
                if !fog.is_revealed(Faction::Blue, pos) {
                    continue;
                }
                let elev = terrain.elevation[idx];
                let dmask = terrain.downhill_mask[idx];

                match kind {
                    CliffTileKind::CliffFace => {
                        let ridge_col = if elev >= 2 { ridge_t2 } else { ridge_t1 };
                        let n_n = (gx, gy + 1);
                        let n_s = (gx, gy - 1);
                        let n_e = (gx + 1, gy);
                        let n_w = (gx - 1, gy);

                        // Downhill edges (bordering strictly lower elevation -> escarpment foot)
                        if (dmask & DIR_N) != 0 {
                            gizmos.line_2d(
                                pos + Vec2::new(-half, half),
                                pos + Vec2::new(half, half),
                                foot_col,
                            );
                        }
                        if (dmask & DIR_S) != 0 {
                            gizmos.line_2d(
                                pos + Vec2::new(-half, -half),
                                pos + Vec2::new(half, -half),
                                foot_col,
                            );
                        }
                        if (dmask & DIR_E) != 0 {
                            gizmos.line_2d(
                                pos + Vec2::new(half, -half),
                                pos + Vec2::new(half, half),
                                foot_col,
                            );
                        }
                        if (dmask & DIR_W) != 0 {
                            gizmos.line_2d(
                                pos + Vec2::new(-half, -half),
                                pos + Vec2::new(-half, half),
                                foot_col,
                            );
                        }

                        // Uphill rim edges (bordering same-tier flat plateau top -> bright ridge line)
                        let is_upper_flat = |cell: (i32, i32)| {
                            terrain.elevation_at_cell(cell.0, cell.1) >= elev
                                && terrain.kind_at_cell(cell.0, cell.1) == CliffTileKind::Flat
                        };
                        if is_upper_flat(n_n) {
                            gizmos.line_2d(
                                pos + Vec2::new(-half, half),
                                pos + Vec2::new(half, half),
                                ridge_col,
                            );
                        }
                        if is_upper_flat(n_s) {
                            gizmos.line_2d(
                                pos + Vec2::new(-half, -half),
                                pos + Vec2::new(half, -half),
                                ridge_col,
                            );
                        }
                        if is_upper_flat(n_e) {
                            gizmos.line_2d(
                                pos + Vec2::new(half, -half),
                                pos + Vec2::new(half, half),
                                ridge_col,
                            );
                        }
                        if is_upper_flat(n_w) {
                            gizmos.line_2d(
                                pos + Vec2::new(-half, -half),
                                pos + Vec2::new(-half, half),
                                ridge_col,
                            );
                        }

                        // Classic top-down topographic hachure ticks pointing downhill
                        if draw_hachures && dmask != 0 {
                            let ticks = [-0.52_f32, 0.0, 0.52];
                            if (dmask & DIR_N) != 0 {
                                for &t in &ticks {
                                    let x = pos.x + t * half;
                                    gizmos.line_2d(
                                        Vec2::new(x, pos.y - half * 0.35),
                                        Vec2::new(x, pos.y + half * 0.72),
                                        hachure_col,
                                    );
                                }
                            } else if (dmask & DIR_S) != 0 {
                                for &t in &ticks {
                                    let x = pos.x + t * half;
                                    gizmos.line_2d(
                                        Vec2::new(x, pos.y + half * 0.35),
                                        Vec2::new(x, pos.y - half * 0.72),
                                        hachure_col,
                                    );
                                }
                            }
                            if (dmask & DIR_E) != 0 {
                                for &t in &ticks {
                                    let y = pos.y + t * half;
                                    gizmos.line_2d(
                                        Vec2::new(pos.x - half * 0.35, y),
                                        Vec2::new(pos.x + half * 0.72, y),
                                        hachure_col,
                                    );
                                }
                            } else if (dmask & DIR_W) != 0 {
                                for &t in &ticks {
                                    let y = pos.y + t * half;
                                    gizmos.line_2d(
                                        Vec2::new(pos.x + half * 0.35, y),
                                        Vec2::new(pos.x - half * 0.72, y),
                                        hachure_col,
                                    );
                                }
                            }
                        }
                    }
                    CliffTileKind::Ramp => {
                        // Retaining-wall cheek lines ONLY on sides bordering a CliffFace
                        if terrain.is_cliff_cell(gx, gy + 1) {
                            gizmos.line_2d(
                                pos + Vec2::new(-half, half),
                                pos + Vec2::new(half, half),
                                ramp_cheek_col,
                            );
                        }
                        if terrain.is_cliff_cell(gx, gy - 1) {
                            gizmos.line_2d(
                                pos + Vec2::new(-half, -half),
                                pos + Vec2::new(half, -half),
                                ramp_cheek_col,
                            );
                        }
                        if terrain.is_cliff_cell(gx + 1, gy) {
                            gizmos.line_2d(
                                pos + Vec2::new(half, -half),
                                pos + Vec2::new(half, half),
                                ramp_cheek_col,
                            );
                        }
                        if terrain.is_cliff_cell(gx - 1, gy) {
                            gizmos.line_2d(
                                pos + Vec2::new(-half, -half),
                                pos + Vec2::new(-half, half),
                                ramp_cheek_col,
                            );
                        }

                        // Parallel contour grade bars + subtle uphill chevron indicating passable ramp
                        if draw_ramp_detail {
                            let mut up = Vec2::ZERO;
                            if (dmask & DIR_N) != 0 {
                                up.y -= 1.0;
                            }
                            if (dmask & DIR_S) != 0 {
                                up.y += 1.0;
                            }
                            if (dmask & DIR_E) != 0 {
                                up.x -= 1.0;
                            }
                            if (dmask & DIR_W) != 0 {
                                up.x += 1.0;
                            }
                            let up_dir = if up.length_squared() > 0.01 {
                                up.normalize()
                            } else {
                                Vec2::Y
                            };
                            let side = Vec2::new(-up_dir.y, up_dir.x);
                            let bar_half = half * 0.62;
                            for &off in &[-0.42_f32, 0.0, 0.42] {
                                let mid = pos + up_dir * (off * half);
                                // Slight chevron bend pointing uphill
                                let tip = mid + up_dir * (half * 0.18);
                                let left = mid - side * bar_half;
                                let right = mid + side * bar_half;
                                gizmos.line_2d(left, tip, ramp_grade_col);
                                gizmos.line_2d(tip, right, ramp_grade_col);
                            }
                        }
                    }
                    CliffTileKind::Flat => {}
                }
            }
        }
    }

    // 3b3. Water bodies (crisp shoreline outline + subtle ripple dashes + selection highlight)
    {
        let g = cfg.map.build_grid_size.max(8.0);
        let half = g * 0.5;
        let mut active_water_cells: HashSet<(i32, i32)> = HashSet::new();
        let mut crossing_water_cells: HashSet<(i32, i32)> = HashSet::new();
        let mut selected_body_id: Option<u32> = None;
        for (entity, tf, w) in nodes.waters_q.iter() {
            if w.remaining > WATER_DRY_EPS {
                if control.selected == Some(entity) {
                    selected_body_id = Some(w.body_id);
                }
                if view.contains(tf.translation.truncate(), g * 2.5) {
                    active_water_cells.insert(w.cell);
                    if w.is_shallow_crossing {
                        crossing_water_cells.insert(w.cell);
                    }
                }
            }
        }
        let shore_col = Color::srgba(0.62, 0.86, 0.98, 0.82);
        let ford_edge_col = Color::srgba(0.86, 0.80, 0.56, 0.72);
        let sel_body_col = Color::srgba(1.0, 0.95, 0.35, 0.92);
        for (entity, tf, w) in nodes.waters_q.iter() {
            if w.remaining <= WATER_DRY_EPS {
                continue;
            }
            let pos = tf.translation.truncate();
            if !view.contains(pos, g * 1.5) || !fog.is_revealed(Faction::Blue, pos) {
                continue;
            }
            let is_body_selected = selected_body_id == Some(w.body_id);
            let edge_col = if is_body_selected {
                sel_body_col
            } else if w.is_shallow_crossing {
                ford_edge_col
            } else {
                shore_col
            };
            // Shoreline edges bordering dry land
            let (gx, gy) = w.cell;
            draw_patch_perimeter_edges(
                &mut gizmos,
                pos,
                w.cell,
                half,
                map_half,
                &active_water_cells,
                edge_col,
            );
            if w.is_shallow_crossing {
                // Mark borders between passable shallow crossing and deep impassable river channel
                for ((dx, dy), (a, b)) in [
                    ((1, 0), (Vec2::new(half, -half), Vec2::new(half, half))),
                    ((-1, 0), (Vec2::new(-half, -half), Vec2::new(-half, half))),
                    ((0, 1), (Vec2::new(-half, half), Vec2::new(half, half))),
                    ((0, -1), (Vec2::new(-half, -half), Vec2::new(half, -half))),
                ] {
                    let nb = (gx + dx, gy + dy);
                    if active_water_cells.contains(&nb) && !crossing_water_cells.contains(&nb) {
                        gizmos.line_2d(pos + a, pos + b, ford_edge_col);
                    }
                }
                if draw_tile_detail {
                    let shoal_col = Color::srgba(0.88, 0.82, 0.62, 0.42);
                    let rw = half * 0.44;
                    gizmos.line_2d(
                        pos + Vec2::new(-rw, half * 0.25),
                        pos + Vec2::new(rw * 0.45, half * 0.25),
                        shoal_col,
                    );
                    gizmos.line_2d(
                        pos + Vec2::new(-rw * 0.35, -half * 0.25),
                        pos + Vec2::new(rw, -half * 0.25),
                        shoal_col,
                    );
                }
            } else if draw_tile_detail && (gx + gy).rem_euclid(2) == 0 {
                // Subtle water ripple highlight on checkerboard tiles so large lakes/rivers read as water
                let rip_col = Color::srgba(0.55, 0.82, 0.98, 0.25 + 0.20 * w.depth_fraction);
                let rw = half * 0.42;
                gizmos.line_2d(
                    pos + Vec2::new(-rw, half * 0.18),
                    pos + Vec2::new(rw * 0.6, half * 0.18),
                    rip_col,
                );
                gizmos.line_2d(
                    pos + Vec2::new(-rw * 0.5, -half * 0.22),
                    pos + Vec2::new(rw, -half * 0.22),
                    rip_col,
                );
            }
            if control.selected == Some(entity) {
                gizmos.rect_2d(
                    Isometry2d::from_translation(pos),
                    Vec2::splat(g - 3.0),
                    Color::srgb(1.0, 0.95, 0.3),
                );
            }
        }
    }

    // 3b4. Clustered non-contiguous Oil Wells (1x1 seep rings + shared-reservoir highlight)
    {
        let g = cfg.map.build_grid_size.max(8.0);
        let half = g * 0.5;
        let selected_reservoir_id: Option<u32> = control.selected.and_then(|sel| {
            nodes
                .oil_wells_q
                .get(sel)
                .ok()
                .map(|(_, _, w)| w.reservoir_id)
        });
        for (entity, tf, well) in nodes.oil_wells_q.iter() {
            let pos = tf.translation.truncate();
            if !view.contains(pos, g * 1.5) || !fog.is_revealed(Faction::Blue, pos) {
                continue;
            }
            let frac = nodes
                .oil_reservoirs
                .get(well.reservoir_id)
                .map(|r| r.fill_fraction())
                .unwrap_or(0.0);
            let same_reservoir = selected_reservoir_id == Some(well.reservoir_id);
            let outer_col = if same_reservoir {
                Color::srgba(1.0, 0.92, 0.32, 0.92)
            } else if frac > 0.01 {
                Color::srgba(0.32, 0.28, 0.42, 0.85)
            } else {
                Color::srgba(0.28, 0.25, 0.25, 0.45)
            };
            let sheen_col = if frac > 0.01 {
                Color::srgba(0.58, 0.46, 0.72, 0.35 + 0.45 * frac)
            } else {
                Color::srgba(0.30, 0.28, 0.28, 0.25)
            };
            gizmos.rect_2d(
                Isometry2d::from_translation(pos),
                Vec2::splat(g - 4.0),
                outer_col,
            );
            gizmos
                .circle_2d(
                    Isometry2d::from_translation(pos),
                    half * (0.42 + 0.28 * frac),
                    sheen_col,
                )
                .resolution(12);
            if draw_tile_detail {
                gizmos
                    .circle_2d(
                        Isometry2d::from_translation(pos),
                        half * 0.24,
                        Color::srgba(0.18, 0.16, 0.22, 0.92),
                    )
                    .resolution(10);
            }
            if control.selected == Some(entity) {
                gizmos.rect_2d(
                    Isometry2d::from_translation(pos),
                    Vec2::splat(g - 1.0),
                    Color::srgb(1.0, 0.95, 0.3),
                );
            }
        }
    }

    // 3c. Loose jettisoned resource piles (color-coded crate outline + inner diamond/stack icon)
    for (entity, tf, br, pile) in nodes.piles_q.iter() {
        let pos = tf.translation.truncate();
        if !view.contains(pos, br.0 + 24.0) || !fog.is_revealed(Faction::Blue, pos) {
            continue;
        }
        let col = if pile.is_wreckage {
            Color::srgb(0.76, 0.56, 0.38)
        } else {
            crate::visuals::resource_pile_color(pile.kind)
        };
        let r = br.0;
        if pile.is_wreckage {
            // Jagged metallic scrap pile silhouette (double ring when consolidated from multiple wrecks)
            gizmos
                .circle_2d(Isometry2d::from_translation(pos), r * 0.92, col)
                .resolution(12);
            if draw_tile_detail {
                if pile.merged_count > 1 {
                    gizmos
                        .circle_2d(
                            Isometry2d::from_translation(pos),
                            r * 0.72,
                            col.with_alpha(0.75),
                        )
                        .resolution(10);
                }
                let s = r * 0.65;
                gizmos.line_2d(
                    pos + Vec2::new(-s, -s * 0.4),
                    pos + Vec2::new(s, s * 0.5),
                    col,
                );
                gizmos.line_2d(
                    pos + Vec2::new(-s * 0.5, s),
                    pos + Vec2::new(s * 0.6, -s),
                    col,
                );
                gizmos.line_2d(
                    pos + Vec2::new(-s * 0.9, s * 0.3),
                    pos + Vec2::new(s * 0.8, -s * 0.2),
                    Color::srgb(0.84, 0.86, 0.90),
                );
            }
        } else {
            gizmos.rect_2d(Isometry2d::from_translation(pos), Vec2::splat(r * 2.0), col);
            if draw_tile_detail {
                let d = r * 0.65;
                gizmos.line_2d(pos + Vec2::new(-d, 0.0), pos + Vec2::new(0.0, d), col);
                gizmos.line_2d(pos + Vec2::new(0.0, d), pos + Vec2::new(d, 0.0), col);
                gizmos.line_2d(pos + Vec2::new(d, 0.0), pos + Vec2::new(0.0, -d), col);
                gizmos.line_2d(pos + Vec2::new(0.0, -d), pos + Vec2::new(-d, 0.0), col);
            }
        }
        if control.selected == Some(entity) {
            gizmos.rect_2d(
                Isometry2d::from_translation(pos),
                Vec2::splat((r + 5.0) * 2.0),
                Color::srgb(1.0, 0.95, 0.3),
            );
        }
    }

    // 4. Construction sites (progress & metal bars + grid-matched rectangle outline)
    for (entity, faction, tf, _br, site, half_opt, _, _, pole_opt) in sites_q.iter() {
        let pos = tf.translation.truncate();
        if *faction == Faction::Red && !fog.is_visible(Faction::Blue, pos) {
            continue;
        }
        let half = half_opt
            .map(|h| h.0)
            .unwrap_or_else(|| site.kind.half_extents(&cfg));
        if control.selected != Some(entity) && !view.contains(pos, half.x.max(half.y) + 80.0) {
            continue;
        }
        let size = (half * 2.0 - Vec2::splat(2.0)).max(Vec2::splat(8.0));
        gizmos.rect_2d(
            Isometry2d::from_translation(pos),
            size,
            if site.cancelled {
                Color::srgba(1.0, 0.35, 0.22, 0.85)
            } else {
                Color::srgba(0.95, 0.95, 0.95, 0.55)
            },
        );
        // Preview planned wire links for queued PowerPole construction sites
        if !site.cancelled
            && site.kind == BuildingKind::PowerPole
            && let Some(pn) = pole_opt
        {
            for &lc in &pn.linked_cells {
                let lpos = build_grid_to_world(lc.0, lc.1, &cfg);
                gizmos.line_2d(pos, lpos, Color::srgba(0.95, 0.88, 0.35, 0.35));
            }
        }
        if site.cancelled {
            let sx = half.x * 0.72;
            let sy = half.y * 0.72;
            gizmos.line_2d(
                pos + Vec2::new(-sx, -sy),
                pos + Vec2::new(sx, sy),
                Color::srgb(1.0, 0.35, 0.2),
            );
            gizmos.line_2d(
                pos + Vec2::new(-sx, sy),
                pos + Vec2::new(sx, -sy),
                Color::srgb(1.0, 0.35, 0.2),
            );
        }
        let bar_w = (half.x * 1.6).max(24.0);
        let mat_frac = (site.total_delivered() / site.total_required().max(1.0)).clamp(0.0, 1.0);
        let work_frac = (site.work_done / site.work_required.max(0.1)).clamp(0.0, 1.0);
        draw_mini_bar(
            &mut gizmos,
            pos + Vec2::new(0.0, half.y + 6.0),
            bar_w,
            mat_frac,
            Color::srgb(0.85, 0.85, 0.92),
        );
        draw_mini_bar(
            &mut gizmos,
            pos + Vec2::new(0.0, half.y + 11.0),
            bar_w,
            work_frac,
            Color::srgb(0.35, 0.92, 0.55),
        );
        if control.selected == Some(entity) {
            gizmos.rect_2d(
                Isometry2d::from_translation(pos),
                half * 2.0 + Vec2::splat(6.0),
                Color::srgb(1.0, 0.95, 0.3),
            );
        }
    }

    // 5. Completed buildings: type emblems, bars, power deficit, selection radius
    let mut fluid_connect_cells: HashSet<(Faction, (i32, i32))> = HashSet::new();
    let mut visible_road_cells: HashSet<(i32, i32)> = HashSet::new();
    for (entity, faction, bldg, tf, ..) in bldgs_q.iter() {
        let extras = nodes.bldg_extras_q.get(entity).ok();
        match bldg.kind {
            BuildingKind::Road => {
                let p = tf.translation.truncate();
                if *faction == Faction::Blue
                    || fog.is_visible(Faction::Blue, p)
                    || fog.blue_seen_buildings.contains(&entity)
                {
                    visible_road_cells.insert(world_to_build_grid(p, &cfg));
                }
            }
            BuildingKind::Pipe => {
                let c = extras
                    .and_then(|e| e.2)
                    .map(|p| p.cell)
                    .unwrap_or_else(|| world_to_build_grid(tf.translation.truncate(), &cfg));
                fluid_connect_cells.insert((*faction, c));
            }
            BuildingKind::WaterPump => {
                if let Some(wp) = extras.and_then(|e| e.1) {
                    fluid_connect_cells.insert((*faction, wp.land_cell));
                    fluid_connect_cells.insert((*faction, wp.water_cell));
                }
            }
            BuildingKind::PowerPlant
            | BuildingKind::Pumpjack
            | BuildingKind::StorageTank
            | BuildingKind::OilRefinery
            | BuildingKind::ChemicalPlant
            | BuildingKind::FuelingStation => {
                let half = extras
                    .and_then(|e| e.0)
                    .map(|h| h.0)
                    .unwrap_or_else(|| bldg.kind.half_extents(&cfg));
                for c in footprint_grid_cells(tf.translation.truncate(), half, &cfg) {
                    fluid_connect_cells.insert((*faction, c));
                }
            }
            _ => {}
        }
    }

    type LineTrackMap = HashMap<(Faction, u64), Vec<(usize, Vec2, f32)>>;
    let mut line_tracks: LineTrackMap = HashMap::new();
    let mut selected_line_id: Option<u64> = None;
    let placing_power_pole = control.placing == Some(BuildingKind::PowerPole);
    for (
        entity,
        faction,
        bldg,
        tf,
        br,
        health,
        pstatus,
        demo,
        trench,
        prod_paused,
        factory_state,
        line_tile,
    ) in bldgs_q.iter()
    {
        let pos = tf.translation.truncate();
        let is_vis = *faction == Faction::Blue
            || fog.is_visible(Faction::Blue, pos)
            || (bldg.kind == BuildingKind::Road && fog.blue_seen_buildings.contains(&entity));
        if !is_vis {
            continue;
        }
        let extras = nodes.bldg_extras_q.get(entity).ok();
        let half = extras
            .and_then(|e| e.0)
            .map(|h| h.0)
            .unwrap_or_else(|| bldg.kind.half_extents(&cfg));
        let r = half.x.min(half.y);
        let selected = control.selected == Some(entity);
        if let Some(lt) = line_tile {
            line_tracks
                .entry((*faction, lt.line_id))
                .or_default()
                .push((lt.order, pos, pstatus.efficiency));
            if selected && *faction == Faction::Blue {
                selected_line_id = Some(lt.line_id);
            }
        }
        if !selected && !placing_power_pole && !view.contains(pos, half.x.max(half.y) + 80.0) {
            continue;
        }

        // Crisp border matching the exact grid footprint occupied by this building
        if !matches!(
            bldg.kind,
            BuildingKind::Trench
                | BuildingKind::TransportLine
                | BuildingKind::Pipe
                | BuildingKind::PowerPole
                | BuildingKind::Road
        ) {
            gizmos.rect_2d(
                Isometry2d::from_translation(pos),
                (half * 2.0 - Vec2::splat(4.0)).max(Vec2::splat(6.0)),
                faction.accent_color().with_alpha(0.55),
            );
        }

        // Distinctive crisp inner geometric symbols so buildings are readable at a glance
        match bldg.kind {
            BuildingKind::PowerPlant => {
                let pstate = extras.and_then(|e| e.3);
                let col = if pstate.is_some_and(|ps| ps.generating) {
                    Color::srgb(1.0, 0.92, 0.25)
                } else if pstate.is_some_and(|ps| ps.water_connected) {
                    Color::srgb(0.95, 0.56, 0.18)
                } else {
                    Color::srgb(0.95, 0.32, 0.28)
                };
                gizmos.circle_2d(Isometry2d::from_translation(pos), r * 0.48, col);
                gizmos.circle_2d(
                    Isometry2d::from_translation(pos),
                    r * 0.24,
                    if pstate.is_some_and(|ps| ps.water_connected) {
                        Color::srgb(0.28, 0.78, 1.0)
                    } else {
                        Color::srgba(0.6, 0.3, 0.3, 0.8)
                    },
                );
            }
            BuildingKind::WaterPump => {
                if let Some(wp) = extras.and_then(|e| e.1) {
                    let lpos = build_grid_to_world(wp.land_cell.0, wp.land_cell.1, &cfg);
                    let wpos = build_grid_to_world(wp.water_cell.0, wp.water_cell.1, &cfg);
                    let intake_col = if wp.has_water {
                        Color::srgb(0.32, 0.88, 1.0)
                    } else {
                        Color::srgb(0.75, 0.38, 0.32)
                    };
                    gizmos.circle_2d(Isometry2d::from_translation(wpos), r * 0.52, intake_col);
                    gizmos.rect_2d(
                        Isometry2d::from_translation(lpos),
                        Vec2::splat(r * 0.95),
                        Color::srgb(0.82, 0.90, 0.98),
                    );
                    gizmos.line_2d(wpos, lpos, intake_col);
                }
            }
            BuildingKind::Pipe => {
                let cell = extras
                    .and_then(|e| e.2)
                    .map(|p| p.cell)
                    .unwrap_or_else(|| world_to_build_grid(pos, &cfg));
                let conflicted = nodes.pipe_net.conflicted_cells.contains(&cell);
                let wet = nodes.pipe_net.pressurized_cells.contains(&cell);
                let fluid_opt = nodes.pipe_net.cell_fluids.get(&cell).copied();
                let pipe_col = if conflicted {
                    Color::srgb(0.98, 0.25, 0.20)
                } else if let Some(fk) = fluid_opt {
                    fluid_color(fk)
                } else if wet {
                    fluid_color(FluidKind::Water)
                } else {
                    Color::srgb(0.54, 0.62, 0.70)
                };
                let flow_col = if let Some(fk) = fluid_opt {
                    fluid_color(fk).lighter(0.22)
                } else {
                    Color::srgba(0.62, 0.94, 1.0, 0.85)
                };
                let half_g = cfg.map.build_grid_size * 0.5;
                gizmos.circle_2d(Isometry2d::from_translation(pos), 5.5, pipe_col);
                for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    if fluid_connect_cells.contains(&(*faction, (cell.0 + dx, cell.1 + dy))) {
                        let edge = pos + Vec2::new(dx as f32 * half_g, dy as f32 * half_g);
                        let perp = Vec2::new(-dy as f32, dx as f32) * 3.5;
                        gizmos.line_2d(pos + perp, edge + perp, pipe_col);
                        gizmos.line_2d(pos - perp, edge - perp, pipe_col);
                        if wet && !conflicted {
                            gizmos.line_2d(pos, edge, flow_col);
                        }
                    }
                }
                if conflicted {
                    let s = 6.5;
                    gizmos.line_2d(pos + Vec2::new(-s, -s), pos + Vec2::new(s, s), pipe_col);
                    gizmos.line_2d(pos + Vec2::new(-s, s), pos + Vec2::new(s, -s), pipe_col);
                }
            }
            BuildingKind::Pumpjack => {
                let pj = extras.and_then(|e| e.6.0);
                let pumping = pj.is_some_and(|p| p.last_pumped_rate > 0.05);
                let has_oil = pj.is_none_or(|p| p.has_oil);
                let beam_col = if pumping {
                    Color::srgb(0.95, 0.76, 0.25)
                } else if has_oil {
                    Color::srgb(0.68, 0.66, 0.74)
                } else {
                    Color::srgb(0.75, 0.32, 0.28)
                };
                let s = r * 0.62;
                gizmos.line_2d(
                    pos + Vec2::new(-s, -s * 0.6),
                    pos + Vec2::new(0.0, s * 0.6),
                    beam_col,
                );
                gizmos.line_2d(
                    pos + Vec2::new(s, -s * 0.6),
                    pos + Vec2::new(0.0, s * 0.6),
                    beam_col,
                );
                gizmos.line_2d(
                    pos + Vec2::new(-s * 0.85, s * 0.35),
                    pos + Vec2::new(s * 0.85, -s * 0.05),
                    beam_col,
                );
                gizmos.circle_2d(
                    Isometry2d::from_translation(pos),
                    r * 0.26,
                    if has_oil {
                        fluid_color(FluidKind::CrudeOil)
                    } else {
                        Color::srgb(0.65, 0.25, 0.25)
                    },
                );
            }
            BuildingKind::StorageTank => {
                let tank = extras.and_then(|e| e.6.1);
                let bound = tank.and_then(|t| t.bound_fluid());
                let fill_frac = tank
                    .map(|t| (t.amount / t.capacity.max(1.0)).clamp(0.0, 1.0))
                    .unwrap_or(0.0);
                let ring_col = bound
                    .map(fluid_color)
                    .unwrap_or_else(|| Color::srgb(0.72, 0.78, 0.86));
                gizmos.circle_2d(Isometry2d::from_translation(pos), r * 0.78, ring_col);
                if fill_frac > 0.01 {
                    let inner_r = (r * 0.20 + r * 0.50 * fill_frac).min(r * 0.72);
                    gizmos.circle_2d(
                        Isometry2d::from_translation(pos),
                        inner_r,
                        ring_col.lighter(0.18),
                    );
                } else if bound.is_some() {
                    gizmos.circle_2d(
                        Isometry2d::from_translation(pos),
                        r * 0.26,
                        ring_col.with_alpha(0.55),
                    );
                }
            }
            BuildingKind::OilRefinery => {
                let ref_st = extras.and_then(|e| e.6.2);
                let crude_col = if ref_st
                    .is_some_and(|st| st.crude_pipe_connected || st.crude_in > FLUID_EMPTY_EPS)
                {
                    fluid_color(FluidKind::CrudeOil).lighter(0.20)
                } else {
                    Color::srgb(0.45, 0.45, 0.50)
                };
                let diesel_col = if ref_st
                    .is_some_and(|st| st.diesel_pipe_connected || st.diesel_out > FLUID_EMPTY_EPS)
                {
                    fluid_color(FluidKind::Diesel)
                } else {
                    Color::srgb(0.55, 0.48, 0.35)
                };
                gizmos.circle_2d(
                    Isometry2d::from_translation(pos + Vec2::new(-r * 0.36, 0.0)),
                    r * 0.30,
                    crude_col,
                );
                gizmos.circle_2d(
                    Isometry2d::from_translation(pos + Vec2::new(r * 0.36, 0.0)),
                    r * 0.30,
                    diesel_col,
                );
                gizmos.line_2d(
                    pos + Vec2::new(-r * 0.10, r * 0.18),
                    pos + Vec2::new(r * 0.10, r * 0.18),
                    Color::srgb(0.95, 0.85, 0.30),
                );
                gizmos.line_2d(
                    pos + Vec2::new(-r * 0.10, -r * 0.18),
                    pos + Vec2::new(r * 0.10, -r * 0.18),
                    diesel_col,
                );
            }
            BuildingKind::ChemicalPlant => {
                let chem = extras.and_then(|e| e.6.3);
                let in_col = chem
                    .and_then(|st| st.effective_recipe().and_then(|r| r.fluid_input()))
                    .map(|fk| {
                        if chem.is_some_and(|st| {
                            st.input_pipes_connected[fk.index()]
                                || st.fluid_in_amount(fk) > FLUID_EMPTY_EPS
                        }) {
                            fluid_color(fk)
                        } else {
                            fluid_color(fk).with_alpha(0.45)
                        }
                    })
                    .unwrap_or(Color::srgb(0.56, 0.62, 0.66));
                let out_col = if chem.is_some_and(|st| st.switch_timer > 0.0) {
                    Color::srgb(1.0, 0.72, 0.24)
                } else if let Some(of) =
                    chem.and_then(|st| st.effective_recipe().and_then(|r| r.fluid_output()))
                {
                    if chem.is_some_and(|st| st.output_pipe_connected) {
                        fluid_color(of)
                    } else {
                        fluid_color(of).with_alpha(0.45)
                    }
                } else {
                    Color::srgb(0.78, 0.84, 0.72)
                };
                gizmos.circle_2d(
                    Isometry2d::from_translation(pos + Vec2::new(-r * 0.32, -r * 0.15)),
                    r * 0.26,
                    in_col,
                );
                gizmos.circle_2d(
                    Isometry2d::from_translation(pos + Vec2::new(r * 0.32, r * 0.15)),
                    r * 0.26,
                    out_col,
                );
                gizmos.line_2d(
                    pos + Vec2::new(-r * 0.15, -r * 0.05),
                    pos + Vec2::new(r * 0.15, r * 0.05),
                    out_col,
                );
            }
            BuildingKind::FuelingStation => {
                let diesel_col = fluid_color(FluidKind::Diesel);
                let (solid_center, solid_half) = BuildingKind::fueling_solid_box(pos, &cfg);
                let sr = solid_half.x.min(solid_half.y);
                let tank = extras.and_then(|e| e.6.1);
                let fst = extras.and_then(|e| e.6.4);
                let has_diesel =
                    tank.is_some_and(|t| t.amount_of(FluidKind::Diesel) > FLUID_EMPTY_EPS);
                let pump_col = if has_diesel {
                    diesel_col
                } else {
                    Color::srgb(0.65, 0.55, 0.42)
                };
                // Solid impassable 2x2 pump/manifold half on the left
                gizmos.rect_2d(
                    Isometry2d::from_translation(solid_center),
                    (solid_half * 2.0 - Vec2::splat(4.0)).max(Vec2::splat(8.0)),
                    pump_col.with_alpha(0.75),
                );
                gizmos.circle_2d(
                    Isometry2d::from_translation(solid_center),
                    sr * 0.48,
                    pump_col,
                );
                if let Some(t) = tank
                    && t.amount_of(FluidKind::Diesel) > FLUID_EMPTY_EPS
                {
                    let frac = (t.amount / t.capacity.max(1.0)).clamp(0.18, 1.0);
                    gizmos.circle_2d(
                        Isometry2d::from_translation(solid_center),
                        sr * 0.36 * frac,
                        diesel_col.lighter(0.20),
                    );
                }
                // 4 traversable refueling bays on the right half
                let g = cfg.map.build_grid_size.max(8.0);
                let bays = BuildingKind::fueling_bay_slots(pos, &cfg);
                for (idx, &bay_pos) in bays.iter().enumerate() {
                    let occupied = fst.is_some_and(|st| st.slots[idx].is_some());
                    let pad_col = if occupied {
                        diesel_col.lighter(0.22)
                    } else if has_diesel {
                        diesel_col.with_alpha(0.55)
                    } else {
                        Color::srgba(0.65, 0.52, 0.38, 0.38)
                    };
                    gizmos.rect_2d(
                        Isometry2d::from_translation(bay_pos),
                        Vec2::splat((g - 6.0).max(8.0)),
                        pad_col,
                    );
                }
            }
            BuildingKind::LaunchStation => {
                let g = cfg.map.build_grid_size.max(8.0);
                let ls_opt = extras.and_then(|e| e.6.5);
                // Solid impassable 1x2 control/hangar structure on the leftmost column
                let (solid_center, solid_half) = BuildingKind::launch_station_solid_box(pos, &cfg);
                let tower_col = Color::srgba(0.68, 0.88, 1.0, 0.85);
                gizmos.rect_2d(
                    Isometry2d::from_translation(solid_center),
                    (solid_half * 2.0 - Vec2::splat(4.0)).max(Vec2::splat(8.0)),
                    tower_col.with_alpha(0.75),
                );
                let sr = solid_half.x.min(solid_half.y);
                gizmos.circle_2d(
                    Isometry2d::from_translation(solid_center + Vec2::new(0.0, g * 0.45)),
                    sr * 0.45,
                    tower_col,
                );
                gizmos.rect_2d(
                    Isometry2d::from_translation(solid_center + Vec2::new(0.0, -g * 0.45)),
                    Vec2::splat(sr * 0.85),
                    tower_col.with_alpha(0.75),
                );
                let pads = BuildingKind::launch_pad_slots(pos, &cfg);
                for (idx, &pad_pos) in pads.iter().enumerate() {
                    let occupied = ls_opt.is_some_and(|st| st.pads[idx].is_some());
                    let pad_col = if occupied {
                        Color::srgba(0.32, 0.96, 0.78, 0.90)
                    } else {
                        Color::srgba(0.55, 0.80, 1.0, 0.50)
                    };
                    gizmos.rect_2d(
                        Isometry2d::from_translation(pad_pos),
                        Vec2::splat((g - 6.0).max(8.0)),
                        pad_col,
                    );
                    gizmos.circle_2d(
                        Isometry2d::from_translation(pad_pos),
                        (g * 0.28).max(5.0),
                        pad_col.with_alpha(0.75),
                    );
                    // Crisp "H" pad marking
                    let hs = (g * 0.14).max(3.0);
                    gizmos.line_2d(
                        pad_pos + Vec2::new(-hs, -hs),
                        pad_pos + Vec2::new(-hs, hs),
                        pad_col,
                    );
                    gizmos.line_2d(
                        pad_pos + Vec2::new(hs, -hs),
                        pad_pos + Vec2::new(hs, hs),
                        pad_col,
                    );
                    gizmos.line_2d(
                        pad_pos + Vec2::new(-hs, 0.0),
                        pad_pos + Vec2::new(hs, 0.0),
                        pad_col,
                    );
                }
            }
            BuildingKind::DroneCenter => {
                let dc_opt = extras.and_then(|e| e.6.6);
                let frame_col = if pstatus.efficiency > 0.05 {
                    Color::srgba(0.45, 0.88, 1.0, 0.90)
                } else {
                    Color::srgba(0.55, 0.55, 0.62, 0.55)
                };
                gizmos.rect_2d(
                    Isometry2d::from_translation(pos),
                    (half * 2.0 - Vec2::splat(6.0)).max(Vec2::splat(10.0)),
                    frame_col,
                );
                // Draw 4 inner module quadrants reflecting each customizable slot
                let qx = half.x * 0.44;
                let qy = half.y * 0.44;
                let q_offsets = [
                    Vec2::new(-qx, qy),
                    Vec2::new(qx, qy),
                    Vec2::new(-qx, -qy),
                    Vec2::new(qx, -qy),
                ];
                let q_size = Vec2::new((half.x * 0.68).max(8.0), (half.y * 0.68).max(8.0));
                let cat_color = |cat: DroneCategory| -> Color {
                    match cat {
                        DroneCategory::Worker => Color::srgb(0.35, 0.92, 0.72),
                        DroneCategory::Support => Color::srgb(0.45, 0.85, 0.35),
                        DroneCategory::Aerial => Color::srgb(0.42, 0.84, 1.0),
                        DroneCategory::Combat => Color::srgb(1.0, 0.52, 0.28),
                    }
                };
                for (idx, &off) in q_offsets.iter().enumerate() {
                    let qp = pos + off;
                    let slot = dc_opt.map(|dc| dc.slots[idx]).unwrap_or_default();
                    match slot {
                        DroneCenterModuleSlot::Empty => {
                            gizmos.rect_2d(
                                Isometry2d::from_translation(qp),
                                q_size,
                                Color::srgba(0.48, 0.54, 0.64, 0.35),
                            );
                        }
                        DroneCenterModuleSlot::WaitingResources { category } => {
                            let c = cat_color(category).with_alpha(0.55);
                            gizmos.rect_2d(Isometry2d::from_translation(qp), q_size, c);
                        }
                        DroneCenterModuleSlot::Constructing { category, .. } => {
                            let c = cat_color(category);
                            gizmos.rect_2d(
                                Isometry2d::from_translation(qp),
                                q_size,
                                c.with_alpha(0.75),
                            );
                            let frac = slot.progress_fraction();
                            gizmos.circle_2d(
                                Isometry2d::from_translation(qp),
                                (q_size.x * 0.36 * frac).max(2.5),
                                c,
                            );
                        }
                        DroneCenterModuleSlot::Active { category } => {
                            let alpha = if pstatus.efficiency > 0.05 {
                                0.95
                            } else {
                                0.35
                            };
                            let c = cat_color(category).with_alpha(alpha);
                            gizmos.rect_2d(Isometry2d::from_translation(qp), q_size, c);
                            gizmos.circle_2d(
                                Isometry2d::from_translation(qp),
                                (q_size.x * 0.34).max(3.0),
                                c,
                            );
                        }
                        DroneCenterModuleSlot::Demolishing { .. } => {
                            let c = Color::srgba(1.0, 0.32, 0.22, 0.85);
                            gizmos.rect_2d(Isometry2d::from_translation(qp), q_size, c);
                            let arm = q_size.x * 0.32;
                            gizmos.line_2d(qp + Vec2::new(-arm, -arm), qp + Vec2::new(arm, arm), c);
                            gizmos.line_2d(qp + Vec2::new(-arm, arm), qp + Vec2::new(arm, -arm), c);
                        }
                    }
                }
            }
            BuildingKind::PowerPole => {
                let energized = extras.and_then(|e| e.4).is_some_and(|pn| pn.energized);
                let col = if energized {
                    Color::srgb(1.0, 0.92, 0.25)
                } else {
                    Color::srgb(0.55, 0.60, 0.66)
                };
                let pr = bldg.kind.stats(&cfg).radius.min(r - 4.0).max(7.0);
                gizmos.circle_2d(Isometry2d::from_translation(pos), pr * 0.72, col);
                let s = pr * 0.45;
                gizmos.line_2d(pos + Vec2::new(-s, 0.0), pos + Vec2::new(s, 0.0), col);
                gizmos.line_2d(pos + Vec2::new(0.0, -s), pos + Vec2::new(0.0, s), col);
                if selected || (placing_power_pole && *faction == Faction::Blue) {
                    let ring_col = if selected {
                        Color::srgba(1.0, 0.92, 0.30, 0.45)
                    } else {
                        Color::srgba(1.0, 0.92, 0.30, 0.22)
                    };
                    gizmos.circle_2d(
                        Isometry2d::from_translation(pos),
                        bldg.kind.stats(&cfg).service_radius,
                        ring_col,
                    );
                }
            }
            BuildingKind::RepairStation => {
                let s = r * 0.42;
                gizmos.line_2d(
                    pos + Vec2::new(-s, 0.0),
                    pos + Vec2::new(s, 0.0),
                    Color::srgb(0.4, 1.0, 0.45),
                );
                gizmos.line_2d(
                    pos + Vec2::new(0.0, -s),
                    pos + Vec2::new(0.0, s),
                    Color::srgb(0.4, 1.0, 0.45),
                );
                if selected {
                    gizmos.circle_2d(
                        Isometry2d::from_translation(pos),
                        bldg.kind.stats(&cfg).service_radius,
                        Color::srgba(0.4, 1.0, 0.45, 0.4),
                    );
                }
            }
            BuildingKind::AmmoDepot => {
                gizmos.rect_2d(
                    Isometry2d::from_translation(pos),
                    Vec2::splat(r * 0.7),
                    Color::srgb(1.0, 0.72, 0.2),
                );
                if selected {
                    gizmos.circle_2d(
                        Isometry2d::from_translation(pos),
                        bldg.kind.stats(&cfg).service_radius,
                        Color::srgba(1.0, 0.72, 0.2, 0.4),
                    );
                }
            }
            BuildingKind::SupplyCache => {
                let col = Color::srgb(0.95, 0.78, 0.28);
                gizmos.rect_2d(
                    Isometry2d::from_translation(pos),
                    Vec2::splat(r * 0.95),
                    col,
                );
                let s = r * 0.32;
                gizmos.line_2d(
                    pos + Vec2::new(-s, 0.0),
                    pos + Vec2::new(s, 0.0),
                    Color::srgb(0.35, 0.95, 0.75),
                );
                gizmos.line_2d(
                    pos + Vec2::new(0.0, -s),
                    pos + Vec2::new(0.0, s),
                    Color::srgb(0.35, 0.95, 0.75),
                );
                if selected {
                    gizmos.circle_2d(
                        Isometry2d::from_translation(pos),
                        bldg.kind.stats(&cfg).service_radius,
                        Color::srgba(0.95, 0.78, 0.28, 0.4),
                    );
                }
            }
            BuildingKind::Smelter => {
                gizmos.circle_2d(
                    Isometry2d::from_translation(pos),
                    r * 0.42,
                    Color::srgb(1.0, 0.42, 0.15),
                );
            }
            BuildingKind::RecyclingPlant => {
                let col = Color::srgb(0.32, 0.88, 0.62);
                let (solid_center, solid_half) = BuildingKind::recycling_solid_box(pos, &cfg);
                let sr = solid_half.x.min(solid_half.y);
                // Solid impassable 2x2 structure outline + emblem on the left half
                gizmos.rect_2d(
                    Isometry2d::from_translation(solid_center),
                    (solid_half * 2.0 - Vec2::splat(4.0)).max(Vec2::splat(8.0)),
                    col.with_alpha(0.65),
                );
                gizmos.circle_2d(Isometry2d::from_translation(solid_center), sr * 0.52, col);
                gizmos.rect_2d(
                    Isometry2d::new(solid_center, Rot2::radians(std::f32::consts::FRAC_PI_4)),
                    Vec2::splat(sr * 0.48),
                    col,
                );
                // Passable 4-tile sorting bay in the middle 2x2
                let g = cfg.map.build_grid_size.max(8.0);
                let slots = BuildingKind::recycling_work_slots(pos, &cfg);
                let rp_state = extras.and_then(|e| e.5);
                for (idx, &slot_pos) in slots.iter().enumerate() {
                    let occupied = rp_state.is_some_and(|st| st.slots[idx].is_some());
                    let pad_col = if occupied {
                        Color::srgba(0.35, 1.0, 0.65, 0.92)
                    } else {
                        Color::srgba(0.32, 0.88, 0.62, 0.42)
                    };
                    gizmos.rect_2d(
                        Isometry2d::from_translation(slot_pos),
                        Vec2::splat((g - 6.0).max(8.0)),
                        pad_col,
                    );
                }
                // Passable 2x2 decommissioning bay on the right third
                let (bay_center, bay_half) = BuildingKind::recycling_decommission_bay(pos, &cfg);
                let decomm_job = rp_state.and_then(|st| st.decommission_job);
                let bay_col = if decomm_job.is_some() {
                    Color::srgba(0.98, 0.66, 0.25, 0.92)
                } else {
                    Color::srgba(0.85, 0.62, 0.28, 0.55)
                };
                gizmos.rect_2d(
                    Isometry2d::from_translation(bay_center),
                    (bay_half * 2.0 - Vec2::splat(6.0)).max(Vec2::splat(10.0)),
                    bay_col,
                );
                let br_inner = (bay_half.x.min(bay_half.y) - 8.0).max(6.0);
                if let Some(job) = decomm_job {
                    // Visual-only scrap pile rendered inside the decommissioning bay while dismantling
                    let frac = job.fraction();
                    let scale = (1.0 - frac * 0.45).clamp(0.45, 1.0);
                    let pile_r = (g * 0.52) * scale;
                    let scrap_col = Color::srgb(0.84, 0.54, 0.28);
                    let metal_col = Color::srgb(0.78, 0.82, 0.88);
                    gizmos.circle_2d(
                        Isometry2d::from_translation(bay_center),
                        pile_r,
                        scrap_col.with_alpha(0.88),
                    );
                    gizmos.line_2d(
                        bay_center + Vec2::new(-pile_r * 0.85, -pile_r * 0.55),
                        bay_center + Vec2::new(pile_r * 0.85, pile_r * 0.55),
                        metal_col,
                    );
                    gizmos.line_2d(
                        bay_center + Vec2::new(-pile_r * 0.65, pile_r * 0.75),
                        bay_center + Vec2::new(pile_r * 0.70, -pile_r * 0.70),
                        metal_col,
                    );
                    gizmos.rect_2d(
                        Isometry2d::new(
                            bay_center + Vec2::new(pile_r * 0.28, -pile_r * 0.22),
                            Rot2::radians(0.4),
                        ),
                        Vec2::splat(pile_r * 0.75),
                        scrap_col,
                    );
                    // Progress bar along the bottom edge of the decommissioning bay
                    let bar_w = (bay_half.x * 1.5).max(20.0);
                    let bar_y = bay_center.y - bay_half.y + 6.0;
                    let x0 = bay_center.x - bar_w * 0.5;
                    gizmos.line_2d(
                        Vec2::new(x0, bar_y),
                        Vec2::new(x0 + bar_w, bar_y),
                        Color::srgba(0.18, 0.20, 0.24, 0.90),
                    );
                    gizmos.line_2d(
                        Vec2::new(x0, bar_y),
                        Vec2::new(x0 + bar_w * frac, bar_y),
                        Color::srgb(0.98, 0.74, 0.26),
                    );
                } else {
                    // Subtle bay crosshair when unoccupied
                    let arm = br_inner * 0.45;
                    gizmos.line_2d(
                        bay_center + Vec2::new(-arm, -arm),
                        bay_center + Vec2::new(arm, arm),
                        bay_col.with_alpha(0.35),
                    );
                    gizmos.line_2d(
                        bay_center + Vec2::new(-arm, arm),
                        bay_center + Vec2::new(arm, -arm),
                        bay_col.with_alpha(0.35),
                    );
                }
                if control.assigning_recycling.is_some() && *faction == Faction::Blue {
                    gizmos.rect_2d(
                        Isometry2d::from_translation(pos),
                        half * 2.0 + Vec2::splat(4.0),
                        Color::srgba(0.35, 1.0, 0.65, 0.85),
                    );
                }
            }
            BuildingKind::Factory => {
                gizmos.rect_2d(
                    Isometry2d::from_translation(pos),
                    Vec2::splat(r * 0.9),
                    Color::srgb(0.92, 0.95, 1.0),
                );
                // Section indicator inside Factory emblem: Drones (cyan), Ammo (orange), Metals (silver)
                match factory_state
                    .and_then(|f| f.effective_recipe())
                    .map(|r| r.section())
                {
                    Some(FactorySection::WorkerDrones) => {
                        gizmos.circle_2d(
                            Isometry2d::from_translation(pos),
                            r * 0.24,
                            Color::srgb(0.45, 0.85, 1.0),
                        );
                    }
                    Some(FactorySection::SupportDrones) => {
                        gizmos.circle_2d(
                            Isometry2d::from_translation(pos),
                            r * 0.24,
                            Color::srgb(0.45, 0.95, 0.55),
                        );
                    }
                    Some(FactorySection::CombatDrones) => {
                        gizmos.circle_2d(
                            Isometry2d::from_translation(pos),
                            r * 0.24,
                            Color::srgb(1.0, 0.42, 0.42),
                        );
                    }
                    Some(FactorySection::AerialDrones) => {
                        let col = Color::srgb(0.35, 0.96, 0.96);
                        let s = r * 0.26;
                        gizmos.line_2d(
                            pos + Vec2::new(-s, -s * 0.5),
                            pos + Vec2::new(0.0, s * 0.7),
                            col,
                        );
                        gizmos.line_2d(
                            pos + Vec2::new(s, -s * 0.5),
                            pos + Vec2::new(0.0, s * 0.7),
                            col,
                        );
                    }
                    Some(FactorySection::Ammo) => {
                        gizmos.circle_2d(
                            Isometry2d::from_translation(pos),
                            r * 0.24,
                            Color::srgb(1.0, 0.65, 0.15),
                        );
                    }
                    Some(FactorySection::Metals) => {
                        gizmos.rect_2d(
                            Isometry2d::from_translation(pos),
                            Vec2::splat(r * 0.42),
                            Color::srgb(0.76, 0.82, 0.88),
                        );
                    }
                    Some(FactorySection::Components) => {
                        gizmos.rect_2d(
                            Isometry2d::from_translation(pos),
                            Vec2::new(r * 0.44, r * 0.32),
                            Color::srgb(0.42, 0.98, 0.52),
                        );
                    }
                    None => {}
                }
            }
            BuildingKind::Warehouse => {
                gizmos.line_2d(
                    pos + Vec2::new(-r * 0.55, -r * 0.25),
                    pos + Vec2::new(r * 0.55, -r * 0.25),
                    Color::srgb(0.85, 0.85, 0.85),
                );
                gizmos.line_2d(
                    pos + Vec2::new(-r * 0.55, r * 0.25),
                    pos + Vec2::new(r * 0.55, r * 0.25),
                    Color::srgb(0.85, 0.85, 0.85),
                );
            }
            BuildingKind::ParkingStation => {
                gizmos.rect_2d(
                    Isometry2d::from_translation(pos),
                    Vec2::new(r * 1.1, r * 0.55),
                    Color::srgb(0.75, 0.88, 0.95),
                );
            }
            BuildingKind::Trench => {
                let (_, _, angle) = tf.rotation.to_euler(EulerRot::XYZ);
                let iso = Isometry2d::new(pos, Rot2::radians(angle));
                gizmos.rect_2d(
                    iso,
                    Vec2::new(r * 1.9, r * 0.9),
                    Color::srgba(0.62, 0.50, 0.34, 0.85),
                );
                if let Some(ts) = trench
                    && !ts.occupants.is_empty()
                {
                    gizmos.rect_2d(iso, Vec2::new(r * 2.05, r * 1.05), faction.accent_color());
                }
            }
            BuildingKind::TransportLine => {
                let col = if pstatus.efficiency > 0.05 {
                    Color::srgba(0.32, 0.82, 0.98, 0.70)
                } else {
                    Color::srgba(0.85, 0.42, 0.22, 0.65)
                };
                gizmos.rect_2d(
                    Isometry2d::from_translation(pos),
                    Vec2::splat(r * 1.65),
                    col.with_alpha(0.35),
                );
                gizmos.circle_2d(Isometry2d::from_translation(pos), r * 0.20, col);
            }
            BuildingKind::Road => {
                let cell = world_to_build_grid(pos, &cfg);
                let half_g = cfg.map.build_grid_size * 0.5;
                let curb_col = Color::srgba(0.58, 0.61, 0.66, 0.72);
                let has_n = visible_road_cells.contains(&(cell.0, cell.1 + 1));
                let has_s = visible_road_cells.contains(&(cell.0, cell.1 - 1));
                let has_e = visible_road_cells.contains(&(cell.0 + 1, cell.1));
                let has_w = visible_road_cells.contains(&(cell.0 - 1, cell.1));
                // Seamless outer curb edges strictly along the exact tile boundary where a road
                // borders non-road terrain so corners meet flush with zero cross-tick overhang
                if !has_n {
                    gizmos.line_2d(
                        pos + Vec2::new(-half_g, half_g),
                        pos + Vec2::new(half_g, half_g),
                        curb_col,
                    );
                }
                if !has_s {
                    gizmos.line_2d(
                        pos + Vec2::new(-half_g, -half_g),
                        pos + Vec2::new(half_g, -half_g),
                        curb_col,
                    );
                }
                if !has_e {
                    gizmos.line_2d(
                        pos + Vec2::new(half_g, -half_g),
                        pos + Vec2::new(half_g, half_g),
                        curb_col,
                    );
                }
                if !has_w {
                    gizmos.line_2d(
                        pos + Vec2::new(-half_g, -half_g),
                        pos + Vec2::new(-half_g, half_g),
                        curb_col,
                    );
                }
                // Subtle dashed yellow lane divider down the center seam of straight 2-wide & 4-wide stretches
                let dash_col = Color::srgba(0.86, 0.76, 0.34, 0.50);
                let is_ew_2_center = has_n
                    && !has_s
                    && !visible_road_cells.contains(&(cell.0, cell.1 + 2))
                    && has_e
                    && has_w;
                let is_ew_4_center = has_n
                    && has_s
                    && !visible_road_cells.contains(&(cell.0, cell.1 - 2))
                    && visible_road_cells.contains(&(cell.0, cell.1 + 2))
                    && !visible_road_cells.contains(&(cell.0, cell.1 + 3))
                    && has_e
                    && has_w;
                if (is_ew_2_center || is_ew_4_center) && cell.0.rem_euclid(2) == 0 {
                    gizmos.line_2d(
                        pos + Vec2::new(-half_g * 0.55, half_g),
                        pos + Vec2::new(half_g * 0.55, half_g),
                        dash_col,
                    );
                }
                let is_ns_2_center = has_e
                    && !has_w
                    && !visible_road_cells.contains(&(cell.0 + 2, cell.1))
                    && has_n
                    && has_s;
                let is_ns_4_center = has_e
                    && has_w
                    && !visible_road_cells.contains(&(cell.0 - 2, cell.1))
                    && visible_road_cells.contains(&(cell.0 + 2, cell.1))
                    && !visible_road_cells.contains(&(cell.0 + 3, cell.1))
                    && has_n
                    && has_s;
                if (is_ns_2_center || is_ns_4_center) && cell.1.rem_euclid(2) == 0 {
                    gizmos.line_2d(
                        pos + Vec2::new(half_g, -half_g * 0.55),
                        pos + Vec2::new(half_g, half_g * 0.55),
                        dash_col,
                    );
                }
            }
        }

        // Power shortage outline
        if bldg.kind.requires_power() && pstatus.efficiency < 0.99 {
            let col = if pstatus.efficiency <= 0.01 {
                Color::srgb(1.0, 0.2, 0.2)
            } else {
                Color::srgb(1.0, 0.8, 0.15)
            };
            gizmos.rect_2d(
                Isometry2d::from_translation(pos),
                half * 2.0 + Vec2::splat(2.0),
                col,
            );
        }

        // Demolition X marker
        if demo.is_some() {
            let sx = half.x * 0.75;
            let sy = half.y * 0.75;
            gizmos.line_2d(
                pos + Vec2::new(-sx, -sy),
                pos + Vec2::new(sx, sy),
                Color::srgb(1.0, 0.25, 0.2),
            );
            gizmos.line_2d(
                pos + Vec2::new(-sx, sy),
                pos + Vec2::new(sx, -sy),
                Color::srgb(1.0, 0.25, 0.2),
            );
        }

        // Manual production pause indicator (||)
        if prod_paused.is_some_and(|p| p.0) {
            let h = r * 0.42;
            let dx = r * 0.18;
            let col = Color::srgb(1.0, 0.88, 0.22);
            gizmos.line_2d(pos + Vec2::new(-dx, -h), pos + Vec2::new(-dx, h), col);
            gizmos.line_2d(pos + Vec2::new(dx, -h), pos + Vec2::new(dx, h), col);
        }

        // Health bar if damaged (omitted for Trenches and untargetable healthless Roads)
        if bldg.kind != BuildingKind::Trench && bldg.kind.has_health() && health.fraction() < 0.995
        {
            draw_mini_bar(
                &mut gizmos,
                pos + Vec2::new(0.0, half.y + 6.0),
                half.x * 1.7,
                health.fraction(),
                tier_color(health.tier(&cfg.health)),
            );
        }

        if selected {
            if bldg.kind == BuildingKind::Trench {
                gizmos.circle_2d(
                    Isometry2d::from_translation(pos),
                    br.0 + 6.0,
                    Color::srgb(1.0, 0.95, 0.3),
                );
            } else {
                gizmos.rect_2d(
                    Isometry2d::from_translation(pos),
                    half * 2.0 + Vec2::splat(6.0),
                    Color::srgb(1.0, 0.95, 0.3),
                );
            }
        }
    }

    // 5b. Continuous Transport Line rail overlays (connecting consecutive tiles per line_id)
    let assigned_blue_lines: HashSet<u64> = drones_q
        .iter()
        .filter_map(|(_, f, _, _, _, _, _, _, _, _, _, a, _, _, _)| {
            (*f == Faction::Blue)
                .then_some(a)
                .flatten()
                .map(|x| x.line_id)
        })
        .collect();
    let selected_drone_line_id: Option<u64> = control.selected.and_then(|sel| {
        drones_q
            .get(sel)
            .ok()
            .and_then(|(_, _, _, _, _, _, _, _, _, _, _, a, _, _, _)| a.map(|x| x.line_id))
    });
    let max_rail_step = cfg.map.build_grid_size * 1.25;
    for ((faction, line_id), mut pts) in line_tracks {
        pts.sort_by_key(|(ord, _, _)| *ord);
        let eff = pts.iter().map(|(_, _, e)| *e).fold(0.0_f32, f32::max);
        let is_highlighted = faction == Faction::Blue
            && (selected_line_id == Some(line_id) || selected_drone_line_id == Some(line_id));
        let rail_col = if is_highlighted {
            Color::srgba(1.0, 0.95, 0.32, 0.95)
        } else if control.assigning_transport.is_some() && faction == Faction::Blue {
            if assigned_blue_lines.contains(&line_id) {
                Color::srgba(1.0, 0.32, 0.25, 0.75)
            } else {
                Color::srgba(0.35, 0.98, 0.58, 0.95)
            }
        } else if eff > 0.05 {
            Color::srgba(0.35, 0.88, 1.0, 0.85)
        } else {
            Color::srgba(0.90, 0.40, 0.20, 0.75)
        };
        for pair in pts.windows(2) {
            let a = pair[0].1;
            let b = pair[1].1;
            if a.distance(b) <= max_rail_step {
                let dir = (b - a).normalize_or_zero();
                let perp = Vec2::new(-dir.y, dir.x);
                let rail_off = perp * 4.5;
                gizmos.line_2d(a + rail_off, b + rail_off, rail_col);
                gizmos.line_2d(a - rail_off, b - rail_off, rail_col);
                // Directional chevron pointing Start -> End
                let mid = (a + b) * 0.5;
                let tip = mid + dir * 5.0;
                let back = mid - dir * 3.0;
                gizmos.line_2d(back + perp * 4.5, tip, rail_col);
                gizmos.line_2d(back - perp * 4.5, tip, rail_col);
            }
        }
        if let Some(&(_, first, _)) = pts.first() {
            gizmos.rect_2d(
                Isometry2d::from_translation(first),
                Vec2::splat(8.0),
                rail_col,
            );
        }
        if let Some(&(_, last, _)) = pts.last() {
            gizmos.circle_2d(Isometry2d::from_translation(last), 6.0, rail_col);
        }
    }

    let selected_army_bg: Option<u32> = (control.open_menu == Some(RightMenu::Army))
        .then(|| {
            control
                .assigning_sector
                .map(|(gid, _)| gid)
                .or(control.selected_battle_group)
        })
        .flatten();

    // 6. Drones: bars, status rings, Hub mode/move lines, Artillery sector targets, Transport links
    for (
        entity,
        faction,
        drone,
        tf,
        br,
        health,
        (power, fuel),
        hub,
        combat,
        worker,
        prod_paused,
        assign,
        miner_assign,
        recycling_assign,
        (
            fluid_opt,
            over_cap,
            bg_member,
            is_embarked,
            troop_carrier,
            embarked_troops,
            mounted_weapon,
        ),
    ) in drones_q.iter()
    {
        if is_embarked {
            continue;
        }
        let pos = tf.translation.truncate();
        if *faction == Faction::Red && !fog.is_visible(Faction::Blue, pos) {
            continue;
        }
        let r = br.0;
        let selected = control.selected == Some(entity);
        if !selected && !view.contains(pos, r + 80.0) {
            continue;
        }

        // Hub visuals (tile-aligned square/rectangular structure with distinctive inner core emblem)
        if let Some(hs) = hub {
            if hs.mode == HubMode::Building {
                let hhalf = hub_half_extents(&cfg);
                let hr = hhalf.x.min(hhalf.y);
                gizmos.rect_2d(
                    Isometry2d::from_translation(pos),
                    (hhalf * 2.0 - Vec2::splat(4.0)).max(Vec2::splat(6.0)),
                    faction.accent_color().with_alpha(0.75),
                );
                gizmos.circle_2d(
                    Isometry2d::from_translation(pos),
                    hr * 0.56,
                    Color::srgb(0.95, 0.95, 1.0),
                );
                gizmos.circle_2d(
                    Isometry2d::from_translation(pos),
                    hr * 0.24,
                    faction.accent_color(),
                );
                if prod_paused.is_some_and(|p| p.0) {
                    let h = hr * 0.36;
                    let dx = hr * 0.15;
                    let col = Color::srgb(1.0, 0.88, 0.22);
                    gizmos.line_2d(pos + Vec2::new(-dx, -h), pos + Vec2::new(-dx, h), col);
                    gizmos.line_2d(pos + Vec2::new(dx, -h), pos + Vec2::new(dx, h), col);
                }
            } else if let Some(target) = hs.move_target
                && *faction == Faction::Blue
            {
                gizmos.line_2d(pos, target, Color::srgba(0.45, 0.85, 1.0, 0.75));
                gizmos.circle_2d(
                    Isometry2d::from_translation(target),
                    10.0,
                    Color::srgb(0.45, 0.85, 1.0),
                );
            }
        }

        // Health bar (always show when selected, or when damaged at readable zoom)
        let tier = health.tier(&cfg.health);
        if selected || (draw_micro_bars && health.fraction() < 0.99) {
            draw_mini_bar(
                &mut gizmos,
                pos + Vec2::new(0.0, r + 5.0),
                r * 2.0,
                health.fraction(),
                tier_color(tier),
            );
        }

        // Power / Diesel fuel bar (show when selected, or below 70% at readable zoom)
        let energy_frac = drone_energy_fraction(power, fuel);
        if selected || (draw_micro_bars && energy_frac < 0.70) {
            let energy_col = if fuel.is_some() {
                fluid_color(FluidKind::Diesel)
            } else {
                Color::srgb(0.3, 0.85, 1.0)
            };
            draw_mini_bar(
                &mut gizmos,
                pos + Vec2::new(0.0, r + 9.0),
                r * 2.0,
                energy_frac,
                energy_col,
            );
        }

        // Ammo bar for combat units (show when selected, or below 85% at readable zoom)
        if let Some(c) = combat {
            if selected || (draw_micro_bars && c.ammo_fraction() < 0.85) {
                draw_mini_bar(
                    &mut gizmos,
                    pos + Vec2::new(0.0, r + 13.0),
                    r * 2.0,
                    c.ammo_fraction(),
                    Color::srgb(1.0, 0.78, 0.2),
                );
            }
            if selected
                && drone.kind == DroneKind::Artillery
                && let Some(aim) = c.artillery_sector_target
            {
                gizmos.line_2d(pos, aim, Color::srgba(1.0, 0.65, 0.2, 0.6));
                gizmos.circle_2d(
                    Isometry2d::from_translation(aim),
                    55.0,
                    Color::srgba(1.0, 0.55, 0.15, 0.55),
                );
            }
            // Commander gold command emblem (outer chevron ring + inner pip)
            if drone.kind == DroneKind::Commander {
                let cmd_col = Color::srgb(1.0, 0.86, 0.22);
                let cr = r * 0.62;
                gizmos.circle_2d(Isometry2d::from_translation(pos), r + 2.5, cmd_col);
                gizmos.line_2d(
                    pos + Vec2::new(-cr, -cr * 0.4),
                    pos + Vec2::new(0.0, cr * 0.75),
                    cmd_col,
                );
                gizmos.line_2d(
                    pos + Vec2::new(0.0, cr * 0.75),
                    pos + Vec2::new(cr, -cr * 0.4),
                    cmd_col,
                );
            }
            // IFV combat carrier emblem (inner armored hull rectangle + forward barrel tick)
            if drone.kind == DroneKind::Ifv {
                let col = Color::srgb(0.92, 0.96, 1.0);
                let angle = tf.rotation.to_euler(EulerRot::ZYX).0;
                let fwd = Vec2::from_angle(angle);
                gizmos.rect_2d(
                    Isometry2d::new(pos, Rot2::radians(angle)),
                    Vec2::new(r * 0.95, r * 0.65),
                    col,
                );
                gizmos.line_2d(pos, pos + fwd * (r * 0.85), col);
            }
        }
        // APC defensive Light Shell ammo bar + support carrier emblem
        if let Some(mw) = mounted_weapon {
            if selected || (draw_micro_bars && mw.ammo_fraction() < 0.85) {
                draw_mini_bar(
                    &mut gizmos,
                    pos + Vec2::new(0.0, r + 13.0),
                    r * 2.0,
                    mw.ammo_fraction(),
                    Color::srgb(1.0, 0.78, 0.2),
                );
            }
            if drone.kind == DroneKind::Apc {
                let col = Color::srgb(0.88, 1.0, 0.92);
                let angle = tf.rotation.to_euler(EulerRot::ZYX).0;
                let fwd = Vec2::from_angle(angle);
                let hw = r * 0.52;
                let hh = r * 0.34;
                let to_world = |v: Vec2| pos + fwd.rotate(v);
                gizmos.line_2d(
                    to_world(Vec2::new(-hw, hh)),
                    to_world(Vec2::new(hw, hh)),
                    col,
                );
                gizmos.line_2d(
                    to_world(Vec2::new(-hw, -hh)),
                    to_world(Vec2::new(hw, -hh)),
                    col,
                );
                gizmos.line_2d(
                    to_world(Vec2::new(-hw, -hh)),
                    to_world(Vec2::new(-hw, hh)),
                    col,
                );
            }
        }
        // Embarked passenger load indicator bar underneath IFV / APC when carrying LCDs
        if let Some(tc) = troop_carrier
            && let Some(troops) = embarked_troops
            && !troops.is_empty()
            && (selected || draw_micro_bars)
        {
            let frac = (troops.len() as f32 / tc.capacity.max(1) as f32).clamp(0.0, 1.0);
            draw_mini_bar(
                &mut gizmos,
                pos + Vec2::new(0.0, -(r + 6.0)),
                r * 2.0,
                frac,
                Color::srgb(0.35, 0.95, 0.62),
            );
        }

        // Disabled (Heavy damage) indicator
        if tier == DamageTier::Heavy {
            gizmos
                .circle_2d(
                    Isometry2d::from_translation(pos),
                    r + 3.0,
                    Color::srgb(1.0, 0.35, 0.1),
                )
                .resolution(12);
        }
        // Over-cap disabled indicator (amber/red slashed ring)
        if over_cap {
            let cap_col = Color::srgb(1.0, 0.28, 0.45);
            let cr = r + 4.5;
            gizmos.circle_2d(Isometry2d::from_translation(pos), cr, cap_col);
            let d = cr * 0.72;
            gizmos.line_2d(pos + Vec2::new(-d, -d), pos + Vec2::new(d, d), cap_col);
        }
        // Offline (0% power / out of fuel) indicator
        if drone_is_offline(power, fuel) {
            gizmos.circle_2d(
                Isometry2d::from_translation(pos),
                r + 5.0,
                Color::srgb(0.65, 0.65, 0.65),
            );
        }
        // Parked indicator
        if let Some(wt) = worker
            && matches!(wt.state, WorkerBehavior::Parked(_))
        {
            gizmos.circle_2d(
                Isometry2d::from_translation(pos),
                r * 0.45,
                Color::srgb(0.55, 0.6, 0.65),
            );
        }
        // Tanker Drone fluid cargo indicator
        if drone.kind == DroneKind::Tanker
            && let Some(fs) = fluid_opt
        {
            if let Some(fk) = fs.fluid
                && fs.amount > FLUID_EMPTY_EPS
            {
                let frac = (fs.amount / fs.capacity.max(1.0)).clamp(0.2, 1.0);
                gizmos.circle_2d(
                    Isometry2d::from_translation(pos),
                    r * 0.58 * frac,
                    fluid_color(fk).lighter(0.15),
                );
            } else if let Some(fk) = fs.filter {
                gizmos.circle_2d(
                    Isometry2d::from_translation(pos),
                    r * 0.42,
                    fluid_color(fk).with_alpha(0.55),
                );
            }
        }

        if selected {
            if hub.is_some_and(|h| h.mode == HubMode::Building) {
                let hhalf = hub_half_extents(&cfg);
                gizmos.rect_2d(
                    Isometry2d::from_translation(pos),
                    hhalf * 2.0 + Vec2::splat(6.0),
                    Color::srgb(1.0, 0.95, 0.3),
                );
            } else {
                gizmos.circle_2d(
                    Isometry2d::from_translation(pos),
                    r + 6.0,
                    Color::srgb(1.0, 0.95, 0.3),
                );
            }
        } else if *faction == Faction::Blue
            && let Some(sel_gid) = selected_army_bg
            && bg_member.is_some_and(|m| m.group_id == sel_gid)
        {
            gizmos
                .circle_2d(
                    Isometry2d::from_translation(pos),
                    r + 6.0,
                    Color::srgb(1.0, 0.95, 0.3),
                )
                .resolution(16);
        }
        if selected {
            if let Some(asgn) = assign {
                let nearest_tile = bldgs_q
                    .iter()
                    .filter_map(|(_, bf, _, btf, .., lt)| {
                        (*bf == Faction::Blue && lt.is_some_and(|t| t.line_id == asgn.line_id))
                            .then_some(btf.translation.truncate())
                    })
                    .chain(sites_q.iter().filter_map(|(_, sf, stf, _, _, _, lt, ..)| {
                        (*sf == Faction::Blue && lt.is_some_and(|t| t.line_id == asgn.line_id))
                            .then_some(stf.translation.truncate())
                    }))
                    .min_by(|a, b| pos.distance(*a).total_cmp(&pos.distance(*b)));
                if let Some(tpos) = nearest_tile {
                    let link_col = Color::srgba(0.35, 0.95, 1.0, 0.85);
                    gizmos.line_2d(pos, tpos, link_col);
                    gizmos.circle_2d(Isometry2d::from_translation(tpos), 14.0, link_col);
                }
            }
            if let Some(ra) = recycling_assign
                && let Ok((_, _, _, btf, ..)) = bldgs_q.get(ra.plant)
            {
                let bpos = btf.translation.truncate();
                let link_col = Color::srgba(0.35, 1.0, 0.65, 0.9);
                gizmos.line_2d(pos, bpos, link_col);
                gizmos.rect_2d(
                    Isometry2d::from_translation(bpos),
                    BuildingKind::RecyclingPlant.half_extents(&cfg) * 2.0 + Vec2::splat(4.0),
                    link_col,
                );
            }
            if let Some(ma) = miner_assign {
                if let Ok((_, otf, _)) = nodes.ores_q.get(ma.ore_deposit) {
                    let opos = otf.translation.truncate();
                    let link_col = Color::srgba(0.95, 0.78, 0.25, 0.9);
                    gizmos.line_2d(pos, opos, link_col);
                    gizmos.circle_2d(
                        Isometry2d::from_translation(opos),
                        cfg.map.ore_deposit_radius + 8.0,
                        link_col,
                    );
                } else if let Ok((_, stf, _)) = nodes.scraps_q.get(ma.ore_deposit) {
                    let spos = stf.translation.truncate();
                    let link_col = Color::srgba(0.88, 0.52, 0.25, 0.9);
                    gizmos.line_2d(pos, spos, link_col);
                    gizmos.circle_2d(
                        Isometry2d::from_translation(spos),
                        cfg.map.scrap_heap_radius + 8.0,
                        link_col,
                    );
                } else if let Ok((_, ftf, _)) = nodes.forests_q.get(ma.ore_deposit) {
                    let fpos = ftf.translation.truncate();
                    let link_col = Color::srgba(0.32, 0.82, 0.32, 0.9);
                    gizmos.line_2d(pos, fpos, link_col);
                    gizmos.circle_2d(
                        Isometry2d::from_translation(fpos),
                        cfg.map.forest_tile_radius + 8.0,
                        link_col,
                    );
                }
            }
        }
    }

    // 7. Projectiles & Explosions
    for (tf, proj) in proj_q.iter() {
        let pos = tf.translation.truncate();
        if !view.contains(pos, 40.0) || !fog.is_visible(Faction::Blue, pos) {
            continue;
        }
        let col = if proj.is_indirect {
            Color::srgb(1.0, 0.72, 0.22)
        } else if proj.faction == Faction::Blue {
            Color::srgb(0.65, 0.92, 1.0)
        } else {
            Color::srgb(1.0, 0.55, 0.45)
        };
        gizmos.circle_2d(Isometry2d::from_translation(pos), proj.size, col);
        let tail = pos - proj.velocity.normalize_or_zero() * (proj.size * 2.5);
        gizmos.line_2d(pos, tail, col);
    }

    for (tf, fx) in fx_q.iter() {
        let pos = tf.translation.truncate();
        if !view.contains(pos, fx.radius + 20.0) || !fog.is_visible(Faction::Blue, pos) {
            continue;
        }
        let t = 1.0 - (fx.timer / fx.max_time.max(0.01)).clamp(0.0, 1.0);
        let cur_r = fx.radius * (0.25 + 0.75 * t);
        gizmos.circle_2d(
            Isometry2d::from_translation(pos),
            cur_r,
            Color::srgba(1.0, 0.6, 0.15, 1.0 - t),
        );
    }

    // 8. Build grid + placement ghost / interactive trench preview under cursor
    if let (Some(kind), Some(raw_cpos)) = (control.placing, control.cursor_world) {
        let g = cfg.map.build_grid_size.max(8.0);
        let cpos = snap_to_build_grid(raw_cpos, &cfg);
        let (cgx, cgy) = world_to_build_grid(cpos, &cfg);

        // Subtle local tactical grid around the snapped cursor
        let span = 7i32;
        let hw = cfg.map.width * 0.5;
        let hh = cfg.map.height * 0.5;
        let grid_col = Color::srgba(0.75, 0.85, 0.95, 0.14);
        let min_x = ((cgx - span) as f32 * g).clamp(-hw, hw);
        let max_x = ((cgx + span + 1) as f32 * g).clamp(-hw, hw);
        let min_y = ((cgy - span) as f32 * g).clamp(-hh, hh);
        let max_y = ((cgy + span + 1) as f32 * g).clamp(-hh, hh);
        for gx in (cgx - span)..=(cgx + span + 1) {
            let x = gx as f32 * g;
            if x >= -hw - 0.1 && x <= hw + 0.1 {
                gizmos.line_2d(Vec2::new(x, min_y), Vec2::new(x, max_y), grid_col);
            }
        }
        for gy in (cgy - span)..=(cgy + span + 1) {
            let y = gy as f32 * g;
            if y >= -hh - 0.1 && y <= hh + 0.1 {
                gizmos.line_2d(Vec2::new(min_x, y), Vec2::new(max_x, y), grid_col);
            }
        }

        if kind == BuildingKind::Trench {
            let water_trench_r = (cfg.map.build_grid_size * 0.5 - 5.0).max(8.0);
            let solid_obstacles: Vec<(Vec2, f32)> = nodes
                .ores_q
                .iter()
                .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
                .chain(
                    nodes
                        .scraps_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.scrap_heap_radius)),
                )
                .chain(
                    nodes
                        .forests_q
                        .iter()
                        .filter(|(_, _, f)| f.remaining > 0.05)
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.forest_tile_radius)),
                )
                .chain(
                    nodes
                        .waters_q
                        .iter()
                        .filter(|(_, _, w)| w.remaining > WATER_DRY_EPS)
                        .map(|(_, tf, _)| (tf.translation.truncate(), water_trench_r)),
                )
                .chain(
                    nodes
                        .oil_wells_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.oil_well_radius)),
                )
                .chain(bldgs_q.iter().filter_map(|(_, _, b, tf, br, ..)| {
                    if b.kind != BuildingKind::Trench {
                        Some((tf.translation.truncate(), br.0))
                    } else {
                        None
                    }
                }))
                .chain(sites_q.iter().filter_map(|(_, _, tf, br, s, ..)| {
                    if s.kind != BuildingKind::Trench {
                        Some((tf.translation.truncate(), br.0))
                    } else {
                        None
                    }
                }))
                .chain(
                    drones_q
                        .iter()
                        .filter_map(|(_, _, _, tf, br, _, _, hs, ..)| {
                            hs.filter(|h| h.mode == HubMode::Building)
                                .map(|_| (tf.translation.truncate(), br.0))
                        }),
                )
                .collect();

            let existing_trenches: Vec<Vec2> = bldgs_q
                .iter()
                .filter_map(|(_, _, b, tf, ..)| {
                    if b.kind == BuildingKind::Trench {
                        Some(tf.translation.truncate())
                    } else {
                        None
                    }
                })
                .chain(sites_q.iter().filter_map(|(_, _, tf, _, s, ..)| {
                    if s.kind == BuildingKind::Trench {
                        Some(tf.translation.truncate())
                    } else {
                        None
                    }
                }))
                .collect();

            let preview_cells: Vec<(Vec2, f32)> = if let Some(start) = control.trench_start {
                compute_trench_line(start, cpos, &cfg)
            } else {
                vec![(cpos, 0.0)]
            };

            let tr = cfg.buildings.trench.radius;
            if let Some(start) = control.trench_start {
                gizmos.line_2d(start, cpos, Color::srgba(0.65, 0.95, 0.55, 0.45));
                gizmos.circle_2d(
                    Isometry2d::from_translation(start),
                    6.0,
                    Color::srgba(0.45, 0.98, 0.55, 0.95),
                );
            }
            for (p, rot) in preview_cells {
                let blocked = nodes.terrain.as_deref().is_some_and(|t| t.is_cliff_at(p))
                    || is_trench_cell_blocked(
                        p,
                        &cfg,
                        solid_obstacles.iter().copied(),
                        existing_trenches.iter().copied(),
                    );
                let col = if blocked {
                    Color::srgba(1.0, 0.25, 0.22, 0.95)
                } else {
                    Color::srgba(0.45, 0.95, 0.55, 0.9)
                };
                gizmos.rect_2d(
                    Isometry2d::new(p, Rot2::radians(rot)),
                    Vec2::new(tr * 1.9, tr * 0.9),
                    col,
                );
                if blocked {
                    let s = tr * 0.6;
                    gizmos.line_2d(p + Vec2::new(-s, -s), p + Vec2::new(s, s), col);
                    gizmos.line_2d(p + Vec2::new(-s, s), p + Vec2::new(s, -s), col);
                }
            }
        } else if kind == BuildingKind::TransportLine {
            let half = kind.half_extents(&cfg);
            let water_half = Vec2::splat(cfg.map.build_grid_size * 0.5);
            let circle_obstacles: Vec<(Vec2, f32)> = nodes
                .ores_q
                .iter()
                .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
                .chain(
                    nodes
                        .scraps_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.scrap_heap_radius)),
                )
                .chain(
                    nodes
                        .forests_q
                        .iter()
                        .filter(|(_, _, f)| f.remaining > 0.05)
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.forest_tile_radius)),
                )
                .chain(
                    nodes
                        .oil_wells_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.oil_well_radius)),
                )
                .collect();
            let hub_half = hub_half_extents(&cfg);
            let box_obstacles: Vec<(Vec2, Vec2)> = bldgs_q
                .iter()
                .map(|(be, _, b, tf, ..)| {
                    let bh = nodes
                        .bldg_extras_q
                        .get(be)
                        .ok()
                        .and_then(|e| e.0)
                        .map(|h| h.0)
                        .unwrap_or_else(|| b.kind.half_extents(&cfg));
                    (tf.translation.truncate(), bh)
                })
                .chain(sites_q.iter().map(|(_, _, tf, _, s, half_opt, ..)| {
                    (
                        tf.translation.truncate(),
                        half_opt
                            .map(|h| h.0)
                            .unwrap_or_else(|| s.kind.half_extents(&cfg)),
                    )
                }))
                .chain(
                    nodes
                        .waters_q
                        .iter()
                        .filter(|(_, _, w)| w.remaining > WATER_DRY_EPS)
                        .map(|(_, tf, _)| (tf.translation.truncate(), water_half)),
                )
                .chain(
                    drones_q
                        .iter()
                        .filter_map(|(_, _, _, tf, _, _, _, hs, ..)| {
                            hs.filter(|h| h.mode == HubMode::Building)
                                .map(|_| (tf.translation.truncate(), hub_half))
                        }),
                )
                .collect();
            let is_blocked = |cell: (i32, i32)| -> bool {
                let p = build_grid_to_world(cell.0, cell.1, &cfg);
                nodes
                    .terrain
                    .as_deref()
                    .is_some_and(|t| t.is_cliff_cell(cell.0, cell.1))
                    || overlaps_box_footprint(
                        p,
                        half,
                        circle_obstacles.iter().copied(),
                        box_obstacles.iter().copied(),
                    )
            };

            // Collect existing Blue Transport Line endpoints so hovering one highlights it as extendable
            let mut line_endpoints: HashMap<u64, TransportLineEndpoints> = HashMap::new();
            for (_, f, _, _, _, _, _, _, _, _, _, tile) in bldgs_q.iter() {
                if *f == Faction::Blue
                    && let Some(t) = tile
                {
                    line_endpoints
                        .entry(t.line_id)
                        .and_modify(|e| e.include(t.order, t.cell))
                        .or_insert_with(|| TransportLineEndpoints::from_tile(t.order, t.cell));
                }
            }
            for (_, f, _, _, s, _, tile, ..) in sites_q.iter() {
                if *f == Faction::Blue
                    && !s.cancelled
                    && let Some(t) = tile
                {
                    line_endpoints
                        .entry(t.line_id)
                        .and_modify(|e| e.include(t.order, t.cell))
                        .or_insert_with(|| TransportLineEndpoints::from_tile(t.order, t.cell));
                }
            }
            let is_extendable_endpoint = |cell: (i32, i32)| -> bool {
                line_endpoints
                    .values()
                    .any(|ep| cell == ep.start_cell || cell == ep.end_cell)
            };

            let cursor_cell = (cgx, cgy);
            let extending = control.extending_transport_line;
            let reverse_arrows = extending.is_some_and(|e| e.end == TransportLineExtendEnd::Start);
            let locked_cells = build_transport_line_cells(&control.transport_line_points, None);
            let live_cells = if let Some(&last) = control.transport_line_points.last() {
                compute_best_transport_line_segment(last, cursor_cell, is_blocked).0
            } else {
                vec![cursor_cell]
            };

            // Draw locked tiles + centerline
            for (idx, &cell) in locked_cells.iter().enumerate() {
                let p = build_grid_to_world(cell.0, cell.1, &cfg);
                let is_extend_anchor = idx == 0 && extending.is_some();
                let col = if is_extend_anchor {
                    Color::srgba(1.0, 0.90, 0.32, 0.95)
                } else if is_blocked(cell) {
                    Color::srgba(1.0, 0.25, 0.22, 0.95)
                } else {
                    Color::srgba(0.32, 0.95, 0.85, 0.95)
                };
                gizmos.rect_2d(Isometry2d::from_translation(p), Vec2::splat(g - 4.0), col);
                if idx > 0 {
                    let prev_p =
                        build_grid_to_world(locked_cells[idx - 1].0, locked_cells[idx - 1].1, &cfg);
                    gizmos.line_2d(prev_p, p, col);
                    let raw_dir = (p - prev_p).normalize_or_zero();
                    let dir = if reverse_arrows { -raw_dir } else { raw_dir };
                    let perp = Vec2::new(-dir.y, dir.x);
                    let mid = (prev_p + p) * 0.5;
                    gizmos.line_2d(mid - dir * 3.0 + perp * 4.5, mid + dir * 5.0, col);
                    gizmos.line_2d(mid - dir * 3.0 - perp * 4.5, mid + dir * 5.0, col);
                }
            }
            if let Some(&term) = control.transport_line_points.last() {
                let tp = build_grid_to_world(term.0, term.1, &cfg);
                gizmos.circle_2d(
                    Isometry2d::from_translation(tp),
                    g * 0.38,
                    Color::srgba(1.0, 0.95, 0.35, 0.95),
                );
            }

            // Draw live mouse-preview segment from terminus to cursor
            let mut prev_live = control
                .transport_line_points
                .last()
                .map(|&(x, y)| build_grid_to_world(x, y, &cfg));
            for cell in live_cells {
                let p = build_grid_to_world(cell.0, cell.1, &cfg);
                let hover_extend =
                    control.transport_line_points.is_empty() && is_extendable_endpoint(cell);
                let blocked = !hover_extend && is_blocked(cell);
                let col = if hover_extend {
                    Color::srgba(1.0, 0.90, 0.32, 0.95)
                } else if blocked {
                    Color::srgba(1.0, 0.25, 0.22, 0.95)
                } else {
                    Color::srgba(0.45, 0.95, 0.55, 0.80)
                };
                gizmos.rect_2d(Isometry2d::from_translation(p), Vec2::splat(g - 4.0), col);
                if let Some(pp) = prev_live {
                    gizmos.line_2d(pp, p, col);
                    let raw_dir = (p - pp).normalize_or_zero();
                    let dir = if reverse_arrows { -raw_dir } else { raw_dir };
                    let perp = Vec2::new(-dir.y, dir.x);
                    let mid = (pp + p) * 0.5;
                    gizmos.line_2d(mid - dir * 3.0 + perp * 4.5, mid + dir * 5.0, col);
                    gizmos.line_2d(mid - dir * 3.0 - perp * 4.5, mid + dir * 5.0, col);
                }
                if blocked {
                    let s = g * 0.32;
                    gizmos.line_2d(p + Vec2::new(-s, -s), p + Vec2::new(s, s), col);
                    gizmos.line_2d(p + Vec2::new(-s, s), p + Vec2::new(s, -s), col);
                }
                prev_live = Some(p);
            }
        } else if kind == BuildingKind::Pumpjack {
            let tile_half = Vec2::splat(g * 0.5);
            let hub_half = hub_half_extents(&cfg);
            let oil_well_map: HashMap<(i32, i32), u32> = nodes
                .oil_wells_q
                .iter()
                .map(|(_, _, w)| (w.cell, w.reservoir_id))
                .collect();
            let box_obstacles: Vec<(Vec2, Vec2)> = bldgs_q
                .iter()
                .map(|(be, _, b, tf, ..)| {
                    let bh = nodes
                        .bldg_extras_q
                        .get(be)
                        .ok()
                        .and_then(|e| e.0)
                        .map(|h| h.0)
                        .unwrap_or_else(|| b.kind.half_extents(&cfg));
                    (tf.translation.truncate(), bh)
                })
                .chain(sites_q.iter().map(|(_, _, tf, _, s, half_opt, ..)| {
                    (
                        tf.translation.truncate(),
                        half_opt
                            .map(|h| h.0)
                            .unwrap_or_else(|| s.kind.half_extents(&cfg)),
                    )
                }))
                .chain(
                    drones_q
                        .iter()
                        .filter_map(|(_, _, _, tf, _, _, _, hs, ..)| {
                            hs.filter(|h| h.mode == HubMode::Building)
                                .map(|_| (tf.translation.truncate(), hub_half))
                        }),
                )
                .collect();
            let pipe_preview = build_render_pipe_preview(&bldgs_q, &sites_q, &nodes, &cfg);
            let is_blocked = |cell: (i32, i32)| -> bool {
                let p = build_grid_to_world(cell.0, cell.1, &cfg);
                nodes
                    .terrain
                    .as_deref()
                    .is_some_and(|t| t.is_cliff_cell(cell.0, cell.1))
                    || overlaps_box_footprint(p, tile_half, [], box_obstacles.iter().copied())
                    || pipe_preview.building_conflicts_with_pipes(&[cell], FluidKind::CrudeOil)
            };
            if let Some((well_cell, _)) =
                resolve_pumpjack_placement(raw_cpos, &oil_well_map, is_blocked, &cfg)
            {
                let wp = build_grid_to_world(well_cell.0, well_cell.1, &cfg);
                let col = Color::srgba(0.45, 0.95, 0.55, 0.95);
                gizmos.rect_2d(Isometry2d::from_translation(wp), Vec2::splat(g - 3.0), col);
                gizmos.circle_2d(
                    Isometry2d::from_translation(wp),
                    g * 0.25,
                    fluid_color(FluidKind::CrudeOil).lighter(0.25),
                );
            } else {
                let half = kind.half_extents(&cfg);
                let bpos = snap_building_to_grid(raw_cpos, kind, &cfg);
                let col = Color::srgba(1.0, 0.25, 0.22, 0.95);
                gizmos.rect_2d(
                    Isometry2d::from_translation(bpos),
                    half * 2.0 - Vec2::splat(4.0),
                    col,
                );
                gizmos.line_2d(
                    bpos + Vec2::new(-half.x * 0.65, -half.y * 0.65),
                    bpos + Vec2::new(half.x * 0.65, half.y * 0.65),
                    col,
                );
                gizmos.line_2d(
                    bpos + Vec2::new(-half.x * 0.65, half.y * 0.65),
                    bpos + Vec2::new(half.x * 0.65, -half.y * 0.65),
                    col,
                );
            }
        } else if kind == BuildingKind::WaterPump {
            let tile_half = Vec2::splat(g * 0.5);
            let hub_half = hub_half_extents(&cfg);
            let water_map: HashMap<(i32, i32), u32> = nodes
                .waters_q
                .iter()
                .filter(|(_, _, w)| w.remaining > WATER_DRY_EPS)
                .map(|(_, _, w)| (w.cell, w.body_id))
                .collect();
            let circle_obstacles: Vec<(Vec2, f32)> = nodes
                .ores_q
                .iter()
                .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
                .chain(
                    nodes
                        .scraps_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.scrap_heap_radius)),
                )
                .chain(
                    nodes
                        .forests_q
                        .iter()
                        .filter(|(_, _, f)| f.remaining > 0.05)
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.forest_tile_radius)),
                )
                .chain(
                    nodes
                        .oil_wells_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.oil_well_radius)),
                )
                .collect();
            let box_obstacles: Vec<(Vec2, Vec2)> = bldgs_q
                .iter()
                .map(|(be, _, b, tf, ..)| {
                    let bh = nodes
                        .bldg_extras_q
                        .get(be)
                        .ok()
                        .and_then(|e| e.0)
                        .map(|h| h.0)
                        .unwrap_or_else(|| b.kind.half_extents(&cfg));
                    (tf.translation.truncate(), bh)
                })
                .chain(sites_q.iter().map(|(_, _, tf, _, s, half_opt, ..)| {
                    (
                        tf.translation.truncate(),
                        half_opt
                            .map(|h| h.0)
                            .unwrap_or_else(|| s.kind.half_extents(&cfg)),
                    )
                }))
                .chain(
                    drones_q
                        .iter()
                        .filter_map(|(_, _, _, tf, _, _, _, hs, ..)| {
                            hs.filter(|h| h.mode == HubMode::Building)
                                .map(|_| (tf.translation.truncate(), hub_half))
                        }),
                )
                .collect();
            let is_land_blocked = |cell: (i32, i32)| -> bool {
                let p = build_grid_to_world(cell.0, cell.1, &cfg);
                nodes
                    .terrain
                    .as_deref()
                    .is_some_and(|t| t.is_cliff_cell(cell.0, cell.1))
                    || overlaps_box_footprint(
                        p,
                        tile_half,
                        circle_obstacles.iter().copied(),
                        box_obstacles.iter().copied(),
                    )
            };
            let is_water_blocked = |cell: (i32, i32)| -> bool {
                let p = build_grid_to_world(cell.0, cell.1, &cfg);
                overlaps_box_footprint(p, tile_half, [], box_obstacles.iter().copied())
            };
            let pipe_preview = build_render_pipe_preview(&bldgs_q, &sites_q, &nodes, &cfg);
            if let Some((land_cell, water_cell, _)) = resolve_water_pump_placement(
                raw_cpos,
                &water_map,
                is_land_blocked,
                is_water_blocked,
                &cfg,
            ) && !pipe_preview
                .building_conflicts_with_pipes(&[land_cell, water_cell], FluidKind::Water)
            {
                let lp = build_grid_to_world(land_cell.0, land_cell.1, &cfg);
                let wp = build_grid_to_world(water_cell.0, water_cell.1, &cfg);
                let center = (lp + wp) * 0.5;
                let half = if land_cell.0 == water_cell.0 {
                    Vec2::new(g * 0.5, g)
                } else {
                    Vec2::new(g, g * 0.5)
                };
                gizmos.rect_2d(
                    Isometry2d::from_translation(lp),
                    Vec2::splat(g - 3.0),
                    Color::srgba(0.45, 0.95, 0.55, 0.85),
                );
                gizmos.rect_2d(
                    Isometry2d::from_translation(wp),
                    Vec2::splat(g - 3.0),
                    Color::srgba(0.32, 0.88, 1.0, 0.90),
                );
                gizmos.circle_2d(
                    Isometry2d::from_translation(wp),
                    g * 0.28,
                    Color::srgba(0.32, 0.88, 1.0, 0.95),
                );
                gizmos.rect_2d(
                    Isometry2d::from_translation(center),
                    half * 2.0 - Vec2::splat(2.0),
                    Color::srgba(0.45, 0.95, 0.55, 0.95),
                );
            } else {
                let half = kind.half_extents(&cfg);
                let bpos = snap_building_to_grid(raw_cpos, kind, &cfg);
                let col = Color::srgba(1.0, 0.25, 0.22, 0.95);
                gizmos.rect_2d(
                    Isometry2d::from_translation(bpos),
                    half * 2.0 - Vec2::splat(4.0),
                    col,
                );
                gizmos.line_2d(
                    bpos + Vec2::new(-half.x * 0.65, -half.y * 0.65),
                    bpos + Vec2::new(half.x * 0.65, half.y * 0.65),
                    col,
                );
                gizmos.line_2d(
                    bpos + Vec2::new(-half.x * 0.65, half.y * 0.65),
                    bpos + Vec2::new(half.x * 0.65, -half.y * 0.65),
                    col,
                );
            }
        } else if kind == BuildingKind::Pipe {
            let half = kind.half_extents(&cfg);
            let water_half = Vec2::splat(g * 0.5);
            let hub_half = hub_half_extents(&cfg);
            let circle_obstacles: Vec<(Vec2, f32)> = nodes
                .ores_q
                .iter()
                .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
                .chain(
                    nodes
                        .scraps_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.scrap_heap_radius)),
                )
                .chain(
                    nodes
                        .forests_q
                        .iter()
                        .filter(|(_, _, f)| f.remaining > 0.05)
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.forest_tile_radius)),
                )
                .chain(
                    nodes
                        .oil_wells_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.oil_well_radius)),
                )
                .collect();
            let box_obstacles: Vec<(Vec2, Vec2)> = bldgs_q
                .iter()
                .filter(|(_, f, b, ..)| !(**f == Faction::Blue && b.kind == BuildingKind::Pipe))
                .map(|(be, _, b, tf, ..)| {
                    let bh = nodes
                        .bldg_extras_q
                        .get(be)
                        .ok()
                        .and_then(|e| e.0)
                        .map(|h| h.0)
                        .unwrap_or_else(|| b.kind.half_extents(&cfg));
                    (tf.translation.truncate(), bh)
                })
                .chain(
                    sites_q
                        .iter()
                        .filter(|(_, f, _, _, s, ..)| {
                            !(**f == Faction::Blue && s.kind == BuildingKind::Pipe)
                        })
                        .map(|(_, _, tf, _, s, half_opt, ..)| {
                            (
                                tf.translation.truncate(),
                                half_opt
                                    .map(|h| h.0)
                                    .unwrap_or_else(|| s.kind.half_extents(&cfg)),
                            )
                        }),
                )
                .chain(
                    nodes
                        .waters_q
                        .iter()
                        .filter(|(_, _, w)| w.remaining > WATER_DRY_EPS)
                        .map(|(_, tf, _)| (tf.translation.truncate(), water_half)),
                )
                .chain(
                    drones_q
                        .iter()
                        .filter_map(|(_, _, _, tf, _, _, _, hs, ..)| {
                            hs.filter(|h| h.mode == HubMode::Building)
                                .map(|_| (tf.translation.truncate(), hub_half))
                        }),
                )
                .collect();
            let pipe_preview = build_render_pipe_preview(&bldgs_q, &sites_q, &nodes, &cfg);
            let locked_cells = build_transport_line_cells(&control.pipe_points, None);
            let locked_fluid = match pipe_preview.path_fluid(&locked_cells) {
                NetFluid::Typed(f) => Some(f),
                NetFluid::Empty | NetFluid::Conflict => None,
            };
            let is_blocked = |cell: (i32, i32)| -> bool {
                let p = build_grid_to_world(cell.0, cell.1, &cfg);
                nodes
                    .terrain
                    .as_deref()
                    .is_some_and(|t| t.is_cliff_cell(cell.0, cell.1))
                    || overlaps_box_footprint(
                        p,
                        half,
                        circle_obstacles.iter().copied(),
                        box_obstacles.iter().copied(),
                    )
                    || pipe_preview.cell_conflicts_with(cell, locked_fluid)
            };
            let cursor_cell = (cgx, cgy);
            let live_cells = if let Some(&last) = control.pipe_points.last() {
                compute_best_transport_line_segment(last, cursor_cell, is_blocked).0
            } else {
                vec![cursor_cell]
            };
            let mut combined_cells = locked_cells.clone();
            combined_cells.extend(live_cells.iter().copied());
            let live_mixes_fluids = pipe_preview.path_fluid(&combined_cells) == NetFluid::Conflict;
            for (idx, &cell) in locked_cells.iter().enumerate() {
                let p = build_grid_to_world(cell.0, cell.1, &cfg);
                let col = if is_blocked(cell) {
                    Color::srgba(1.0, 0.25, 0.22, 0.95)
                } else {
                    Color::srgba(0.32, 0.85, 1.0, 0.95)
                };
                gizmos.rect_2d(Isometry2d::from_translation(p), Vec2::splat(g - 6.0), col);
                if idx > 0 {
                    let prev_p =
                        build_grid_to_world(locked_cells[idx - 1].0, locked_cells[idx - 1].1, &cfg);
                    gizmos.line_2d(prev_p, p, col);
                }
            }
            if let Some(&term) = control.pipe_points.last() {
                let tp = build_grid_to_world(term.0, term.1, &cfg);
                gizmos.circle_2d(
                    Isometry2d::from_translation(tp),
                    g * 0.35,
                    Color::srgba(1.0, 0.95, 0.35, 0.95),
                );
            }
            let mut prev_live = control
                .pipe_points
                .last()
                .map(|&(x, y)| build_grid_to_world(x, y, &cfg));
            for cell in live_cells {
                let p = build_grid_to_world(cell.0, cell.1, &cfg);
                let blocked = is_blocked(cell) || live_mixes_fluids;
                let col = if blocked {
                    Color::srgba(1.0, 0.25, 0.22, 0.95)
                } else {
                    Color::srgba(0.38, 0.88, 1.0, 0.82)
                };
                gizmos.rect_2d(Isometry2d::from_translation(p), Vec2::splat(g - 6.0), col);
                if let Some(pp) = prev_live {
                    gizmos.line_2d(pp, p, col);
                }
                prev_live = Some(p);
            }
        } else if kind == BuildingKind::Road {
            let chunk_size = control.road_chunk_size.tiles();
            let side = chunk_size;
            let half = kind.half_extents(&cfg);
            let water_half = Vec2::splat(g * 0.5);
            let hub_half = hub_half_extents(&cfg);
            let circle_obstacles: Vec<(Vec2, f32)> = nodes
                .ores_q
                .iter()
                .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
                .chain(
                    nodes
                        .scraps_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.scrap_heap_radius)),
                )
                .chain(
                    nodes
                        .forests_q
                        .iter()
                        .filter(|(_, _, f)| f.remaining > 0.05)
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.forest_tile_radius)),
                )
                .chain(
                    nodes
                        .oil_wells_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.oil_well_radius)),
                )
                .collect();
            let mut existing_roads: HashSet<(i32, i32)> = HashSet::new();
            for (_, _, b, tf, ..) in bldgs_q.iter() {
                if b.kind == BuildingKind::Road {
                    existing_roads.insert(world_to_build_grid(tf.translation.truncate(), &cfg));
                }
            }
            for (_, _, tf, _, s, ..) in sites_q.iter() {
                if s.kind == BuildingKind::Road {
                    existing_roads.insert(world_to_build_grid(tf.translation.truncate(), &cfg));
                }
            }
            let box_obstacles: Vec<(Vec2, Vec2)> = bldgs_q
                .iter()
                .filter(|(_, _, b, ..)| b.kind != BuildingKind::Road)
                .map(|(be, _, b, tf, ..)| {
                    let bh = nodes
                        .bldg_extras_q
                        .get(be)
                        .ok()
                        .and_then(|e| e.0)
                        .map(|h| h.0)
                        .unwrap_or_else(|| b.kind.half_extents(&cfg));
                    (tf.translation.truncate(), bh)
                })
                .chain(
                    sites_q
                        .iter()
                        .filter(|(_, _, _, _, s, ..)| s.kind != BuildingKind::Road)
                        .map(|(_, _, tf, _, s, half_opt, ..)| {
                            (
                                tf.translation.truncate(),
                                half_opt
                                    .map(|h| h.0)
                                    .unwrap_or_else(|| s.kind.half_extents(&cfg)),
                            )
                        }),
                )
                .chain(
                    nodes
                        .waters_q
                        .iter()
                        .filter(|(_, _, w)| w.remaining > WATER_DRY_EPS && !w.is_shallow_crossing)
                        .map(|(_, tf, _)| (tf.translation.truncate(), water_half)),
                )
                .chain(
                    drones_q
                        .iter()
                        .filter_map(|(_, _, _, tf, _, _, _, hs, ..)| {
                            hs.filter(|h| h.mode == HubMode::Building)
                                .map(|_| (tf.translation.truncate(), hub_half))
                        }),
                )
                .collect();
            let hw = cfg.map.width * 0.5;
            let hh = cfg.map.height * 0.5;
            let is_cell_blocked = |cell: (i32, i32)| -> bool {
                let p = build_grid_to_world(cell.0, cell.1, &cfg);
                if p.x - half.x < -hw
                    || p.x + half.x > hw
                    || p.y - half.y < -hh
                    || p.y + half.y > hh
                {
                    return true;
                }
                nodes
                    .terrain
                    .as_deref()
                    .is_some_and(|t| t.is_cliff_cell(cell.0, cell.1))
                    || overlaps_box_footprint(
                        p,
                        half,
                        circle_obstacles.iter().copied(),
                        box_obstacles.iter().copied(),
                    )
            };
            let is_chunk_blocked = |origin: (i32, i32)| -> bool {
                expand_road_chunk_cells(origin, chunk_size)
                    .into_iter()
                    .any(is_cell_blocked)
            };
            let cursor_origin = snap_cell_to_road_chunk((cgx, cgy), chunk_size);
            let locked_cells = build_road_cells(&control.road_points, None, chunk_size);
            let mut preview_seen: HashSet<(i32, i32)> = HashSet::new();
            for cell in &locked_cells {
                preview_seen.insert(*cell);
                let p = build_grid_to_world(cell.0, cell.1, &cfg);
                let col = if is_cell_blocked(*cell) {
                    Color::srgba(1.0, 0.25, 0.22, 0.95)
                } else if existing_roads.contains(cell) {
                    Color::srgba(0.35, 0.80, 0.95, 0.55)
                } else {
                    Color::srgba(0.32, 0.92, 0.52, 0.90)
                };
                gizmos.rect_2d(Isometry2d::from_translation(p), Vec2::splat(g - 4.0), col);
            }
            let live_origins = if let Some(&last) = control.road_points.last() {
                compute_best_road_chunk_segment(last, cursor_origin, chunk_size, is_cell_blocked).0
            } else {
                vec![cursor_origin]
            };
            let live_any_blocked = live_origins.iter().any(|&o| is_chunk_blocked(o));
            for origin in &live_origins {
                let chunk_center = build_grid_to_world(origin.0, origin.1, &cfg)
                    + Vec2::splat((side as f32 - 1.0) * 0.5 * g);
                let chunk_col = if live_any_blocked || is_chunk_blocked(*origin) {
                    Color::srgba(1.0, 0.25, 0.22, 0.92)
                } else {
                    Color::srgba(0.38, 0.95, 0.58, 0.85)
                };
                gizmos.rect_2d(
                    Isometry2d::from_translation(chunk_center),
                    Vec2::splat(side as f32 * g - 3.0),
                    chunk_col,
                );
                for cell in expand_road_chunk_cells(*origin, chunk_size) {
                    if !preview_seen.insert(cell) {
                        continue;
                    }
                    let p = build_grid_to_world(cell.0, cell.1, &cfg);
                    let col = if live_any_blocked || is_cell_blocked(cell) {
                        Color::srgba(1.0, 0.25, 0.22, 0.82)
                    } else if existing_roads.contains(&cell) {
                        Color::srgba(0.35, 0.80, 0.95, 0.45)
                    } else {
                        Color::srgba(0.38, 0.92, 0.58, 0.65)
                    };
                    gizmos.rect_2d(Isometry2d::from_translation(p), Vec2::splat(g - 6.0), col);
                }
            }
            if let Some(&term) = control.road_points.last() {
                let tc = build_grid_to_world(term.0, term.1, &cfg)
                    + Vec2::splat((side as f32 - 1.0) * 0.5 * g);
                gizmos.circle_2d(
                    Isometry2d::from_translation(tc),
                    g * 0.45,
                    Color::srgba(1.0, 0.95, 0.35, 0.95),
                );
            }
        } else if kind == BuildingKind::PowerPole {
            let stats = kind.stats(&cfg);
            let wire_max = stats.wire_max_distance.max(40.0);
            let half = kind.half_extents(&cfg);
            let water_half = Vec2::splat(g * 0.5);
            let hub_half = hub_half_extents(&cfg);
            let circle_obstacles: Vec<(Vec2, f32)> = nodes
                .ores_q
                .iter()
                .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
                .chain(
                    nodes
                        .scraps_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.scrap_heap_radius)),
                )
                .chain(
                    nodes
                        .forests_q
                        .iter()
                        .filter(|(_, _, f)| f.remaining > 0.05)
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.forest_tile_radius)),
                )
                .chain(
                    nodes
                        .oil_wells_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.oil_well_radius)),
                )
                .collect();
            let box_obstacles: Vec<(Vec2, Vec2)> = bldgs_q
                .iter()
                .map(|(be, _, b, tf, ..)| {
                    let bh = nodes
                        .bldg_extras_q
                        .get(be)
                        .ok()
                        .and_then(|e| e.0)
                        .map(|h| h.0)
                        .unwrap_or_else(|| b.kind.half_extents(&cfg));
                    (tf.translation.truncate(), bh)
                })
                .chain(sites_q.iter().map(|(_, _, tf, _, s, half_opt, ..)| {
                    (
                        tf.translation.truncate(),
                        half_opt
                            .map(|h| h.0)
                            .unwrap_or_else(|| s.kind.half_extents(&cfg)),
                    )
                }))
                .chain(
                    nodes
                        .waters_q
                        .iter()
                        .filter(|(_, _, w)| w.remaining > WATER_DRY_EPS)
                        .map(|(_, tf, _)| (tf.translation.truncate(), water_half)),
                )
                .chain(
                    drones_q
                        .iter()
                        .filter_map(|(_, _, _, tf, _, _, _, hs, ..)| {
                            hs.filter(|h| h.mode == HubMode::Building)
                                .map(|_| (tf.translation.truncate(), hub_half))
                        }),
                )
                .collect();
            let mut existing_poles: HashSet<(i32, i32)> = HashSet::new();
            let mut plant_positions: Vec<Vec2> = Vec::new();
            for (be, f, b, tf, ..) in bldgs_q.iter() {
                if *f != Faction::Blue {
                    continue;
                }
                if b.kind == BuildingKind::PowerPole {
                    let c = nodes
                        .bldg_extras_q
                        .get(be)
                        .ok()
                        .and_then(|e| e.4)
                        .map(|pn| pn.cell)
                        .unwrap_or_else(|| world_to_build_grid(tf.translation.truncate(), &cfg));
                    existing_poles.insert(c);
                } else if b.kind == BuildingKind::PowerPlant {
                    plant_positions.push(tf.translation.truncate());
                }
            }
            for (_, f, tf, _, s, _, _, _, pole_opt) in sites_q.iter() {
                if *f != Faction::Blue || s.cancelled {
                    continue;
                }
                if s.kind == BuildingKind::PowerPole {
                    let c = pole_opt
                        .map(|pn| pn.cell)
                        .unwrap_or_else(|| world_to_build_grid(tf.translation.truncate(), &cfg));
                    existing_poles.insert(c);
                } else if s.kind == BuildingKind::PowerPlant {
                    plant_positions.push(tf.translation.truncate());
                }
            }
            let is_blocked = |cell: (i32, i32)| -> bool {
                let p = build_grid_to_world(cell.0, cell.1, &cfg);
                nodes
                    .terrain
                    .as_deref()
                    .is_some_and(|t| t.is_cliff_cell(cell.0, cell.1))
                    || overlaps_box_footprint(
                        p,
                        half,
                        circle_obstacles.iter().copied(),
                        box_obstacles.iter().copied(),
                    )
            };

            for (idx, &cell) in control.power_pole_points.iter().enumerate() {
                let p = build_grid_to_world(cell.0, cell.1, &cfg);
                let col = Color::srgba(1.0, 0.92, 0.30, 0.95);
                gizmos.circle_2d(Isometry2d::from_translation(p), 12.0, col);
                gizmos.circle_2d(
                    Isometry2d::from_translation(p),
                    stats.service_radius,
                    Color::srgba(1.0, 0.92, 0.30, 0.28),
                );
                if idx > 0 {
                    let prev_c = control.power_pole_points[idx - 1];
                    let prev_p = build_grid_to_world(prev_c.0, prev_c.1, &cfg);
                    gizmos.line_2d(prev_p, p, col);
                }
            }

            let cursor_cell = (cgx, cgy);
            let cursor_p = build_grid_to_world(cursor_cell.0, cursor_cell.1, &cfg);
            let in_span = control.power_pole_points.last().is_none_or(|&last| {
                build_grid_to_world(last.0, last.1, &cfg).distance(cursor_p) <= wire_max + 0.5
            });
            let valid_cursor = in_span
                && (existing_poles.contains(&cursor_cell)
                    || (!is_blocked(cursor_cell)
                        && !control.power_pole_points.contains(&cursor_cell)));
            let col = if valid_cursor {
                Color::srgba(0.45, 0.95, 0.55, 0.92)
            } else {
                Color::srgba(1.0, 0.25, 0.22, 0.95)
            };

            if let Some(&last) = control.power_pole_points.last() {
                let lp = build_grid_to_world(last.0, last.1, &cfg);
                gizmos.circle_2d(
                    Isometry2d::from_translation(lp),
                    wire_max,
                    Color::srgba(0.95, 0.88, 0.35, 0.38),
                );
                gizmos.line_2d(lp, cursor_p, col);
            }
            for &pp in &plant_positions {
                if pp.distance(cursor_p) <= wire_max + 0.5 {
                    gizmos.line_2d(pp, cursor_p, Color::srgba(1.0, 0.92, 0.30, 0.70));
                }
            }
            gizmos.circle_2d(Isometry2d::from_translation(cursor_p), 12.0, col);
            gizmos.circle_2d(
                Isometry2d::from_translation(cursor_p),
                stats.service_radius,
                col.with_alpha(0.32),
            );
            if !valid_cursor {
                let s = 12.0;
                gizmos.line_2d(
                    cursor_p + Vec2::new(-s, -s),
                    cursor_p + Vec2::new(s, s),
                    col,
                );
                gizmos.line_2d(
                    cursor_p + Vec2::new(-s, s),
                    cursor_p + Vec2::new(s, -s),
                    col,
                );
            }
        } else {
            let stats = kind.stats(&cfg);
            let bpos = snap_building_to_grid(raw_cpos, kind, &cfg);
            let half = kind.half_extents(&cfg);
            let water_half = Vec2::splat(cfg.map.build_grid_size * 0.5);
            let circle_obstacles = nodes
                .ores_q
                .iter()
                .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
                .chain(
                    nodes
                        .scraps_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.scrap_heap_radius)),
                )
                .chain(
                    nodes
                        .forests_q
                        .iter()
                        .filter(|(_, _, f)| f.remaining > 0.05)
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.forest_tile_radius)),
                )
                .chain(
                    nodes
                        .oil_wells_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.oil_well_radius)),
                );
            let hub_half = hub_half_extents(&cfg);
            let box_obstacles = bldgs_q
                .iter()
                .map(|(be, _, b, tf, ..)| {
                    let bh = nodes
                        .bldg_extras_q
                        .get(be)
                        .ok()
                        .and_then(|e| e.0)
                        .map(|h| h.0)
                        .unwrap_or_else(|| b.kind.half_extents(&cfg));
                    (tf.translation.truncate(), bh)
                })
                .chain(sites_q.iter().map(|(_, _, tf, _, s, half_opt, ..)| {
                    (
                        tf.translation.truncate(),
                        half_opt
                            .map(|h| h.0)
                            .unwrap_or_else(|| s.kind.half_extents(&cfg)),
                    )
                }))
                .chain(
                    nodes
                        .waters_q
                        .iter()
                        .filter(|(_, _, w)| w.remaining > WATER_DRY_EPS)
                        .map(|(_, tf, _)| (tf.translation.truncate(), water_half)),
                )
                .chain(
                    drones_q
                        .iter()
                        .filter_map(|(_, _, _, tf, _, _, _, hs, ..)| {
                            hs.filter(|h| h.mode == HubMode::Building)
                                .map(|_| (tf.translation.truncate(), hub_half))
                        }),
                );
            let mut blocked = overlaps_box_footprint(bpos, half, circle_obstacles, box_obstacles)
                || nodes
                    .terrain
                    .as_deref()
                    .is_some_and(|t| t.overlaps_cliff_or_ramp_footprint(bpos, half));
            if !blocked
                && matches!(
                    kind,
                    BuildingKind::FuelingStation | BuildingKind::StorageTank
                )
            {
                let pipe_preview = build_render_pipe_preview(&bldgs_q, &sites_q, &nodes, &cfg);
                let bldg_cells = footprint_grid_cells(bpos, half, &cfg);
                if kind == BuildingKind::FuelingStation {
                    blocked =
                        pipe_preview.building_conflicts_with_pipes(&bldg_cells, FluidKind::Diesel);
                } else if kind == BuildingKind::StorageTank {
                    blocked = pipe_preview.storage_tank_bridges_conflicting_pipes(&bldg_cells);
                }
            }
            let ghost_col = if blocked {
                Color::srgba(1.0, 0.25, 0.22, 0.95)
            } else {
                Color::srgba(0.45, 0.95, 0.55, 0.9)
            };
            // Highlight every grid cell occupied by this building's (grid_w x grid_h) footprint
            let gw = stats.grid_w.max(1);
            let gh = stats.grid_h.max(1);
            let origin = bpos - half;
            for iy in 0..gh {
                for ix in 0..gw {
                    let cell_c = origin + Vec2::new((ix as f32 + 0.5) * g, (iy as f32 + 0.5) * g);
                    gizmos.rect_2d(
                        Isometry2d::from_translation(cell_c),
                        Vec2::splat(g - 2.0),
                        ghost_col.with_alpha(0.35),
                    );
                }
            }
            gizmos.rect_2d(
                Isometry2d::from_translation(bpos),
                (half * 2.0 - Vec2::splat(4.0)).max(Vec2::splat(6.0)),
                ghost_col,
            );
            if kind == BuildingKind::RecyclingPlant {
                let (solid_c, solid_h) = BuildingKind::recycling_solid_box(bpos, &cfg);
                gizmos.rect_2d(
                    Isometry2d::from_translation(solid_c),
                    (solid_h * 2.0 - Vec2::splat(6.0)).max(Vec2::splat(8.0)),
                    ghost_col,
                );
                for slot_pos in BuildingKind::recycling_work_slots(bpos, &cfg) {
                    gizmos.circle_2d(
                        Isometry2d::from_translation(slot_pos),
                        6.0,
                        ghost_col.with_alpha(0.75),
                    );
                }
                let (bay_c, bay_h) = BuildingKind::recycling_decommission_bay(bpos, &cfg);
                gizmos.rect_2d(
                    Isometry2d::from_translation(bay_c),
                    (bay_h * 2.0 - Vec2::splat(6.0)).max(Vec2::splat(10.0)),
                    ghost_col.with_alpha(0.85),
                );
                let arm = (bay_h.x.min(bay_h.y) * 0.4).max(6.0);
                gizmos.line_2d(
                    bay_c + Vec2::new(-arm, -arm),
                    bay_c + Vec2::new(arm, arm),
                    ghost_col.with_alpha(0.55),
                );
                gizmos.line_2d(
                    bay_c + Vec2::new(-arm, arm),
                    bay_c + Vec2::new(arm, -arm),
                    ghost_col.with_alpha(0.55),
                );
            } else if kind == BuildingKind::FuelingStation {
                let (solid_c, solid_h) = BuildingKind::fueling_solid_box(bpos, &cfg);
                gizmos.rect_2d(
                    Isometry2d::from_translation(solid_c),
                    (solid_h * 2.0 - Vec2::splat(6.0)).max(Vec2::splat(8.0)),
                    ghost_col,
                );
                for bay_pos in BuildingKind::fueling_bay_slots(bpos, &cfg) {
                    gizmos.circle_2d(
                        Isometry2d::from_translation(bay_pos),
                        6.0,
                        ghost_col.with_alpha(0.75),
                    );
                }
            } else if kind == BuildingKind::LaunchStation {
                let g = cfg.map.build_grid_size.max(8.0);
                let (solid_c, solid_h) = BuildingKind::launch_station_solid_box(bpos, &cfg);
                gizmos.rect_2d(
                    Isometry2d::from_translation(solid_c),
                    (solid_h * 2.0 - Vec2::splat(6.0)).max(Vec2::splat(8.0)),
                    ghost_col,
                );
                for pad_pos in BuildingKind::launch_pad_slots(bpos, &cfg) {
                    gizmos.rect_2d(
                        Isometry2d::from_translation(pad_pos),
                        Vec2::splat((g - 6.0).max(8.0)),
                        ghost_col.with_alpha(0.80),
                    );
                    gizmos.circle_2d(
                        Isometry2d::from_translation(pad_pos),
                        (g * 0.24).max(4.5),
                        ghost_col.with_alpha(0.75),
                    );
                }
            }
            if blocked {
                let sx = half.x * 0.7;
                let sy = half.y * 0.7;
                gizmos.line_2d(
                    bpos + Vec2::new(-sx, -sy),
                    bpos + Vec2::new(sx, sy),
                    ghost_col,
                );
                gizmos.line_2d(
                    bpos + Vec2::new(-sx, sy),
                    bpos + Vec2::new(sx, -sy),
                    ghost_col,
                );
            }
            if stats.service_radius > half.x.max(half.y) + 5.0 {
                let ring_col = if blocked {
                    Color::srgba(1.0, 0.25, 0.22, 0.35)
                } else if kind == BuildingKind::PowerPlant {
                    Color::srgba(1.0, 0.92, 0.3, 0.45)
                } else {
                    Color::srgba(0.45, 0.85, 1.0, 0.38)
                };
                gizmos.circle_2d(
                    Isometry2d::from_translation(bpos),
                    stats.service_radius,
                    ring_col,
                );
            }
        }
    }

    // 9. Transport / Miner assignment targeting reticle under cursor
    if control.assigning_transport.is_some() {
        if let Some(cpos) = control.cursor_world {
            gizmos.circle_2d(
                Isometry2d::from_translation(cpos),
                22.0,
                Color::srgba(0.35, 0.95, 1.0, 0.9),
            );
        }
    } else if control.assigning_miner.is_some()
        && let Some(cpos) = control.cursor_world
    {
        gizmos.circle_2d(
            Isometry2d::from_translation(cpos),
            22.0,
            Color::srgba(0.95, 0.78, 0.25, 0.9),
        );
    } else if control.assigning_recycling.is_some()
        && let Some(cpos) = control.cursor_world
    {
        gizmos.circle_2d(
            Isometry2d::from_translation(cpos),
            22.0,
            Color::srgba(0.35, 1.0, 0.65, 0.9),
        );
    }
}

fn draw_patch_perimeter_edges(
    gizmos: &mut Gizmos,
    pos: Vec2,
    cell: (i32, i32),
    half: f32,
    map_half: Vec2,
    active_cells: &HashSet<(i32, i32)>,
    edge_col: Color,
) {
    // Skip edges flush with the outer map boundary (e.g. rivers flowing off the edge of the map)
    // so patch shorelines never overlap and z-fight/flicker against the map boundary outline.
    const EDGE_EPS: f32 = 0.5;
    let (gx, gy) = cell;
    if pos.x + half < map_half.x - EDGE_EPS && !active_cells.contains(&(gx + 1, gy)) {
        gizmos.line_2d(
            pos + Vec2::new(half, -half),
            pos + Vec2::new(half, half),
            edge_col,
        );
    }
    if pos.x - half > -map_half.x + EDGE_EPS && !active_cells.contains(&(gx - 1, gy)) {
        gizmos.line_2d(
            pos + Vec2::new(-half, -half),
            pos + Vec2::new(-half, half),
            edge_col,
        );
    }
    if pos.y + half < map_half.y - EDGE_EPS && !active_cells.contains(&(gx, gy + 1)) {
        gizmos.line_2d(
            pos + Vec2::new(-half, half),
            pos + Vec2::new(half, half),
            edge_col,
        );
    }
    if pos.y - half > -map_half.y + EDGE_EPS && !active_cells.contains(&(gx, gy - 1)) {
        gizmos.line_2d(
            pos + Vec2::new(-half, -half),
            pos + Vec2::new(half, -half),
            edge_col,
        );
    }
}

/// Deterministic `[0.0, 1.0)` hash for organic, non-repetitive interior details on grid tiles.
fn cell_hash(gx: i32, gy: i32, salt: u32) -> f32 {
    let mut x = (gx as u32).wrapping_mul(0x9E37_79B1)
        ^ (gy as u32).wrapping_mul(0x85EB_CA77)
        ^ salt.wrapping_mul(0xC2B2_AE3D);
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    (x & 0x00FF_FFFF) as f32 / 16_777_216.0
}

fn draw_mini_bar(gizmos: &mut Gizmos, center: Vec2, width: f32, frac: f32, color: Color) {
    let half = width * 0.5;
    let left = center - Vec2::new(half, 0.0);
    let right = center + Vec2::new(half, 0.0);
    gizmos.line_2d(left, right, Color::srgba(0.1, 0.1, 0.1, 0.85));
    let fill_end = left + Vec2::new(width * frac.clamp(0.0, 1.0), 0.0);
    gizmos.line_2d(left, fill_end, color);
}

fn tier_color(tier: DamageTier) -> Color {
    match tier {
        DamageTier::Nominal => Color::srgb(0.25, 0.92, 0.42),
        DamageTier::Minor => Color::srgb(0.88, 0.92, 0.25),
        DamageTier::Moderate => Color::srgb(1.0, 0.58, 0.15),
        DamageTier::Heavy | DamageTier::Catastrophic => Color::srgb(0.95, 0.22, 0.22),
    }
}

type RenderAerialDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static BodyRadius,
        &'static Health,
        Option<&'static Power>,
        Has<UnlimitedSupplies>,
        &'static AerialFlight,
        &'static AerialTask,
    ),
>;

/// Shared aerial flight overlays (airborne lift/rotor ring vs. landed frame, active flight
/// tracks, and the live cursor range/reveal-radius preview when targeting a `Surveil` mission).
#[allow(clippy::too_many_arguments)]
fn draw_aerial_flight_and_surveil_overlays(
    mut gizmos: Gizmos,
    cfg: Res<GameConfig>,
    fog: Res<FogOfWar>,
    control: Res<PlayerControl>,
    perf: Option<Res<PerfCollector>>,
    stations_q: Query<(&Building, &Transform, &Health), Without<Drone>>,
    aerial_q: RenderAerialDroneQuery,
) {
    let _perf = perf
        .as_deref()
        .map(|p| p.scope(PerfScope::AppRenderOverlays));
    let station_pos = |ls_e: Entity| -> Option<Vec2> {
        stations_q
            .get(ls_e)
            .ok()
            .filter(|(b, _, h)| {
                b.kind == BuildingKind::LaunchStation
                    && !h.is_destroyed()
                    && !h.is_disabled(&cfg.health)
            })
            .map(|(_, tf, _)| tf.translation.truncate())
    };

    // 1. Shared flight visuals for every visible aerial drone
    for (entity, faction, drone, tf, br, health, _power, _unlimited, flight, task) in
        aerial_q.iter()
    {
        if !drone.kind.is_aerial() || health.is_destroyed() {
            continue;
        }
        let pos = tf.translation.truncate();
        if *faction == Faction::Red && !fog.is_visible(Faction::Blue, pos) {
            continue;
        }
        let selected = control.selected == Some(entity);
        let r = br.0 * flight.visual_scale_mult();

        // High-contrast fuselage outline / wings so aerial drones stand out clearly over pads & buildings
        let (_, rot_angle) = tf.rotation.to_axis_angle();
        let fwd = Vec2::from_angle(if tf.rotation.z < 0.0 {
            -rot_angle
        } else {
            rot_angle
        });
        let right = Vec2::new(-fwd.y, fwd.x);
        let trim_col = if *faction == Faction::Blue {
            Color::srgba(0.90, 0.98, 1.0, 0.95)
        } else {
            Color::srgba(1.0, 0.88, 0.84, 0.95)
        };
        let nose = pos + fwd * (r * 1.15);
        let wing_l = pos - fwd * (r * 0.75) + right * (r * 0.85);
        let wing_r = pos - fwd * (r * 0.75) - right * (r * 0.85);
        gizmos.line_2d(nose, wing_l, trim_col);
        gizmos.line_2d(nose, wing_r, trim_col);
        gizmos.line_2d(wing_l, wing_r, trim_col.with_alpha(0.75));

        if flight.is_airborne() {
            // Crisp airborne lift ring + spinning rotor cross driven by `flight.rotor_phase`
            let lift_col = if *faction == Faction::Blue {
                Color::srgba(0.45, 0.96, 1.0, 0.45 + 0.40 * flight.altitude)
            } else {
                Color::srgba(1.0, 0.56, 0.44, 0.45 + 0.40 * flight.altitude)
            };
            gizmos.circle_2d(Isometry2d::from_translation(pos), r * 1.38, lift_col);
            let blade_r = r * 1.25;
            let a0 = flight.rotor_phase;
            let a1 = flight.rotor_phase + std::f32::consts::FRAC_PI_2;
            let v0 = Vec2::from_angle(a0) * blade_r;
            let v1 = Vec2::from_angle(a1) * blade_r;
            gizmos.line_2d(pos - v0, pos + v0, lift_col.with_alpha(0.70));
            gizmos.line_2d(pos - v1, pos + v1, lift_col.with_alpha(0.70));
        } else {
            // Landed/parked indicator: subtle grounded corner skids
            let ground_col = Color::srgba(0.70, 0.78, 0.86, 0.45);
            let s = br.0 * 0.95;
            gizmos.line_2d(
                pos + Vec2::new(-s, -s * 0.7),
                pos + Vec2::new(-s, s * 0.7),
                ground_col,
            );
            gizmos.line_2d(
                pos + Vec2::new(s, -s * 0.7),
                pos + Vec2::new(s, s * 0.7),
                ground_col,
            );
        }

        // Show active surveillance mission flight path + orbit ring for friendly drones
        if *faction == Faction::Blue
            && let AerialBehavior::Surveilling {
                target,
                orbit_radius,
                phase,
                ..
            } = &task.state
        {
            let alpha = if selected { 0.72 } else { 0.30 };
            let path_col = Color::srgba(0.32, 0.92, 1.0, alpha);
            let home_pos = resolve_aerial_return_pos(flight, pos, &cfg, station_pos);
            match phase {
                SurveilPhase::Outbound | SurveilPhase::Orbiting => {
                    gizmos.line_2d(pos, *target, path_col);
                    gizmos.circle_2d(
                        Isometry2d::from_translation(*target),
                        *orbit_radius,
                        path_col,
                    );
                    if selected {
                        let reveal_r = AerialFlight::surveil_reveal_radius(drone.kind.stats(&cfg));
                        gizmos.circle_2d(
                            Isometry2d::from_translation(*target),
                            reveal_r,
                            Color::srgba(0.32, 0.92, 1.0, 0.25),
                        );
                    }
                }
                SurveilPhase::Returning => {
                    gizmos.line_2d(pos, home_pos, Color::srgba(0.55, 0.95, 0.65, alpha));
                }
            }
        }
    }

    // 2. Live Surveil targeting preview under player cursor
    let Some(drone_e) = control.targeting_surveil else {
        return;
    };
    let Some(cursor) = control.cursor_world else {
        return;
    };
    let Ok((_, faction, drone, tf, _, health, power_opt, unlimited, flight, _)) =
        aerial_q.get(drone_e)
    else {
        return;
    };
    if *faction != Faction::Blue
        || !drone.kind.is_aerial()
        || health.is_destroyed()
        || health.is_disabled(&cfg.health)
    {
        return;
    }

    let stats = drone.kind.stats(&cfg);
    let drone_pos = tf.translation.truncate();
    let return_pos = resolve_aerial_return_pos(flight, drone_pos, &cfg, station_pos);
    let orbit_radius = stats.surveil_orbit_radius.max(30.0);
    let reveal_radius = AerialFlight::surveil_reveal_radius(stats);
    let eff_power = effective_surveil_power(stats, power_opt, unlimited);
    let viable = can_reach_surveil_target(
        drone_pos,
        cursor,
        return_pos,
        orbit_radius,
        stats,
        power_opt,
        unlimited,
        flight.is_airborne(),
    );

    let (main_col, soft_col) = if viable {
        (
            Color::srgba(0.24, 0.96, 0.72, 0.92),
            Color::srgba(0.24, 0.96, 0.72, 0.38),
        )
    } else {
        (
            Color::srgba(0.98, 0.28, 0.25, 0.92),
            Color::srgba(0.98, 0.28, 0.25, 0.38),
        )
    };

    // Connecting line from drone to cursor (plus subtle return leg to home pad if distinct)
    gizmos.line_2d(drone_pos, cursor, main_col);
    if return_pos.distance(drone_pos) > 12.0 {
        gizmos.line_2d(cursor, return_pos, soft_col);
    }

    // Outer circle: exact fog-of-war area revealed during the surveillance orbit
    gizmos.circle_2d(
        Isometry2d::from_translation(cursor),
        reveal_radius,
        main_col,
    );
    // Inner circle: actual circular flight orbit the drone will fly
    gizmos.circle_2d(Isometry2d::from_translation(cursor), orbit_radius, soft_col);
    // Crosshair at target center
    let cs = 12.0;
    gizmos.line_2d(
        cursor + Vec2::new(-cs, 0.0),
        cursor + Vec2::new(cs, 0.0),
        main_col,
    );
    gizmos.line_2d(
        cursor + Vec2::new(0.0, -cs),
        cursor + Vec2::new(0.0, cs),
        main_col,
    );

    // Subtle max-range ring centered on the drone when landed (helps gauge battery reach)
    if !flight.is_airborne() {
        let max_r = AerialFlight::max_surveil_radius(stats, eff_power);
        if max_r > 20.0 {
            gizmos.circle_2d(
                Isometry2d::from_translation(drone_pos),
                max_r,
                Color::srgba(0.45, 0.85, 1.0, 0.18),
            );
        }
    }
}
