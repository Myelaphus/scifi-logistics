use bevy::prelude::*;
use std::collections::HashMap;

use crate::battle_groups::BattleGroupMember;
use crate::config::GameConfig;
use crate::core::{MatchResetWorld, SimSet};
use crate::perf::{PerfCollector, PerfScope};
use crate::types::*;

/// Compact spatial record for a live drone.
#[derive(Clone, Copy, Debug)]
pub struct SpatialDrone {
    pub entity: Entity,
    pub faction: Faction,
    pub pos: Vec2,
    pub radius: f32,
    pub velocity: Vec2,
    pub mass: f32,
    pub is_immovable: bool,
    pub is_hub_building: bool,
    pub is_trenched: bool,
    pub is_aerial: bool,
    pub bg_group_id: Option<u32>,
}

/// Compact spatial record for a live building.
#[derive(Clone, Copy, Debug)]
pub struct SpatialBuilding {
    pub entity: Entity,
    pub faction: Faction,
    pub kind: BuildingKind,
    pub pos: Vec2,
    pub radius: f32,
    pub half_extents: Vec2,
}

/// Reusable 2D spatial hash index rebuilt once per `FixedUpdate` tick in `SimSet::Spatial`.
/// Keeps bucket allocations warm across ticks so combat & collision lookups avoid `O(N^2)` scans
/// and per-frame `HashMap` allocations.
#[derive(Resource)]
pub struct SpatialIndex {
    cell_size: f32,
    drones: Vec<SpatialDrone>,
    buildings: Vec<SpatialBuilding>,
    drone_buckets: HashMap<(i32, i32), Vec<usize>>,
    building_buckets: HashMap<(i32, i32), Vec<usize>>,
}

impl Default for SpatialIndex {
    fn default() -> Self {
        Self::new(96.0)
    }
}

impl SpatialIndex {
    pub fn new(cell_size: f32) -> Self {
        Self {
            cell_size: cell_size.max(16.0),
            drones: Vec::with_capacity(256),
            buildings: Vec::with_capacity(128),
            drone_buckets: HashMap::with_capacity(256),
            building_buckets: HashMap::with_capacity(128),
        }
    }

    #[inline]
    fn cell_of(&self, pos: Vec2) -> (i32, i32) {
        (
            (pos.x / self.cell_size).floor() as i32,
            (pos.y / self.cell_size).floor() as i32,
        )
    }

    pub fn clear(&mut self) {
        self.drones.clear();
        self.buildings.clear();
        for bucket in self.drone_buckets.values_mut() {
            bucket.clear();
        }
        for bucket in self.building_buckets.values_mut() {
            bucket.clear();
        }
    }

    pub fn insert_drone(&mut self, rec: SpatialDrone) {
        let idx = self.drones.len();
        self.drones.push(rec);
        let cell = self.cell_of(rec.pos);
        self.drone_buckets.entry(cell).or_default().push(idx);
    }

    pub fn insert_building(&mut self, rec: SpatialBuilding) {
        let idx = self.buildings.len();
        self.buildings.push(rec);
        let min_c = self.cell_of(rec.pos - rec.half_extents);
        let max_c = self.cell_of(rec.pos + rec.half_extents);
        for cy in min_c.1..=max_c.1 {
            for cx in min_c.0..=max_c.0 {
                self.building_buckets.entry((cx, cy)).or_default().push(idx);
            }
        }
    }

    /// Invokes `f` for every drone in spatial cells overlapping the AABB `(center ± search_radius)`.
    pub fn for_each_drone_near(
        &self,
        center: Vec2,
        search_radius: f32,
        mut f: impl FnMut(&SpatialDrone),
    ) {
        let r = search_radius.max(0.0);
        let min_c = self.cell_of(center - Vec2::splat(r));
        let max_c = self.cell_of(center + Vec2::splat(r));
        for cy in min_c.1..=max_c.1 {
            for cx in min_c.0..=max_c.0 {
                if let Some(bucket) = self.drone_buckets.get(&(cx, cy)) {
                    for &idx in bucket {
                        f(&self.drones[idx]);
                    }
                }
            }
        }
    }

    /// Invokes `f` for every unique building in spatial cells overlapping `(center ± search_radius)`.
    pub fn for_each_building_near(
        &self,
        center: Vec2,
        search_radius: f32,
        mut f: impl FnMut(&SpatialBuilding),
    ) {
        let r = search_radius.max(0.0);
        let min_c = self.cell_of(center - Vec2::splat(r));
        let max_c = self.cell_of(center + Vec2::splat(r));
        let mut seen: Vec<usize> = Vec::new();
        for cy in min_c.1..=max_c.1 {
            for cx in min_c.0..=max_c.0 {
                if let Some(bucket) = self.building_buckets.get(&(cx, cy)) {
                    for &idx in bucket {
                        if !seen.contains(&idx) {
                            seen.push(idx);
                            f(&self.buildings[idx]);
                        }
                    }
                }
            }
        }
    }
}

pub struct SpatialPlugin;

impl Plugin for SpatialPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SpatialIndex>()
            .add_observer(on_match_reset_spatial)
            .add_systems(FixedUpdate, rebuild_spatial_index.in_set(SimSet::Spatial));
    }
}

fn on_match_reset_spatial(_trigger: On<MatchResetWorld>, mut index: ResMut<SpatialIndex>) {
    index.clear();
}

type SpatialDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static BodyRadius,
        &'static Health,
        Option<&'static HubState>,
        Option<&'static CombatUnit>,
        Option<&'static UnitKinematics>,
        (
            Option<&'static Power>,
            Option<&'static Fuel>,
            Option<&'static WorkerTask>,
            Has<RailSnapped>,
            Option<&'static BattleGroupMember>,
        ),
    ),
    Without<EmbarkedIn>,
>;

type SpatialBuildingQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static BodyRadius,
        Option<&'static BodyHalfExtents>,
        &'static Health,
    ),
    Without<Drone>,
>;

fn rebuild_spatial_index(
    cfg: Option<Res<GameConfig>>,
    perf: Option<Res<PerfCollector>>,
    mut index: ResMut<SpatialIndex>,
    drones_q: SpatialDroneQuery,
    bldgs_q: SpatialBuildingQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimSpatial));
    index.clear();
    for (
        entity,
        faction,
        drone,
        tf,
        br,
        health,
        hub,
        combat,
        kin_opt,
        (power, fuel, worker, is_rail_snapped, bg_member),
    ) in drones_q.iter()
    {
        if health.is_destroyed() {
            continue;
        }
        let is_hub_building = hub.is_some_and(|h| h.mode == HubMode::Building);
        let mass = cfg
            .as_deref()
            .map_or(1.5, |c| drone.kind.stats(c).mass.max(0.1));
        let disabled = cfg
            .as_deref()
            .is_some_and(|c| health.is_disabled(&c.health));
        let is_immovable = is_hub_building
            || is_rail_snapped
            || disabled
            || drone_is_offline(power, fuel)
            || worker.is_some_and(|w| matches!(w.state, WorkerBehavior::Parked(_)));
        index.insert_drone(SpatialDrone {
            entity,
            faction: *faction,
            pos: tf.translation.truncate(),
            radius: br.0,
            velocity: kin_opt.map_or(Vec2::ZERO, |k| k.velocity),
            mass,
            is_immovable,
            is_hub_building,
            is_trenched: combat.is_some_and(|c| c.trench.is_some()),
            is_aerial: drone.kind.is_aerial(),
            bg_group_id: bg_member.map(|m| m.group_id),
        });
    }
    for (entity, faction, bldg, tf, br, half_opt, health) in bldgs_q.iter() {
        if health.is_destroyed() {
            continue;
        }
        index.insert_building(SpatialBuilding {
            entity,
            faction: *faction,
            kind: bldg.kind,
            pos: tf.translation.truncate(),
            radius: br.0,
            half_extents: half_opt.map(|h| h.0).unwrap_or(Vec2::splat(br.0)),
        });
    }
}
