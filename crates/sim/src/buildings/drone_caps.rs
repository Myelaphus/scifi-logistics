use bevy::prelude::*;

use crate::buildings::building_prod_mult;
use crate::config::GameConfig;
use crate::core::MatchResetWorld;
use crate::perf::{PerfCollector, PerfScope};
use crate::types::*;

pub(crate) fn on_match_reset_drone_caps(
    _trigger: On<MatchResetWorld>,
    mut caps: ResMut<DroneCapState>,
) {
    *caps = DroneCapState::default();
}

type DroneCenterUpdateQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Building,
        &'static Health,
        &'static PowerStatus,
        Option<&'static ProductionPaused>,
        &'static mut Inventory,
        &'static mut DroneCenterState,
    ),
    Without<DemolitionOrder>,
>;

/// Handles automatic per-module construction and demolition inside every `BuildingKind::DroneCenter`:
/// - `WaitingResources` consumes `module_metal_cost` + `module_copper_wire_cost` once present and
///   starts the construction timer (requires power & operational health).
/// - `Constructing` advances with building power/health efficiency until becoming `Active`.
/// - `Demolishing` advances automatically (even during power shortages so players can shed load)
///   and refunds `module_refund_fraction` of the Metal + Copper Wire cost into the building's
///   inventory upon completion.
pub fn update_drone_centers(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    mut q: DroneCenterUpdateQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimBuildings));
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    let stats = &cfg.buildings.drone_center;
    let m_cost = stats.module_metal_cost.max(0.0);
    let w_cost = stats.module_copper_wire_cost.max(0.0);
    let build_dur = stats.module_build_time.max(0.1);
    let refund_frac = stats.module_refund_fraction.clamp(0.0, 1.0);

    for (bldg, health, power, paused_opt, mut inv, mut state) in q.iter_mut() {
        if bldg.kind != BuildingKind::DroneCenter || health.is_destroyed() {
            continue;
        }
        let paused = paused_opt.is_some_and(|p| p.0);
        let prod_mult = building_prod_mult(health, power, &cfg);
        let demo_mult = if health.is_disabled(&cfg.health) {
            0.0
        } else {
            1.0
        };

        for slot in &mut state.slots {
            match *slot {
                DroneCenterModuleSlot::Empty | DroneCenterModuleSlot::Active { .. } => {}
                DroneCenterModuleSlot::WaitingResources { category } => {
                    if !paused
                        && prod_mult > 0.0
                        && inv.amount(ResourceKind::Metal) + 0.001 >= m_cost
                        && inv.amount(ResourceKind::CopperWire) + 0.001 >= w_cost
                    {
                        if m_cost > 0.0 {
                            inv.take(ResourceKind::Metal, m_cost);
                        }
                        if w_cost > 0.0 {
                            inv.take(ResourceKind::CopperWire, w_cost);
                        }
                        *slot = DroneCenterModuleSlot::Constructing {
                            category,
                            progress: 0.0,
                            duration: build_dur,
                        };
                    }
                }
                DroneCenterModuleSlot::Constructing {
                    category,
                    ref mut progress,
                    duration,
                } => {
                    if !paused && prod_mult > 0.0 {
                        *progress += dt * prod_mult;
                        if *progress >= duration {
                            *slot = DroneCenterModuleSlot::Active { category };
                        }
                    }
                }
                DroneCenterModuleSlot::Demolishing {
                    ref mut progress,
                    duration,
                    ..
                } => {
                    if demo_mult > 0.0 {
                        *progress += dt * demo_mult;
                        if *progress >= duration {
                            let m_ref = m_cost * refund_frac;
                            let w_ref = w_cost * refund_frac;
                            if m_ref > 0.01 {
                                inv.add_unfiltered(ResourceKind::Metal, m_ref);
                            }
                            if w_ref > 0.01 {
                                inv.add_unfiltered(ResourceKind::CopperWire, w_ref);
                            }
                            *slot = DroneCenterModuleSlot::Empty;
                        }
                    }
                }
            }
        }
    }
}

type CapHubQuery<'w, 's> =
    Query<'w, 's, (&'static Faction, &'static Health), (With<HubState>, Without<Building>)>;

type CapCenterQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Building,
        &'static Health,
        &'static PowerStatus,
        &'static DroneCenterState,
        Option<&'static DemolitionOrder>,
    ),
    Without<Drone>,
>;

type CapDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static Health,
        Has<OverCapDisabled>,
        (
            Has<UnlimitedSupplies>,
            Has<UnlimitedPower>,
            Has<ExemptFromDroneCap>,
        ),
    ),
    Without<Building>,
>;

/// Recomputes each faction's per-category drone caps from alive Hubs, powered operational
/// `DroneCenter` modules, and any dynamic modifiers, then enables/disables units via
/// `OverCapDisabled` so over-cap units remain disabled until the cap is raised again.
pub fn update_drone_caps_and_overcap(
    mut commands: Commands,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    mut caps: ResMut<DroneCapState>,
    hubs_q: CapHubQuery,
    centers_q: CapCenterQuery,
    drones_q: CapDroneQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimBuildings));
    let mut blue_cap = [0usize; DroneCategory::COUNT];
    let mut red_cap = [0usize; DroneCategory::COUNT];

    // 1. Base caps provided by each alive, non-disabled Hub
    for (faction, health) in hubs_q.iter() {
        if health.is_destroyed() || health.is_disabled(&cfg.health) {
            continue;
        }
        let target = match faction {
            Faction::Blue => &mut blue_cap,
            Faction::Red => &mut red_cap,
        };
        for cat in DroneCategory::ALL {
            target[cat.index()] += cfg.drone_caps.hub_base(cat);
        }
    }

    // 2. Stackable bonuses from powered, non-disabled, non-demolishing Drone Centers
    for (faction, bldg, health, power, dc_state, demo) in centers_q.iter() {
        if bldg.kind != BuildingKind::DroneCenter
            || health.is_destroyed()
            || health.is_disabled(&cfg.health)
            || demo.is_some()
            || power.efficiency <= 0.05
        {
            continue;
        }
        let target = match faction {
            Faction::Blue => &mut blue_cap,
            Faction::Red => &mut red_cap,
        };
        for cat in DroneCategory::ALL {
            target[cat.index()] += dc_state.active_cap_bonus(cat, &cfg);
        }
    }

    // 3. Apply any dynamic additive/subtractive modifiers
    for cat in DroneCategory::ALL {
        let i = cat.index();
        blue_cap[i] = (blue_cap[i] as i32 + caps.blue_modifier[i]).max(0) as usize;
        red_cap[i] = (red_cap[i] as i32 + caps.red_modifier[i]).max(0) as usize;
    }

    // 4. Bucket live non-destroyed, non-UnlimitedSupplies drones by (faction, category)
    let mut blue_buckets: [Vec<(Entity, bool)>; DroneCategory::COUNT] = Default::default();
    let mut red_buckets: [Vec<(Entity, bool)>; DroneCategory::COUNT] = Default::default();

    for (
        entity,
        faction,
        drone,
        health,
        is_over_cap,
        (unlimited_supplies, unlimited_power, exempt_from_cap),
    ) in drones_q.iter()
    {
        if health.is_destroyed() || unlimited_supplies || unlimited_power || exempt_from_cap {
            continue;
        }
        let Some(cat) = drone.kind.category() else {
            continue;
        };
        match faction {
            Faction::Blue => blue_buckets[cat.index()].push((entity, is_over_cap)),
            Faction::Red => red_buckets[cat.index()].push((entity, is_over_cap)),
        }
    }

    let mut blue_used = [0usize; DroneCategory::COUNT];
    let mut blue_active = [0usize; DroneCategory::COUNT];
    let mut red_used = [0usize; DroneCategory::COUNT];
    let mut red_active = [0usize; DroneCategory::COUNT];

    let reconcile = |commands: &mut Commands,
                     buckets: &mut [Vec<(Entity, bool)>; DroneCategory::COUNT],
                     cap_arr: &[usize; DroneCategory::COUNT],
                     used_arr: &mut [usize; DroneCategory::COUNT],
                     active_arr: &mut [usize; DroneCategory::COUNT]| {
        for cat in DroneCategory::ALL {
            let i = cat.index();
            let list = &buckets[i];
            let used = list.len();
            let cap = cap_arr[i];
            used_arr[i] = used;

            if used <= cap {
                // Re-enable all previously over-cap disabled units in this category
                for &(e, was_disabled) in list {
                    if was_disabled {
                        commands.entity(e).try_remove::<OverCapDisabled>();
                    }
                }
                active_arr[i] = used;
            } else {
                let excess = used - cap;
                let mut already_disabled: Vec<Entity> = list
                    .iter()
                    .filter_map(|&(e, dis)| dis.then_some(e))
                    .collect();
                let mut currently_active: Vec<Entity> = list
                    .iter()
                    .filter_map(|&(e, dis)| (!dis).then_some(e))
                    .collect();

                // Deterministic ordering: re-enable oldest disabled first, disable newest active first
                already_disabled.sort_by_key(|e| e.index_u32());
                currently_active.sort_by_key(|a| std::cmp::Reverse(a.index_u32()));

                if already_disabled.len() > excess {
                    let to_enable = already_disabled.len() - excess;
                    for &e in already_disabled.iter().take(to_enable) {
                        commands.entity(e).try_remove::<OverCapDisabled>();
                    }
                } else if already_disabled.len() < excess {
                    let to_disable = excess - already_disabled.len();
                    for &e in currently_active.iter().take(to_disable) {
                        commands.entity(e).try_insert(OverCapDisabled);
                    }
                }
                active_arr[i] = cap;
            }
        }
    };

    reconcile(
        &mut commands,
        &mut blue_buckets,
        &blue_cap,
        &mut blue_used,
        &mut blue_active,
    );
    reconcile(
        &mut commands,
        &mut red_buckets,
        &red_cap,
        &mut red_used,
        &mut red_active,
    );

    caps.blue_used = blue_used;
    caps.blue_active = blue_active;
    caps.blue_cap = blue_cap;
    caps.red_used = red_used;
    caps.red_active = red_active;
    caps.red_cap = red_cap;
}
