use bevy::prelude::*;

use sim::config::GameConfig;
use sim::fog::FogOfWar;
use sim::map::{
    compute_trench_line, is_trench_cell_blocked, overlaps_box_footprint, snap_building_to_grid,
    snap_to_build_grid, world_to_build_grid,
};
use sim::territory::TerritoryState;
use sim::types::*;

use crate::PlayerControl;
use crate::visuals::FactionColors;

pub struct RenderOverlayPlugin;

impl Plugin for RenderOverlayPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, draw_world_overlays);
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
        &'static Power,
        Option<&'static HubState>,
        Option<&'static CombatUnit>,
        Option<&'static WorkerTask>,
        Option<&'static ProductionPaused>,
        Option<&'static TransportAssignment>,
        Option<&'static MinerAssignment>,
    ),
>;

#[allow(clippy::too_many_arguments)]
fn draw_world_overlays(
    mut gizmos: Gizmos,
    cfg: Res<GameConfig>,
    fog: Res<FogOfWar>,
    territory: Res<TerritoryState>,
    control: Res<PlayerControl>,
    ores_q: Query<(Entity, &Transform, &OreDeposit)>,
    scraps_q: Query<(Entity, &Transform, &ScrapHeap)>,
    sites_q: Query<(Entity, &Faction, &Transform, &BodyRadius, &ConstructionSite)>,
    bldgs_q: RenderBuildingQuery,
    drones_q: RenderDroneQuery,
    proj_q: Query<(&Transform, &Projectile)>,
    fx_q: Query<(&Transform, &ExplosionFx)>,
) {
    // 1. Map boundary outline
    gizmos.rect_2d(
        Isometry2d::IDENTITY,
        Vec2::new(cfg.map.width, cfg.map.height),
        Color::srgb(0.32, 0.25, 0.18),
    );

    // 2. Dynamic Territory / Frontline Borders (design.txt L143)
    for &(a, b) in &territory.blue_border_segments {
        gizmos.line_2d(a, b, Color::srgba(0.25, 0.62, 1.0, 0.85));
    }
    for &(a, b) in &territory.red_border_segments {
        if fog.is_revealed(Faction::Blue, (a + b) * 0.5) {
            gizmos.line_2d(a, b, Color::srgba(1.0, 0.28, 0.25, 0.85));
        }
    }

    // 3. Ore deposit remaining ratio indicator + selection ring
    for (entity, tf, ore) in ores_q.iter() {
        let pos = tf.translation.truncate();
        if !fog.is_revealed(Faction::Blue, pos) {
            continue;
        }
        let frac = (ore.remaining / ore.max_ore.max(1.0)).clamp(0.0, 1.0);
        if frac > 0.01 {
            gizmos.circle_2d(
                Isometry2d::from_translation(pos),
                cfg.map.ore_deposit_radius * (0.35 + 0.55 * frac),
                Color::srgb(0.86, 0.72, 0.30),
            );
        }
        if control.selected == Some(entity) {
            gizmos.circle_2d(
                Isometry2d::from_translation(pos),
                cfg.map.ore_deposit_radius + 6.0,
                Color::srgb(1.0, 0.95, 0.3),
            );
        }
    }

    // 3b. Scrap heap remaining ratio indicator + selection ring
    for (entity, tf, scrap) in scraps_q.iter() {
        let pos = tf.translation.truncate();
        if !fog.is_revealed(Faction::Blue, pos) {
            continue;
        }
        let frac = (scrap.remaining / scrap.max_scrap.max(1.0)).clamp(0.0, 1.0);
        if frac > 0.01 {
            let r = cfg.map.scrap_heap_radius * (0.35 + 0.55 * frac);
            let col = Color::srgb(0.82, 0.46, 0.24);
            gizmos.circle_2d(Isometry2d::from_translation(pos), r, col);
            let s = r * 0.45;
            gizmos.line_2d(pos + Vec2::new(-s, -s), pos + Vec2::new(s, s), col);
            gizmos.line_2d(pos + Vec2::new(-s, s), pos + Vec2::new(s, -s), col);
        }
        if control.selected == Some(entity) {
            gizmos.circle_2d(
                Isometry2d::from_translation(pos),
                cfg.map.scrap_heap_radius + 6.0,
                Color::srgb(1.0, 0.95, 0.3),
            );
        }
    }

    // 4. Construction sites (progress & metal bars + grid-matched rectangle outline)
    for (entity, faction, tf, _br, site) in sites_q.iter() {
        let pos = tf.translation.truncate();
        if *faction == Faction::Red && !fog.is_visible(Faction::Blue, pos) {
            continue;
        }
        let half = site.kind.half_extents(&cfg);
        let size = (half * 2.0 - Vec2::splat(2.0)).max(Vec2::splat(8.0));
        gizmos.rect_2d(
            Isometry2d::from_translation(pos),
            size,
            Color::srgba(0.95, 0.95, 0.95, 0.55),
        );
        let bar_w = (half.x * 1.6).max(24.0);
        let metal_frac = (site.metal_delivered / site.metal_required.max(1.0)).clamp(0.0, 1.0);
        let work_frac = (site.work_done / site.work_required.max(0.1)).clamp(0.0, 1.0);
        draw_mini_bar(
            &mut gizmos,
            pos + Vec2::new(0.0, half.y + 6.0),
            bar_w,
            metal_frac,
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
    ) in bldgs_q.iter()
    {
        let pos = tf.translation.truncate();
        let is_vis = *faction == Faction::Blue || fog.is_visible(Faction::Blue, pos);
        if !is_vis {
            continue;
        }
        let half = bldg.kind.half_extents(&cfg);
        let r = half.x.min(half.y);
        let selected = control.selected == Some(entity);

        // Crisp border matching the exact grid footprint occupied by this building
        if bldg.kind != BuildingKind::Trench {
            gizmos.rect_2d(
                Isometry2d::from_translation(pos),
                (half * 2.0 - Vec2::splat(4.0)).max(Vec2::splat(6.0)),
                faction.accent_color().with_alpha(0.55),
            );
        }

        // Distinctive crisp inner geometric symbols so buildings are readable at a glance
        match bldg.kind {
            BuildingKind::PowerPlant => {
                gizmos.circle_2d(
                    Isometry2d::from_translation(pos),
                    r * 0.48,
                    Color::srgb(1.0, 0.92, 0.25),
                );
                if selected {
                    gizmos.circle_2d(
                        Isometry2d::from_translation(pos),
                        bldg.kind.stats(&cfg).service_radius,
                        Color::srgba(1.0, 0.92, 0.3, 0.45),
                    );
                }
            }
            BuildingKind::RechargeStation => {
                gizmos.circle_2d(
                    Isometry2d::from_translation(pos),
                    r * 0.55,
                    Color::srgb(0.35, 0.95, 1.0),
                );
                if selected {
                    gizmos.circle_2d(
                        Isometry2d::from_translation(pos),
                        bldg.kind.stats(&cfg).service_radius,
                        Color::srgba(0.35, 0.95, 1.0, 0.4),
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
                gizmos.circle_2d(Isometry2d::from_translation(pos), r * 0.52, col);
                gizmos.rect_2d(
                    Isometry2d::new(pos, Rot2::radians(std::f32::consts::FRAC_PI_4)),
                    Vec2::splat(r * 0.48),
                    col,
                );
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
                    Some(FactorySection::Drones) => {
                        gizmos.circle_2d(
                            Isometry2d::from_translation(pos),
                            r * 0.24,
                            Color::srgb(0.45, 0.85, 1.0),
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

        // Health bar if damaged
        if bldg.kind != BuildingKind::Trench && health.fraction() < 0.995 {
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

    // 6. Drones: bars, status rings, Hub mode/move lines, Artillery sector targets, Transport links
    for (
        entity,
        faction,
        drone,
        tf,
        br,
        health,
        power,
        hub,
        combat,
        worker,
        prod_paused,
        assign,
        miner_assign,
    ) in drones_q.iter()
    {
        let pos = tf.translation.truncate();
        if *faction == Faction::Red && !fog.is_visible(Faction::Blue, pos) {
            continue;
        }
        let r = br.0;
        let selected = control.selected == Some(entity);

        // Hub visuals
        if let Some(hs) = hub {
            if hs.mode == HubMode::Building {
                gizmos.circle_2d(
                    Isometry2d::from_translation(pos),
                    r * 0.65,
                    Color::srgb(0.95, 0.95, 1.0),
                );
                if prod_paused.is_some_and(|p| p.0) {
                    let h = r * 0.36;
                    let dx = r * 0.15;
                    let col = Color::srgb(1.0, 0.88, 0.22);
                    gizmos.line_2d(pos + Vec2::new(-dx, -h), pos + Vec2::new(-dx, h), col);
                    gizmos.line_2d(pos + Vec2::new(dx, -h), pos + Vec2::new(dx, h), col);
                }
                if selected {
                    gizmos.circle_2d(
                        Isometry2d::from_translation(pos),
                        cfg.power.hub_service_radius,
                        Color::srgba(0.4, 0.9, 1.0, 0.4),
                    );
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

        // Health bar (always show when damaged or selected)
        let tier = health.tier(&cfg.health);
        if health.fraction() < 0.99 || selected {
            draw_mini_bar(
                &mut gizmos,
                pos + Vec2::new(0.0, r + 5.0),
                r * 2.0,
                health.fraction(),
                tier_color(tier),
            );
        }

        // Power bar (show when below 70% or selected)
        if power.fraction() < 0.70 || selected {
            draw_mini_bar(
                &mut gizmos,
                pos + Vec2::new(0.0, r + 9.0),
                r * 2.0,
                power.fraction(),
                Color::srgb(0.3, 0.85, 1.0),
            );
        }

        // Ammo bar for combat units (show when below 85% or selected)
        if let Some(c) = combat {
            if c.ammo_fraction() < 0.85 || selected {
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
        }

        // Disabled (Heavy damage) indicator
        if tier == DamageTier::Heavy {
            gizmos.circle_2d(
                Isometry2d::from_translation(pos),
                r + 3.0,
                Color::srgb(1.0, 0.35, 0.1),
            );
        }
        // Offline (0% power) indicator
        if power.is_offline() {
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

        if selected {
            gizmos.circle_2d(
                Isometry2d::from_translation(pos),
                r + 6.0,
                Color::srgb(1.0, 0.95, 0.3),
            );
            if let Some(asgn) = assign {
                let target_pos = bldgs_q
                    .get(asgn.building)
                    .ok()
                    .map(|(_, _, _, btf, br, ..)| (btf.translation.truncate(), br.0))
                    .or_else(|| {
                        drones_q
                            .get(asgn.building)
                            .ok()
                            .map(|(_, _, _, htf, hbr, ..)| (htf.translation.truncate(), hbr.0))
                    })
                    .or_else(|| {
                        sites_q
                            .get(asgn.building)
                            .ok()
                            .map(|(_, _, stf, sbr, _)| (stf.translation.truncate(), sbr.0))
                    });
                if let Some((tpos, trad)) = target_pos {
                    let link_col = Color::srgba(0.35, 0.95, 1.0, 0.85);
                    gizmos.line_2d(pos, tpos, link_col);
                    gizmos.circle_2d(Isometry2d::from_translation(tpos), trad + 8.0, link_col);
                }
            }
            if let Some(ma) = miner_assign {
                if let Ok((_, otf, _)) = ores_q.get(ma.ore_deposit) {
                    let opos = otf.translation.truncate();
                    let link_col = Color::srgba(0.95, 0.78, 0.25, 0.9);
                    gizmos.line_2d(pos, opos, link_col);
                    gizmos.circle_2d(
                        Isometry2d::from_translation(opos),
                        cfg.map.ore_deposit_radius + 8.0,
                        link_col,
                    );
                } else if let Ok((_, stf, _)) = scraps_q.get(ma.ore_deposit) {
                    let spos = stf.translation.truncate();
                    let link_col = Color::srgba(0.88, 0.52, 0.25, 0.9);
                    gizmos.line_2d(pos, spos, link_col);
                    gizmos.circle_2d(
                        Isometry2d::from_translation(spos),
                        cfg.map.scrap_heap_radius + 8.0,
                        link_col,
                    );
                }
            }
        }
    }

    // 7. Projectiles & Explosions
    for (tf, proj) in proj_q.iter() {
        let pos = tf.translation.truncate();
        if !fog.is_visible(Faction::Blue, pos) {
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
        if !fog.is_visible(Faction::Blue, pos) {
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
            let solid_obstacles: Vec<(Vec2, f32)> = ores_q
                .iter()
                .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
                .chain(
                    scraps_q
                        .iter()
                        .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.scrap_heap_radius)),
                )
                .chain(bldgs_q.iter().filter_map(|(_, _, b, tf, br, ..)| {
                    if b.kind != BuildingKind::Trench {
                        Some((tf.translation.truncate(), br.0))
                    } else {
                        None
                    }
                }))
                .chain(sites_q.iter().filter_map(|(_, _, tf, br, s)| {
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
                .chain(sites_q.iter().filter_map(|(_, _, tf, _, s)| {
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
                let blocked = is_trench_cell_blocked(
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
        } else {
            let stats = kind.stats(&cfg);
            let bpos = snap_building_to_grid(raw_cpos, kind, &cfg);
            let half = kind.half_extents(&cfg);
            let circle_obstacles =
                ores_q
                    .iter()
                    .map(|(_, tf, _)| (tf.translation.truncate(), cfg.map.ore_deposit_radius))
                    .chain(
                        scraps_q.iter().map(|(_, tf, _)| {
                            (tf.translation.truncate(), cfg.map.scrap_heap_radius)
                        }),
                    )
                    .chain(drones_q.iter().filter_map(
                        |(_, _, _, tf, br, _, _, hs, _, _, _, _, _)| {
                            hs.filter(|h| h.mode == HubMode::Building)
                                .map(|_| (tf.translation.truncate(), br.0))
                        },
                    ));
            let box_obstacles = bldgs_q
                .iter()
                .map(|(_, _, b, tf, ..)| (tf.translation.truncate(), b.kind.half_extents(&cfg)))
                .chain(sites_q.iter().map(|(_, _, tf, _, s)| {
                    (tf.translation.truncate(), s.kind.half_extents(&cfg))
                }));
            let blocked = overlaps_box_footprint(bpos, half, circle_obstacles, box_obstacles);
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
    }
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
