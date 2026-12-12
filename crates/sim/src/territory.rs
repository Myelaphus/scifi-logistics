use bevy::prelude::*;
use std::collections::{HashSet, VecDeque};

use crate::config::GameConfig;
use crate::core::{MatchResetWorld, SimSet};
use crate::map::clamp_to_map;
use crate::nav::NavGrid;
use crate::types::*;

pub const NUM_SECTORS: usize = 36;
pub const NUM_ENVELOP_NODES: usize = 21;

#[derive(Clone, Debug)]
pub struct SectorState {
    pub angle: f32,
    pub radius: f32,
    pub max_map_radius: f32,
    pub retreat_timer: f32,
    pub contested: bool,
}

#[derive(Clone, Debug)]
pub struct FrontNode {
    pub pos: Vec2,
    pub stalled: bool,
    pub contested: bool,
    pub retreat_timer: f32,
}

#[derive(Clone, Debug)]
pub struct FactionFrontline {
    pub hub_pos: Option<Vec2>,
    pub front_dir: Vec2,
    pub formation: PerimeterFormation,
    pub map_half_w: f32,
    pub map_half_h: f32,
    pub sectors: Vec<SectorState>,
    /// Deformable polyline control nodes used when `formation == PerimeterFormation::Envelop`.
    pub envelop_nodes: Vec<FrontNode>,
}

impl Default for FactionFrontline {
    fn default() -> Self {
        Self::new()
    }
}

impl FactionFrontline {
    pub fn new() -> Self {
        Self {
            hub_pos: None,
            front_dir: Vec2::X,
            formation: PerimeterFormation::Circle,
            map_half_w: 1755.0,
            map_half_h: 1155.0,
            sectors: Vec::new(),
            envelop_nodes: Vec::new(),
        }
    }

    pub fn init(&mut self, hub_pos: Vec2, faction: Faction, cfg: &GameConfig) {
        self.hub_pos = Some(hub_pos);
        self.front_dir = match faction {
            Faction::Blue => Vec2::X,
            Faction::Red => -Vec2::X,
        };
        self.sectors.clear();
        self.envelop_nodes.clear();
        let hw = cfg.map.width * 0.5 - 45.0;
        let hh = cfg.map.height * 0.5 - 45.0;
        self.map_half_w = hw;
        self.map_half_h = hh;
        for i in 0..NUM_SECTORS {
            let angle = (i as f32 / NUM_SECTORS as f32) * std::f32::consts::TAU;
            let dir = Vec2::from_angle(angle);
            let max_r = ray_box_distance(hub_pos, dir, hw, hh).max(60.0);
            self.sectors.push(SectorState {
                angle,
                radius: cfg.territory.hub_initial_radius.min(max_r),
                max_map_radius: max_r,
                retreat_timer: 0.0,
                contested: false,
            });
        }
    }

    /// Returns true if this sector terminates on (or at a corner of) the opposite map edge
    /// in `front_dir`. Frontline drones should hold those sectors when they reach the edge
    /// instead of dropping them as inactive rear/side walls.
    pub fn is_opposite_edge_sector(&self, idx: usize) -> bool {
        let Some(hub) = self.hub_pos else {
            return false;
        };
        let s = &self.sectors[idx];
        let dir = Vec2::from_angle(s.angle);
        if dir.dot(self.front_dir) <= 0.1 {
            return false;
        }
        let hit = hub + dir * s.max_map_radius;
        let corner_margin = 180.0;
        if self.front_dir.x.abs() >= self.front_dir.y.abs() {
            if self.front_dir.x >= 0.0 {
                hit.x >= self.map_half_w - corner_margin
            } else {
                hit.x <= -self.map_half_w + corner_margin
            }
        } else if self.front_dir.y >= 0.0 {
            hit.y >= self.map_half_h - corner_margin
        } else {
            hit.y <= -self.map_half_h + corner_margin
        }
    }

    /// Initializes (or resets) the deformable `Envelop` polyline as a shallow forward-bowed
    /// curve positioned at the frontline's current forward depth facing `front_dir`,
    /// sized proportionally to `armed_light_count` so the army isn't spread too thin on huge maps.
    pub fn init_envelop_from_current(&mut self, cfg: &GameConfig, armed_light_count: usize) {
        let Some(hub) = self.hub_pos else {
            return;
        };
        let fwd = if self.front_dir.length_squared() > 0.01 {
            self.front_dir.normalize()
        } else {
            Vec2::X
        };
        // Lateral axis (+90 deg CCW from fwd: +Y for Blue, -Y for Red)
        let lat = Vec2::new(-fwd.y, fwd.x);

        // Anchor the shallow curve's leading center at the current forward sector's radius
        let r_center = self
            .sectors
            .iter()
            .max_by(|a, b| {
                Vec2::from_angle(a.angle)
                    .dot(fwd)
                    .total_cmp(&Vec2::from_angle(b.angle).dot(fwd))
            })
            .map(|s| s.radius)
            .unwrap_or(cfg.territory.hub_initial_radius)
            .max(cfg.territory.hub_initial_radius);

        // Size lateral span to fit the active armed light army (keeps density healthy even on huge maps)
        let army_half_span =
            (armed_light_count.max(12) as f32 * cfg.territory.light_perimeter_spacing * 0.48)
                .max(cfg.territory.hub_initial_radius * 0.95);
        let half_span = army_half_span.min(r_center * 0.85).clamp(
            cfg.territory.hub_initial_radius * 0.95,
            cfg.map.height * 0.42,
        );
        let bow = half_span * cfg.territory.envelop_curve_bow.clamp(0.02, 0.6);

        self.envelop_nodes.clear();
        for i in 0..NUM_ENVELOP_NODES {
            let u = (i as f32 / (NUM_ENVELOP_NODES - 1) as f32) * 2.0 - 1.0; // -1..+1
            let forward_depth = (r_center - (u * u) * bow).max(80.0);
            let raw = hub + fwd * forward_depth + lat * (u * half_span);
            let pos = clamp_to_map(raw, cfg, 45.0);
            self.envelop_nodes.push(FrontNode {
                pos,
                stalled: false,
                contested: false,
                retreat_timer: 0.0,
            });
        }
    }

    /// Computes outward (enemy-facing) unit normals for every node in `envelop_nodes`.
    /// Because nodes are ordered from `-lat` to `+lat`, `right_perp(tangent)` points along
    /// `+fwd` on a flat front and naturally curls inward behind a stalled center on the wings.
    pub fn envelop_normals(&self) -> Vec<Vec2> {
        let n = self.envelop_nodes.len();
        let fallback = if self.front_dir.length_squared() > 0.01 {
            self.front_dir.normalize()
        } else {
            Vec2::X
        };
        if n < 2 {
            return vec![fallback; n];
        }
        let mut normals = Vec::with_capacity(n);
        for i in 0..n {
            let tang = if i == 0 {
                self.envelop_nodes[1].pos - self.envelop_nodes[0].pos
            } else if i + 1 == n {
                self.envelop_nodes[n - 1].pos - self.envelop_nodes[n - 2].pos
            } else {
                self.envelop_nodes[i + 1].pos - self.envelop_nodes[i - 1].pos
            };
            let norm = if tang.length_squared() > 0.001 {
                Vec2::new(tang.y, -tang.x).normalize()
            } else {
                fallback
            };
            normals.push(norm);
        }
        normals
    }

    /// Returns true if this sector belongs to the active `PerimeterFormation`
    /// (all sectors for `Circle`; the 180-degree enemy-facing half-circle for `Arc`).
    pub fn is_in_formation(&self, idx: usize) -> bool {
        match self.formation {
            PerimeterFormation::Circle => true,
            PerimeterFormation::Arc | PerimeterFormation::Envelop => {
                Vec2::from_angle(self.sectors[idx].angle).dot(self.front_dir) >= -0.01
            }
        }
    }

    pub fn is_valid_sector(&self, idx: usize) -> bool {
        if !self.is_in_formation(idx) {
            return false;
        }
        let s = &self.sectors[idx];
        s.radius < s.max_map_radius - 12.0 || self.is_opposite_edge_sector(idx)
    }

    pub fn sector_point(&self, idx: usize, offset: f32) -> Vec2 {
        let hub = self.hub_pos.unwrap_or(Vec2::ZERO);
        let s = &self.sectors[idx];
        let r = (s.radius + offset).clamp(45.0, s.max_map_radius);
        hub + Vec2::from_angle(s.angle) * r
    }
}

#[derive(Resource)]
pub struct TerritoryState {
    pub cols: usize,
    pub rows: usize,
    pub cell_size: f32,
    pub map_width: f32,
    pub map_height: f32,
    pub blue_exertion: Vec<f32>,
    pub red_exertion: Vec<f32>,
    pub owners: Vec<Option<Faction>>,
    pub pocket_decay: Vec<f32>,
    pub blue_border_segments: Vec<(Vec2, Vec2)>,
    pub red_border_segments: Vec<(Vec2, Vec2)>,
    pub blue_front: FactionFrontline,
    pub red_front: FactionFrontline,
    pub timer: f32,
}

impl TerritoryState {
    pub fn new(cfg: &GameConfig) -> Self {
        let cell = cfg.territory.cell_size;
        let cols = (cfg.map.width / cell).ceil() as usize;
        let rows = (cfg.map.height / cell).ceil() as usize;
        let total = cols * rows;
        let mut red_front = FactionFrontline::new();
        red_front.formation = PerimeterFormation::Arc;
        Self {
            cols,
            rows,
            cell_size: cell,
            map_width: cfg.map.width,
            map_height: cfg.map.height,
            blue_exertion: vec![0.0; total],
            red_exertion: vec![0.0; total],
            owners: vec![None; total],
            pocket_decay: vec![0.0; total],
            blue_border_segments: Vec::new(),
            red_border_segments: Vec::new(),
            blue_front: FactionFrontline::new(),
            red_front,
            timer: 999.0,
        }
    }

    pub fn rebuild(&mut self, cfg: &GameConfig) {
        *self = Self::new(cfg);
    }

    #[allow(dead_code)]
    pub fn owner_at(&self, pos: Vec2) -> Option<Faction> {
        let cx = (((pos.x + self.map_width * 0.5) / self.cell_size).floor() as isize)
            .clamp(0, self.cols as isize - 1) as usize;
        let cy = (((pos.y + self.map_height * 0.5) / self.cell_size).floor() as isize)
            .clamp(0, self.rows as isize - 1) as usize;
        self.owners[cy * self.cols + cx]
    }

    pub fn front(&self, faction: Faction) -> &FactionFrontline {
        match faction {
            Faction::Blue => &self.blue_front,
            Faction::Red => &self.red_front,
        }
    }

    pub fn front_mut(&mut self, faction: Faction) -> &mut FactionFrontline {
        match faction {
            Faction::Blue => &mut self.blue_front,
            Faction::Red => &mut self.red_front,
        }
    }

    /// Stamps initial unclaimed territory once when a Hub deploys into Building mode.
    /// Does not overwrite cells already owned by either faction, and is never re-stamped
    /// on subsequent ticks so enemy territory can only revert if recaptured by enemy units.
    pub fn claim_initial_hub_territory(&mut self, hub_pos: Vec2, faction: Faction, radius: f32) {
        let cols = self.cols;
        let rows = self.rows;
        let cell = self.cell_size;
        let hw = self.map_width * 0.5;
        let hh = self.map_height * 0.5;
        let min_cx = (((hub_pos.x - radius + hw) / cell).floor() as isize)
            .clamp(0, cols as isize - 1) as usize;
        let max_cx = (((hub_pos.x + radius + hw) / cell).ceil() as isize)
            .clamp(0, cols as isize - 1) as usize;
        let min_cy = (((hub_pos.y - radius + hh) / cell).floor() as isize)
            .clamp(0, rows as isize - 1) as usize;
        let max_cy = (((hub_pos.y + radius + hh) / cell).ceil() as isize)
            .clamp(0, rows as isize - 1) as usize;
        for cy in min_cy..=max_cy {
            let y0 = (cy as f32 * cell - hh).clamp(-hh, hh);
            let y1 = (y0 + cell).clamp(-hh, hh);
            let wy = (y0 + y1) * 0.5;
            for cx in min_cx..=max_cx {
                let x0 = (cx as f32 * cell - hw).clamp(-hw, hw);
                let x1 = (x0 + cell).clamp(-hw, hw);
                let wx = (x0 + x1) * 0.5;
                if Vec2::new(wx - hub_pos.x, wy - hub_pos.y).length() < radius {
                    let idx = cy * cols + cx;
                    if self.owners[idx].is_none() {
                        self.owners[idx] = Some(faction);
                    }
                }
            }
        }
    }

    /// Decays disconnected territory pockets that are cut off from their faction's Hub
    /// AND have no active friendly Light Combat drones defending them.
    /// Pockets bordered by enemy territory are absorbed by the encircling enemy; otherwise
    /// they revert to unclaimed. Connected or defended territory never decays.
    pub fn decay_isolated_pockets(&mut self, step_dt: f32, decay_time: f32) {
        let cols = self.cols;
        let rows = self.rows;
        let total = cols * rows;
        let hw = self.map_width * 0.5;
        let hh = self.map_height * 0.5;
        let cell = self.cell_size;

        for faction in [Faction::Blue, Faction::Red] {
            let mut connected = vec![false; total];
            let mut queue: VecDeque<(usize, usize)> = VecDeque::new();

            // Seed 1: faction's deployed Hub cell (if still owned by this faction)
            if let Some(hub_pos) = self.front(faction).hub_pos {
                let hcx = (((hub_pos.x + hw) / cell).floor() as isize).clamp(0, cols as isize - 1)
                    as usize;
                let hcy = (((hub_pos.y + hh) / cell).floor() as isize).clamp(0, rows as isize - 1)
                    as usize;
                let hidx = hcy * cols + hcx;
                if self.owners[hidx] == Some(faction) {
                    connected[hidx] = true;
                    queue.push_back((hcx, hcy));
                }
            }

            // Seed 2: any cell currently defended by active friendly Light Combat drone exertion
            let exertion = match faction {
                Faction::Blue => &self.blue_exertion,
                Faction::Red => &self.red_exertion,
            };
            for cy in 0..rows {
                for cx in 0..cols {
                    let idx = cy * cols + cx;
                    if !connected[idx] && self.owners[idx] == Some(faction) && exertion[idx] > 0.18
                    {
                        connected[idx] = true;
                        queue.push_back((cx, cy));
                    }
                }
            }

            // Flood-fill all cells connected to Hub or active defenders
            while let Some((cx, cy)) = queue.pop_front() {
                for (dx, dy) in [(-1isize, 0), (1, 0), (0, -1), (0, 1)] {
                    let nx = cx as isize + dx;
                    let ny = cy as isize + dy;
                    if nx < 0 || ny < 0 || nx >= cols as isize || ny >= rows as isize {
                        continue;
                    }
                    let (ux, uy) = (nx as usize, ny as usize);
                    let nidx = uy * cols + ux;
                    if !connected[nidx] && self.owners[nidx] == Some(faction) {
                        connected[nidx] = true;
                        queue.push_back((ux, uy));
                    }
                }
            }

            // Reset decay timer on all connected/defended cells
            for idx in 0..total {
                if self.owners[idx] == Some(faction) && connected[idx] {
                    self.pocket_decay[idx] = 0.0;
                }
            }

            // Group disconnected, undefended cells into components and decay them
            let mut visited = vec![false; total];
            for sy in 0..rows {
                for sx in 0..cols {
                    let sidx = sy * cols + sx;
                    if self.owners[sidx] != Some(faction) || connected[sidx] || visited[sidx] {
                        continue;
                    }
                    let mut comp: Vec<usize> = Vec::new();
                    let mut touches_enemy = false;
                    let mut cq: VecDeque<(usize, usize)> = VecDeque::new();
                    visited[sidx] = true;
                    cq.push_back((sx, sy));

                    while let Some((cx, cy)) = cq.pop_front() {
                        let cidx = cy * cols + cx;
                        comp.push(cidx);
                        for (dx, dy) in [(-1isize, 0), (1, 0), (0, -1), (0, 1)] {
                            let nx = cx as isize + dx;
                            let ny = cy as isize + dy;
                            if nx < 0 || ny < 0 || nx >= cols as isize || ny >= rows as isize {
                                continue;
                            }
                            let (ux, uy) = (nx as usize, ny as usize);
                            let nidx = uy * cols + ux;
                            if self.owners[nidx] == Some(faction.enemy()) {
                                touches_enemy = true;
                            } else if self.owners[nidx] == Some(faction)
                                && !connected[nidx]
                                && !visited[nidx]
                            {
                                visited[nidx] = true;
                                cq.push_back((ux, uy));
                            }
                        }
                    }

                    let collapse_to = if touches_enemy {
                        Some(faction.enemy())
                    } else {
                        None
                    };
                    for idx in comp {
                        self.pocket_decay[idx] += step_dt;
                        if self.pocket_decay[idx] >= decay_time {
                            self.owners[idx] = collapse_to;
                            self.pocket_decay[idx] = 0.0;
                        }
                    }
                }
            }
        }

        // Clean up decay timers on unclaimed cells and seal stray 1-cell unclaimed dimples
        // completely enclosed by a single faction (e.g. along map edges).
        let owners_snap = self.owners.clone();
        for cy in 0..rows {
            for cx in 0..cols {
                let idx = cy * cols + cx;
                if owners_snap[idx].is_some() {
                    continue;
                }
                self.pocket_decay[idx] = 0.0;
                let mut enclosing: Option<Faction> = None;
                let mut all_same = true;
                for (dx, dy) in [(-1isize, 0), (1, 0), (0, -1), (0, 1)] {
                    let nx = cx as isize + dx;
                    let ny = cy as isize + dy;
                    if nx < 0 || ny < 0 || nx >= cols as isize || ny >= rows as isize {
                        continue;
                    }
                    let n_owner = owners_snap[ny as usize * cols + nx as usize];
                    match (enclosing, n_owner) {
                        (_, None) => {
                            all_same = false;
                            break;
                        }
                        (None, Some(f)) => enclosing = Some(f),
                        (Some(prev), Some(f)) if prev != f => {
                            all_same = false;
                            break;
                        }
                        _ => {}
                    }
                }
                if all_same && let Some(f) = enclosing {
                    self.owners[idx] = Some(f);
                }
            }
        }
    }
}

pub struct TerritoryPlugin;

impl Plugin for TerritoryPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, init_territory_resource)
            .add_observer(on_match_reset_territory)
            .add_systems(
                FixedUpdate,
                (update_territory_and_frontline, assign_combat_positions)
                    .chain()
                    .in_set(SimSet::Environment),
            );
    }
}

fn init_territory_resource(mut commands: Commands, cfg: Res<GameConfig>) {
    commands.insert_resource(TerritoryState::new(&cfg));
}

fn on_match_reset_territory(
    _trigger: On<MatchResetWorld>,
    cfg: Res<GameConfig>,
    mut territory: ResMut<TerritoryState>,
) {
    territory.rebuild(&cfg);
}

fn ray_box_distance(origin: Vec2, dir: Vec2, half_w: f32, half_h: f32) -> f32 {
    let mut t_max = f32::MAX;
    if dir.x.abs() > 0.0001 {
        let tx = if dir.x > 0.0 {
            (half_w - origin.x) / dir.x
        } else {
            (-half_w - origin.x) / dir.x
        };
        if tx > 0.0 {
            t_max = t_max.min(tx);
        }
    }
    if dir.y.abs() > 0.0001 {
        let ty = if dir.y > 0.0 {
            (half_h - origin.y) / dir.y
        } else {
            (-half_h - origin.y) / dir.y
        };
        if ty > 0.0 {
            t_max = t_max.min(ty);
        }
    }
    t_max
}

fn update_territory_and_frontline(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    mut territory: ResMut<TerritoryState>,
    hubs_q: Query<(&Faction, &Transform, &HubState, &Health)>,
    combat_q: Query<(&Faction, &Drone, &Transform, &Health, &Power, &CombatUnit)>,
) {
    let dt_step = time.delta_secs();
    territory.timer += dt_step;
    if territory.timer < cfg.territory.update_interval {
        return;
    }
    let step_dt = territory.timer;
    territory.timer = 0.0;

    // 1. Initialize frontlines and one-time initial Hub territory when Hubs enter building mode
    let mut blue_hub: Option<Vec2> = None;
    let mut red_hub: Option<Vec2> = None;
    for (faction, tf, hstate, health) in hubs_q.iter() {
        if hstate.mode == HubMode::Building && !health.is_destroyed() {
            let pos = tf.translation.truncate();
            match faction {
                Faction::Blue => {
                    blue_hub = Some(pos);
                    if territory.blue_front.hub_pos.is_none() {
                        territory.blue_front.init(pos, Faction::Blue, &cfg);
                        territory.claim_initial_hub_territory(
                            pos,
                            Faction::Blue,
                            cfg.territory.hub_initial_radius,
                        );
                    }
                }
                Faction::Red => {
                    red_hub = Some(pos);
                    if territory.red_front.hub_pos.is_none() {
                        territory.red_front.init(pos, Faction::Red, &cfg);
                        territory.claim_initial_hub_territory(
                            pos,
                            Faction::Red,
                            cfg.territory.hub_initial_radius,
                        );
                    }
                }
            }
        }
    }

    // Collect effective Light Combat drone positions per faction (separating armed drones
    // that can actually fight/advance from out-of-ammo drones holding positions)
    let mut blue_lights: Vec<Vec2> = Vec::new();
    let mut red_lights: Vec<Vec2> = Vec::new();
    let mut blue_armed_lights: Vec<Vec2> = Vec::new();
    let mut red_armed_lights: Vec<Vec2> = Vec::new();
    let mut blue_armed_combat: Vec<Vec2> = Vec::new();
    let mut red_armed_combat: Vec<Vec2> = Vec::new();

    for (faction, drone, tf, health, power, combat) in combat_q.iter() {
        if health.is_disabled(&cfg.health) || health.is_destroyed() || power.is_offline() {
            continue;
        }
        let pos = tf.translation.truncate();
        let has_ammo = combat.ammo >= 1.0;
        if *faction == Faction::Blue {
            if has_ammo {
                blue_armed_combat.push(pos);
            }
            if drone.kind == DroneKind::LightCombat && combat.ready_to_deploy {
                blue_lights.push(pos);
                if has_ammo {
                    blue_armed_lights.push(pos);
                }
            }
        } else {
            if has_ammo {
                red_armed_combat.push(pos);
            }
            if drone.kind == DroneKind::LightCombat && combat.ready_to_deploy {
                red_lights.push(pos);
                if has_ammo {
                    red_armed_lights.push(pos);
                }
            }
        }
    }

    // 2. Recompute 2D territorial exertion grid from active Light Combat Drones only.
    //    Hub initial territory is claimed once on deploy; once captured, cells only revert
    //    if physically retaken by enemy combat units.
    territory.blue_exertion.fill(0.0);
    territory.red_exertion.fill(0.0);

    let cols = territory.cols;
    let rows = territory.rows;
    let cell = territory.cell_size;
    let hw = territory.map_width * 0.5;
    let hh = territory.map_height * 0.5;

    let stamp_circle = |grid: &mut Vec<f32>, center: Vec2, radius: f32, strength: f32| {
        let min_cx = (((center.x - radius + hw) / cell).floor() as isize)
            .clamp(0, cols as isize - 1) as usize;
        let max_cx = (((center.x + radius + hw) / cell).ceil() as isize).clamp(0, cols as isize - 1)
            as usize;
        let min_cy = (((center.y - radius + hh) / cell).floor() as isize)
            .clamp(0, rows as isize - 1) as usize;
        let max_cy = (((center.y + radius + hh) / cell).ceil() as isize).clamp(0, rows as isize - 1)
            as usize;
        for cy in min_cy..=max_cy {
            let wy = (cy as f32 + 0.5) * cell - hh;
            for cx in min_cx..=max_cx {
                let wx = (cx as f32 + 0.5) * cell - hw;
                let d = Vec2::new(wx - center.x, wy - center.y).length();
                if d < radius {
                    let falloff = (1.0 - d / radius).powf(0.65);
                    grid[cy * cols + cx] += strength * falloff;
                }
            }
        }
    };

    for &p in &blue_lights {
        stamp_circle(
            &mut territory.blue_exertion,
            p,
            cfg.territory.light_drone_exertion_radius,
            cfg.territory.light_drone_exertion,
        );
    }
    for &p in &red_lights {
        stamp_circle(
            &mut territory.red_exertion,
            p,
            cfg.territory.light_drone_exertion_radius,
            cfg.territory.light_drone_exertion,
        );
    }

    // Resolve cell ownership persistently: once claimed, territory never reverts to unclaimed
    // and only changes if captured by enemy exertion.
    for idx in 0..(cols * rows) {
        let b = territory.blue_exertion[idx];
        let r = territory.red_exertion[idx];
        if b > r + 0.08 && b > 0.18 {
            territory.owners[idx] = Some(Faction::Blue);
        } else if r > b + 0.08 && r > 0.18 {
            territory.owners[idx] = Some(Faction::Red);
        }
    }

    // Keep each faction's interior between Hub and active perimeter contiguous (fills any
    // unclaimed `None` cells behind advancing drones, without overriding enemy-owned cells).
    for faction in [Faction::Blue, Faction::Red] {
        let front = territory.front(faction).clone();
        let Some(hub) = front.hub_pos else {
            continue;
        };
        if front.sectors.is_empty() || front.formation == PerimeterFormation::Envelop {
            continue;
        }
        let sector_step = std::f32::consts::TAU / front.sectors.len() as f32;
        for cy in 0..rows {
            let wy = (cy as f32 + 0.5) * cell - hh;
            for cx in 0..cols {
                let idx = cy * cols + cx;
                if territory.owners[idx].is_some() {
                    continue;
                }
                let wx = (cx as f32 + 0.5) * cell - hw;
                let delta = Vec2::new(wx - hub.x, wy - hub.y);
                let dist = delta.length();
                let mut angle = delta.y.atan2(delta.x);
                if angle < 0.0 {
                    angle += std::f32::consts::TAU;
                }
                let f_idx = angle / sector_step;
                let s0 = (f_idx.floor() as usize) % front.sectors.len();
                let s1 = (s0 + 1) % front.sectors.len();
                let t = f_idx.fract();
                let interp_r = front.sectors[s0].radius * (1.0 - t) + front.sectors[s1].radius * t;
                let interp_max_r = front.sectors[s0].max_map_radius * (1.0 - t)
                    + front.sectors[s1].max_map_radius * t;
                // When a sector has reached the map wall (which is inset by 45 units from the outer
                // edge), extend the contiguous fill all the way to the map border so edge cells
                // never stay unclaimed as 1-cell dimples.
                let fill_r = if interp_r >= interp_max_r - 12.0 {
                    interp_r + 72.0
                } else {
                    interp_r
                };
                if dist <= fill_r {
                    territory.owners[idx] = Some(faction);
                }
            }
        }
    }

    // Decay disconnected, undefended pockets (e.g. tiny edge slivers left behind an enemy advance)
    territory.decay_isolated_pockets(step_dt, cfg.territory.pocket_decay_time);

    // 3. Evolve each faction's dynamic perimeter (surplus expansion, salients, lateral spread, coordinated retreat)
    let owners_snapshot = territory.owners.clone();
    let owner_lookup = |pos: Vec2| -> Option<Faction> {
        let cx = (((pos.x + hw) / cell).floor() as isize).clamp(0, cols as isize - 1) as usize;
        let cy = (((pos.y + hh) / cell).floor() as isize).clamp(0, rows as isize - 1) as usize;
        owners_snapshot[cy * cols + cx]
    };

    for (faction, my_armed_lights, enemy_combat, enemy_hub) in [
        (
            Faction::Blue,
            &blue_armed_lights,
            &red_armed_combat,
            red_hub,
        ),
        (
            Faction::Red,
            &red_armed_lights,
            &blue_armed_combat,
            blue_hub,
        ),
    ] {
        let front = territory.front_mut(faction);
        let Some(hub) = front.hub_pos else {
            continue;
        };
        if let Some(eh) = enemy_hub {
            let to_e = eh - hub;
            if to_e.length_squared() > 1.0 {
                front.front_dir = to_e.normalize();
            }
        }

        // Deformable Polyline evolution for `PerimeterFormation::Envelop`
        if front.formation == PerimeterFormation::Envelop {
            if front.envelop_nodes.len() < 2 {
                front.init_envelop_from_current(&cfg, my_armed_lights.len());
            }
            evolve_envelop_polyline(
                front,
                hub,
                faction,
                my_armed_lights,
                enemy_combat,
                &owner_lookup,
                step_dt,
                &cfg,
            );
            continue;
        }

        // Measure true Euclidean polyline length of the active perimeter arc and count ONLY
        // armed Light Combat drones actually occupying that perimeter (not distant reinforcements
        // or out-of-ammo drones).
        let (arc_sectors, arc_closed) = primary_valid_arc(front);
        let arc_pts: Vec<Vec2> = arc_sectors
            .iter()
            .map(|&s| front.sector_point(s, 0.0))
            .collect();
        let valid_perimeter_len = polyline_length(&arc_pts, arc_closed);
        let capacity = (valid_perimeter_len / cfg.territory.light_perimeter_spacing).max(4.0);
        let occupied_on_perimeter = my_armed_lights
            .iter()
            .filter(|&&p| dist_to_polyline(p, &arc_pts, arc_closed) <= 165.0)
            .count();
        let occupancy_ratio = occupied_on_perimeter as f32 / capacity;
        let surplus = occupied_on_perimeter as f32 - capacity;

        // First pass: evaluate pressure, contact, and retreat per sector
        let mut retreat_triggers: Vec<usize> = Vec::new();
        for (i, s) in front.sectors.iter_mut().enumerate().take(NUM_SECTORS) {
            if s.retreat_timer > 0.0 {
                s.retreat_timer = (s.retreat_timer - step_dt).max(0.0);
            }
            let dir = Vec2::from_angle(s.angle);
            let p = hub + dir * s.radius;
            let probe = clamp_to_map(p + dir * 130.0, &cfg, 20.0);

            let local_friends = my_armed_lights
                .iter()
                .filter(|fp| fp.distance(p) < 165.0)
                .count();
            let local_enemies = enemy_combat
                .iter()
                .filter(|ep| ep.distance(p) < 230.0)
                .count();
            let probe_enemy_terr = owner_lookup(probe) == Some(faction.enemy());
            s.contested = local_enemies > 0 || probe_enemy_terr;

            // Coordinated retreat if under overwhelming pressure with gaps (design.txt L140)
            if local_enemies >= 2
                && (local_enemies as f32)
                    >= (local_friends.max(1) as f32) * cfg.territory.retreat_pressure_ratio
                && s.retreat_timer <= 0.0
            {
                retreat_triggers.push(i);
            }
        }

        for idx in retreat_triggers {
            let min_r = cfg.territory.hub_initial_radius * 0.55;
            for offset in [-1isize, 0, 1] {
                let ni = (idx as isize + offset).rem_euclid(NUM_SECTORS as isize) as usize;
                if !front.is_valid_sector(ni) {
                    continue;
                }
                let s = &mut front.sectors[ni];
                s.radius = (s.radius - cfg.territory.retreat_distance).max(min_r);
                s.retreat_timer = cfg.territory.retreat_duration;
            }
        }

        // Second pass: advance surplus sectors, exploit enemy gaps (salients), and spread laterally
        for i in 0..NUM_SECTORS {
            let is_valid = front.is_valid_sector(i);
            let s = &mut front.sectors[i];
            if !is_valid || s.retreat_timer > 0.0 {
                continue;
            }
            let dir = Vec2::from_angle(s.angle);
            let p = hub + dir * s.radius;
            let local_friends = my_armed_lights
                .iter()
                .filter(|fp| fp.distance(p) < 175.0)
                .count();
            let local_enemies = enemy_combat
                .iter()
                .filter(|ep| ep.distance(p) < 220.0)
                .count();

            // Bias slightly toward enemy Hub so fronts naturally converge
            let toward_enemy_bonus = enemy_hub
                .map(|eh| {
                    let to_e = (eh - hub).normalize_or_zero();
                    dir.dot(to_e).clamp(0.0, 1.0) * 0.65 + 0.55
                })
                .unwrap_or(1.0);

            if local_enemies > 0 && local_friends <= local_enemies {
                // Halted at direct enemy contact -> surplus expands laterally in neighboring sectors!
                continue;
            }

            if surplus > 0.0 && local_friends >= 1 {
                let speed_scale = (surplus / 6.0).clamp(0.45, 2.2) * toward_enemy_bonus;
                // Salient bonus if pushing into enemy territory with no enemy defenders blocking
                let probe = clamp_to_map(p + dir * 110.0, &cfg, 20.0);
                let salient_mult =
                    if owner_lookup(probe) == Some(faction.enemy()) && local_enemies == 0 {
                        1.55
                    } else {
                        1.0
                    };
                s.radius = (s.radius
                    + cfg.territory.perimeter_expand_rate * speed_scale * salient_mult * step_dt)
                    .min(s.max_map_radius);
            } else if occupancy_ratio >= 0.70
                && local_friends >= 3
                && local_enemies == 0
                && s.contested
            {
                // Exploit an open gap in enemy territory only when the frontline is reasonably manned
                // and this sector has a real local armed concentration (not a depleted remnant).
                s.radius = (s.radius + cfg.territory.perimeter_expand_rate * 0.85 * step_dt)
                    .min(s.max_map_radius);
            }
        }

        // Gentle neighbor smoothing so frontline remains contiguous (design.txt L138),
        // without letting wall-clamped side/rear sectors drag the active front backward
        // or pulling opposite-edge sectors off the far map border.
        let old_radii: Vec<f32> = front.sectors.iter().map(|s| s.radius).collect();
        for i in 0..NUM_SECTORS {
            let max_r = front.sectors[i].max_map_radius;
            let r_i = old_radii[i];

            // Opposite-edge sectors hold their line at the far map edge unless forced to retreat.
            if front.is_opposite_edge_sector(i)
                && r_i >= max_r - 12.0
                && front.sectors[i].retreat_timer <= 0.0
            {
                front.sectors[i].radius = max_r;
                continue;
            }

            let prev_idx = (i + NUM_SECTORS - 1) % NUM_SECTORS;
            let next_idx = (i + 1) % NUM_SECTORS;
            let prev_inactive = !front.is_in_formation(prev_idx)
                || old_radii[prev_idx] >= front.sectors[prev_idx].max_map_radius - 12.0;
            let next_inactive = !front.is_in_formation(next_idx)
                || old_radii[next_idx] >= front.sectors[next_idx].max_map_radius - 12.0;

            // Side/rear wall-capped or out-of-formation neighbors must not drag active front sectors inward.
            let eff_prev = if prev_inactive && old_radii[prev_idx] < r_i {
                r_i
            } else {
                old_radii[prev_idx]
            };
            let eff_next = if next_inactive && old_radii[next_idx] < r_i {
                r_i
            } else {
                old_radii[next_idx]
            };

            let blended = r_i * 0.82 + (eff_prev + eff_next) * 0.09;
            // Keep side/rear sectors already at their wall pinned there (don't oscillate off the wall).
            let next_r = if front.sectors[i].retreat_timer <= 0.0 && r_i >= max_r - 12.0 {
                blended.max(r_i)
            } else {
                blended
            };
            front.sectors[i].radius = next_r.clamp(cfg.territory.hub_initial_radius * 0.5, max_r);
        }
    }

    // 4. Extract crisp visual border segments from the territory grid (design.txt L143)
    territory.blue_border_segments =
        extract_border_segments(&territory.owners, cols, rows, cell, hw, hh, Faction::Blue);
    territory.red_border_segments =
        extract_border_segments(&territory.owners, cols, rows, cell, hw, hh, Faction::Red);
}

fn extract_border_segments(
    owners: &[Option<Faction>],
    cols: usize,
    rows: usize,
    cell: f32,
    hw: f32,
    hh: f32,
    faction: Faction,
) -> Vec<(Vec2, Vec2)> {
    let mut segs = Vec::new();
    let owned = |cx: isize, cy: isize| -> bool {
        if cx < 0 || cy < 0 || cx >= cols as isize || cy >= rows as isize {
            return false;
        }
        owners[cy as usize * cols + cx as usize] == Some(faction)
    };

    for cy in 0..rows {
        let y0 = (cy as f32 * cell - hh).clamp(-hh, hh);
        let y1 = (y0 + cell).clamp(-hh, hh);
        if y1 <= y0 + 0.01 {
            continue;
        }
        for cx in 0..cols {
            if !owned(cx as isize, cy as isize) {
                continue;
            }
            let x0 = (cx as f32 * cell - hw).clamp(-hw, hw);
            let x1 = (x0 + cell).clamp(-hw, hw);
            if x1 <= x0 + 0.01 {
                continue;
            }
            // Only draw interior/active borders (skip outer map edges for clean frontline look)
            if cx > 0 && !owned(cx as isize - 1, cy as isize) {
                segs.push((Vec2::new(x0, y0), Vec2::new(x0, y1)));
            }
            if cx + 1 < cols && !owned(cx as isize + 1, cy as isize) {
                segs.push((Vec2::new(x1, y0), Vec2::new(x1, y1)));
            }
            if cy > 0 && !owned(cx as isize, cy as isize - 1) {
                segs.push((Vec2::new(x0, y0), Vec2::new(x1, y0)));
            }
            if cy + 1 < rows && !owned(cx as isize, cy as isize + 1) {
                segs.push((Vec2::new(x0, y1), Vec2::new(x1, y1)));
            }
        }
    }
    segs
}

/// Assigns target positions along the dynamic perimeter (Light), behind it (Heavy),
/// and rear firing sectors (Artillery), plus auto-trench occupation and initial ammo loading.
type TerritoryCombatQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static Health,
        &'static Power,
        &'static mut CombatUnit,
        Option<&'static CarriedBy>,
    ),
>;

fn assign_combat_positions(
    cfg: Res<GameConfig>,
    territory: Res<TerritoryState>,
    nav: Res<NavGrid>,
    hubs_q: Query<(&Faction, &Transform, &HubState, &Inventory), Without<CombatUnit>>,
    mut trenches_q: Query<
        (Entity, &Faction, &Building, &Transform, &mut TrenchState),
        Without<CombatUnit>,
    >,
    depots_q: Query<(&Faction, &Building, &Transform, &Inventory), Without<CombatUnit>>,
    mut combat_q: TerritoryCombatQuery,
) {
    // Prune dead/disabled occupants from trenches
    let mut active_combat_set: HashSet<Entity> = HashSet::new();
    for (e, _, _, _, h, _, _, carried) in combat_q.iter() {
        if !h.is_destroyed() && !h.is_disabled(&cfg.health) && carried.is_none() {
            active_combat_set.insert(e);
        }
    }
    for (_, _, _, _, mut tstate) in trenches_q.iter_mut() {
        tstate.occupants.retain(|e| active_combat_set.contains(e));
    }

    for faction in [Faction::Blue, Faction::Red] {
        let front = territory.front(faction);
        let enemy_hub_pos = territory.front(faction.enemy()).hub_pos;
        let Some(hub_pos) = front.hub_pos else {
            continue;
        };

        // Gather ammo depots, supply caches & hub for initial pre-deployment ammo loading (design.txt L95)
        let ammo_sources: Vec<(Vec2, ResourceKind)> = depots_q
            .iter()
            .filter(|(f, b, _, _)| {
                **f == faction
                    && matches!(b.kind, BuildingKind::AmmoDepot | BuildingKind::SupplyCache)
            })
            .flat_map(|(_, _, tf, inv)| {
                let p = tf.translation.truncate();
                ResourceKind::ACTIVE_AMMO_TYPES
                    .iter()
                    .filter(move |&&ak| inv.amount(ak) >= 1.0)
                    .map(move |&ak| (p, ak))
            })
            .chain(
                hubs_q
                    .iter()
                    .filter(|(f, _, hs, _)| **f == faction && hs.mode == HubMode::Building)
                    .flat_map(|(_, tf, _, inv)| {
                        let p = tf.translation.truncate();
                        ResourceKind::ACTIVE_AMMO_TYPES
                            .iter()
                            .filter(move |&&ak| inv.amount(ak) >= 1.0)
                            .map(move |&ak| (p, ak))
                    }),
            )
            .collect();

        // Also collect friendly AmmoDepot / SupplyCache positions as preferred staging anchors when ammo is empty
        let depot_positions: Vec<Vec2> = depots_q
            .iter()
            .filter(|(f, b, _, _)| {
                **f == faction
                    && matches!(b.kind, BuildingKind::AmmoDepot | BuildingKind::SupplyCache)
            })
            .map(|(_, _, tf, _)| tf.translation.truncate())
            .collect();

        // Collect deployed units by class, and un-armed waiting units separately so they get
        // distinct, non-overlapping staging slots instead of piling onto one point and spinning!
        let mut lights: Vec<(Entity, Vec2, Option<Entity>)> = Vec::new();
        let mut heavies: Vec<(Entity, Vec2)> = Vec::new();
        let mut artys: Vec<(Entity, Vec2)> = Vec::new();
        let mut waiting_ammo: Vec<(Entity, Vec2, ResourceKind, f32)> = Vec::new();

        for (e, f, d, tf, h, p, mut c, carried) in combat_q.iter_mut() {
            if *f != faction
                || h.is_disabled(&cfg.health)
                || h.is_destroyed()
                || p.is_offline()
                || carried.is_some()
            {
                continue;
            }
            let pos = tf.translation.truncate();
            // Pre-deployment ammo fetch (design.txt L95)
            if !c.ready_to_deploy {
                if c.ammo >= c.max_ammo * 0.5 {
                    c.ready_to_deploy = true;
                } else {
                    waiting_ammo.push((e, pos, c.ammo_kind, d.kind.stats(&cfg).body_radius));
                    continue;
                }
            }

            match d.kind {
                DroneKind::LightCombat => lights.push((e, pos, c.trench)),
                DroneKind::HeavyCombat => heavies.push((e, pos)),
                DroneKind::Artillery => artys.push((e, pos)),
                _ => {}
            }
        }

        // Assign each un-armed combat drone its own unique, non-overlapping ring slot around
        // its ammo source (inside service_radius) or around its staging anchor (when no ammo exists).
        if !waiting_ammo.is_empty() {
            waiting_ammo.sort_by_key(|(e, _, _, _)| e.index());
            let mut slot_index_by_anchor: std::collections::HashMap<(i32, i32), usize> =
                std::collections::HashMap::new();

            for (e, pos, ammo_kind, body_r) in waiting_ammo {
                let live_source = ammo_sources
                    .iter()
                    .filter(|(_, ak)| *ak == ammo_kind)
                    .min_by(|a, b| pos.distance(a.0).total_cmp(&pos.distance(b.0)))
                    .map(|(p, _)| *p);

                let (anchor, has_ammo) = if let Some(sp) = live_source {
                    (sp, true)
                } else if let Some(&dp) = depot_positions
                    .iter()
                    .min_by(|a, b| pos.distance(**a).total_cmp(&pos.distance(**b)))
                {
                    (dp, false)
                } else {
                    (hub_pos, false)
                };

                let key = (
                    (anchor.x / 20.0).round() as i32,
                    (anchor.y / 20.0).round() as i32,
                );
                let idx = *slot_index_by_anchor.entry(key).or_insert(0);
                *slot_index_by_anchor.get_mut(&key).unwrap() += 1;

                // Concentric rings around the anchor:
                // - When ammo is present: ring 0 sits at r=72 (inside service_radius=95, outside building)
                // - When no ammo exists: calm spaced staging rings starting at r=110 with wide spacing
                let base_r = if has_ammo { 72.0 } else { 112.0 };
                let ring_step = 38.0;
                let (ring, pos_in_ring, ring_cap) = concentric_ring_slot(idx, 10, 6);
                let r = base_r + ring as f32 * ring_step;
                let angle = (pos_in_ring as f32 / ring_cap as f32) * std::f32::consts::TAU
                    + ring as f32 * 0.35;
                let raw_slot =
                    clamp_to_map(anchor + Vec2::from_angle(angle) * r, &cfg, body_r + 12.0);
                let slot = nav.nearest_clear_point(raw_slot, body_r, Some(pos));

                if let Ok((_, _, _, _, _, _, mut c, _)) = combat_q.get_mut(e) {
                    // Once settled near our unique staging slot, clear move_target so we idle calmly!
                    if pos.distance(slot) <= 14.0 {
                        c.move_target = None;
                    } else {
                        c.move_target = Some(slot);
                    }
                }
            }
        }

        // Extract active perimeter geometry:
        // - For `Envelop`: deformable polyline + outward curve normals
        // - For `Circle` / `Arc`: primary contiguous non-map-edge sector arc
        let use_envelop =
            front.formation == PerimeterFormation::Envelop && front.envelop_nodes.len() >= 2;
        let (valid_sectors, is_closed_ring) = if use_envelop {
            (Vec::new(), false)
        } else {
            primary_valid_arc(front)
        };
        if !use_envelop && valid_sectors.is_empty() {
            continue;
        }

        let envelop_pts: Vec<Vec2> = if use_envelop {
            front.envelop_nodes.iter().map(|n| n.pos).collect()
        } else {
            Vec::new()
        };
        let envelop_normals: Vec<Vec2> = if use_envelop {
            front.envelop_normals()
        } else {
            Vec::new()
        };

        // Active "front" sectors: contested sectors, or sectors facing enemy Hub
        let front_dir = enemy_hub_pos
            .map(|eh| (eh - hub_pos).normalize_or_zero())
            .unwrap_or_else(|| {
                if faction == Faction::Blue {
                    Vec2::X
                } else {
                    -Vec2::X
                }
            });

        let mut front_sectors: Vec<usize> = valid_sectors
            .iter()
            .copied()
            .filter(|&i| {
                let s = &front.sectors[i];
                s.contested || Vec2::from_angle(s.angle).dot(front_dir) > 0.15
            })
            .collect();
        if front_sectors.is_empty() {
            front_sectors = valid_sectors.clone();
        }

        // 1. Light Combat Drone slot assignment (evenly spaced by true arc length along primary perimeter)
        if !lights.is_empty() {
            let n = lights.len();
            let light_r = cfg.drones.light_combat.body_radius;
            let raw_slots = if use_envelop {
                sample_polyline_with_normals(&envelop_pts, &envelop_normals, n, 0.0)
            } else {
                sample_arc_length_slots(front, &valid_sectors, is_closed_ring, n)
            };
            let mut slots: Vec<Vec2> = Vec::with_capacity(n);
            for raw_pt in raw_slots {
                let outward = raw_pt + (raw_pt - hub_pos).normalize_or_zero() * 40.0;
                let clear_pt = nav.nearest_clear_point(
                    clamp_to_map(raw_pt, &cfg, 24.0),
                    light_r,
                    Some(outward),
                );
                slots.push(clamp_to_map(clear_pt, &cfg, 24.0));
            }

            // Greedy nearest-slot assignment (deterministic by entity order -> minimal crossing)
            lights.sort_by_key(|(e, _, _)| e.index());
            let mut used_slots = vec![false; slots.len()];

            // Snapshot friendly trenches near perimeter
            let trench_list: Vec<(Entity, Vec2, usize)> = trenches_q
                .iter()
                .filter(|(_, f, b, _, _)| **f == faction && b.kind == BuildingKind::Trench)
                .map(|(e, _, _, tf, ts)| (e, tf.translation.truncate(), ts.occupants.len()))
                .collect();
            let mut trench_counts: std::collections::HashMap<Entity, usize> =
                trench_list.iter().map(|&(e, _, c)| (e, c)).collect();
            let max_occ = cfg.buildings.trench.max_occupancy.max(1);

            for (e, pos, cur_trench) in lights {
                // Find closest unused perimeter slot
                let mut best_slot = 0usize;
                let mut best_dist = f32::MAX;
                for (si, &sp) in slots.iter().enumerate() {
                    if !used_slots[si] {
                        let d = pos.distance(sp);
                        if d < best_dist {
                            best_dist = d;
                            best_slot = si;
                        }
                    }
                }
                used_slots[best_slot] = true;
                let slot_pos = slots[best_slot];

                // Check if already in a trench near this slot, or if an open trench is nearby (design.txt L120)
                let mut chosen_trench: Option<(Entity, Vec2)> = None;
                if let Some(te) = cur_trench
                    && let Some(&(_, tpos, _)) = trench_list.iter().find(|&&(e2, _, _)| e2 == te)
                    && tpos.distance(slot_pos) <= cfg.territory.trench_search_radius
                {
                    chosen_trench = Some((te, tpos));
                }
                if chosen_trench.is_none()
                    && let Some(&(te, tpos, _)) = trench_list
                        .iter()
                        .filter(|&&(te, tpos, _)| {
                            tpos.distance(slot_pos) <= cfg.territory.trench_search_radius
                                && trench_counts.get(&te).copied().unwrap_or(0) < max_occ
                        })
                        .min_by(|a, b| a.1.distance(slot_pos).total_cmp(&b.1.distance(slot_pos)))
                {
                    *trench_counts.entry(te).or_insert(0) += 1;
                    chosen_trench = Some((te, tpos));
                }

                // Update trench occupancy component if changed
                if cur_trench != chosen_trench.map(|x| x.0) {
                    if let Some(old_te) = cur_trench
                        && let Ok((_, _, _, _, mut ts)) = trenches_q.get_mut(old_te)
                    {
                        ts.occupants.retain(|&u| u != e);
                    }
                    if let Some((new_te, _)) = chosen_trench
                        && let Ok((_, _, _, _, mut ts)) = trenches_q.get_mut(new_te)
                        && !ts.occupants.contains(&e)
                    {
                        ts.occupants.push(e);
                    }
                }

                if let Ok((_, _, _, _, _, _, mut c, _)) = combat_q.get_mut(e) {
                    if let Some((te, tpos)) = chosen_trench {
                        c.trench = Some(te);
                        c.move_target = Some(tpos);
                    } else {
                        c.trench = None;
                        c.move_target = Some(slot_pos);
                    }
                }
            }
        }

        // 2. Heavy Combat Drone positioning: evenly spaced along a continuous arc behind
        //    the Light Combat perimeter (offset along local inward normal in Envelop mode).
        let front_is_closed = is_closed_ring && front_sectors.len() == valid_sectors.len();
        if !heavies.is_empty() {
            heavies.sort_by_key(|(e, _)| e.index());
            let n = heavies.len();
            let heavy_r = cfg.drones.heavy_combat.body_radius;
            let raw_slots = if use_envelop {
                sample_polyline_with_normals(
                    &envelop_pts,
                    &envelop_normals,
                    n,
                    -cfg.territory.heavy_offset_behind,
                )
            } else {
                sample_arc_length_slots_with_offset(
                    front,
                    &front_sectors,
                    front_is_closed,
                    n,
                    -cfg.territory.heavy_offset_behind,
                )
            };
            let slots: Vec<Vec2> = raw_slots
                .into_iter()
                .map(|raw| {
                    let clamped = clamp_to_map(raw, &cfg, 30.0);
                    let inward = clamped - (clamped - hub_pos).normalize_or_zero() * 32.0;
                    clamp_to_map(
                        nav.nearest_clear_point(clamped, heavy_r, Some(inward)),
                        &cfg,
                        30.0,
                    )
                })
                .collect();

            let mut used_slots = vec![false; slots.len()];
            for (e, pos) in heavies {
                let mut best_slot = 0usize;
                let mut best_dist = f32::MAX;
                for (si, &sp) in slots.iter().enumerate() {
                    if !used_slots[si] {
                        let d = pos.distance(sp);
                        if d < best_dist {
                            best_dist = d;
                            best_slot = si;
                        }
                    }
                }
                used_slots[best_slot] = true;
                if let Ok((_, _, _, _, _, _, mut c, _)) = combat_q.get_mut(e) {
                    c.move_target = Some(slots[best_slot]);
                }
            }
        }

        // 3. Artillery positioning: evenly spaced behind Heavy drones with matching continuous
        //    aim targets just beyond the perimeter (design.txt L122)
        if !artys.is_empty() {
            artys.sort_by_key(|(e, _)| e.index());
            let n = artys.len();
            let arty_r = cfg.drones.artillery.body_radius;
            let arty_range = cfg.weapons.heavy_cannon.range;
            let desired_behind = cfg.territory.artillery_offset_behind.min(arty_range * 0.58);
            let target_beyond = (arty_range - desired_behind) * 0.55;

            let raw_positions = if use_envelop {
                sample_polyline_with_normals(&envelop_pts, &envelop_normals, n, -desired_behind)
            } else {
                sample_arc_length_slots_with_offset(
                    front,
                    &front_sectors,
                    front_is_closed,
                    n,
                    -desired_behind,
                )
            };
            let raw_aims = if use_envelop {
                sample_polyline_with_normals(&envelop_pts, &envelop_normals, n, target_beyond)
            } else {
                sample_arc_length_slots_with_offset(
                    front,
                    &front_sectors,
                    front_is_closed,
                    n,
                    target_beyond,
                )
            };
            let slots: Vec<(Vec2, Vec2)> = raw_positions
                .into_iter()
                .zip(raw_aims)
                .map(|(raw_p, raw_aim)| {
                    let clamped_p = clamp_to_map(raw_p, &cfg, 34.0);
                    let inward = clamped_p - (clamped_p - hub_pos).normalize_or_zero() * 32.0;
                    let pos_pt = clamp_to_map(
                        nav.nearest_clear_point(clamped_p, arty_r, Some(inward)),
                        &cfg,
                        34.0,
                    );
                    let aim_pt = clamp_to_map(raw_aim, &cfg, 24.0);
                    (pos_pt, aim_pt)
                })
                .collect();

            let mut used_slots = vec![false; slots.len()];
            for (e, pos) in artys {
                let mut best_slot = 0usize;
                let mut best_dist = f32::MAX;
                for (si, &(sp, _)) in slots.iter().enumerate() {
                    if !used_slots[si] {
                        let d = pos.distance(sp);
                        if d < best_dist {
                            best_dist = d;
                            best_slot = si;
                        }
                    }
                }
                used_slots[best_slot] = true;
                let (pos_pt, sector_aim) = slots[best_slot];
                if let Ok((_, _, _, _, _, _, mut c, _)) = combat_q.get_mut(e) {
                    c.move_target = Some(pos_pt);
                    c.artillery_sector_target = Some(sector_aim);
                }
            }
        }
    }
}

/// Maps linear slot index `idx` into `(ring_index, slot_in_ring, slots_in_that_ring)`.
fn concentric_ring_slot(
    mut idx: usize,
    first_ring_cap: usize,
    ring_growth: usize,
) -> (usize, usize, usize) {
    let mut ring = 0usize;
    let mut cap = first_ring_cap.max(4);
    while idx >= cap {
        idx -= cap;
        ring += 1;
        cap += ring_growth;
    }
    (ring, idx, cap)
}

/// Returns the primary contiguous run of valid (non-map-edge) sectors and whether it
/// forms a full 360-degree closed ring. Eliminates isolated rear-corner slivers.
pub fn primary_valid_arc(front: &FactionFrontline) -> (Vec<usize>, bool) {
    let n = front.sectors.len();
    if n == 0 {
        return (Vec::new(), false);
    }
    let valid: Vec<bool> = (0..n).map(|i| front.is_valid_sector(i)).collect();
    if valid.iter().all(|&v| v) {
        return ((0..n).collect(), true);
    }
    if valid.iter().all(|&v| !v) {
        return (Vec::new(), false);
    }

    // Start scanning right after an invalid sector so wrapped runs stay contiguous
    let first_invalid = valid.iter().position(|&v| !v).unwrap();
    let mut best_run: Vec<usize> = Vec::new();
    let mut best_arc_len = -1.0_f32;
    let mut cur_run: Vec<usize> = Vec::new();
    let mut cur_arc_len = 0.0_f32;

    for offset in 1..=n {
        let idx = (first_invalid + offset) % n;
        if valid[idx] {
            cur_run.push(idx);
            cur_arc_len += front.sectors[idx].radius;
        } else if !cur_run.is_empty() {
            if cur_arc_len > best_arc_len {
                best_arc_len = cur_arc_len;
                best_run = std::mem::take(&mut cur_run);
            } else {
                cur_run.clear();
            }
            cur_arc_len = 0.0;
        }
    }
    if !cur_run.is_empty() && cur_arc_len > best_arc_len {
        best_run = cur_run;
    }

    (best_run, false)
}

/// Evolves the deformable `Envelop` polyline:
/// - Nodes contacting enemy resistance stall in place (or retreat if overwhelmed).
/// - Unobstructed trailing/flanking nodes continue advancing forward until they match
///   or pass the stalled front, then curl inward into enemy territory around the flanks.
#[allow(clippy::too_many_arguments)]
fn evolve_envelop_polyline(
    front: &mut FactionFrontline,
    hub: Vec2,
    faction: Faction,
    my_armed_lights: &[Vec2],
    enemy_combat: &[Vec2],
    owner_lookup: &impl Fn(Vec2) -> Option<Faction>,
    step_dt: f32,
    cfg: &GameConfig,
) {
    let n_nodes = front.envelop_nodes.len();
    if n_nodes < 2 {
        return;
    }

    let fwd = if front.front_dir.length_squared() > 0.01 {
        front.front_dir.normalize()
    } else {
        Vec2::X
    };
    let lat = Vec2::new(-fwd.y, fwd.x);
    let normals = front.envelop_normals();

    let pts: Vec<Vec2> = front.envelop_nodes.iter().map(|n| n.pos).collect();
    let arc_len = polyline_length(&pts, false);
    let capacity = (arc_len / cfg.territory.light_perimeter_spacing).max(4.0);
    let occupied_on_perimeter = my_armed_lights
        .iter()
        .filter(|&&p| dist_to_polyline(p, &pts, false) <= 165.0)
        .count();
    let occupancy_ratio = occupied_on_perimeter as f32 / capacity;
    let surplus = occupied_on_perimeter as f32 - capacity;

    let at_opposite_edge = |p: Vec2| -> bool {
        if fwd.x.abs() >= fwd.y.abs() {
            if fwd.x >= 0.0 {
                p.x >= front.map_half_w - 8.0
            } else {
                p.x <= -front.map_half_w + 8.0
            }
        } else if fwd.y >= 0.0 {
            p.y >= front.map_half_h - 8.0
        } else {
            p.y <= -front.map_half_h + 8.0
        }
    };

    // Pass 1: evaluate enemy contact, stalling, and coordinated retreat per node
    let mut retreat_triggers: Vec<usize> = Vec::new();
    for i in 0..n_nodes {
        let node = &mut front.envelop_nodes[i];
        if node.retreat_timer > 0.0 {
            node.retreat_timer = (node.retreat_timer - step_dt).max(0.0);
        }
        let p = node.pos;
        let probe = clamp_to_map(p + normals[i] * 145.0, cfg, 20.0);
        let probe_fwd = clamp_to_map(p + fwd * 145.0, cfg, 20.0);
        let local_friends = my_armed_lights
            .iter()
            .filter(|fp| fp.distance(p) < 220.0)
            .count();
        let local_enemies = enemy_combat
            .iter()
            .filter(|ep| ep.distance(p) < 300.0)
            .count();
        let probe_enemy_terr = owner_lookup(probe) == Some(faction.enemy())
            || owner_lookup(probe_fwd) == Some(faction.enemy());

        node.contested = local_enemies > 0 || probe_enemy_terr;
        // Stall at enemy contact unless locally outnumbering defenders decisively (~1.6x)
        node.stalled = local_enemies > 0 && (local_friends as f32) < (local_enemies as f32) * 1.6;

        if local_enemies >= 2
            && (local_enemies as f32)
                >= (local_friends.max(1) as f32) * cfg.territory.retreat_pressure_ratio
            && node.retreat_timer <= 0.0
        {
            retreat_triggers.push(i);
        }
    }

    for idx in retreat_triggers {
        for offset in [-1isize, 0, 1] {
            let ni = idx as isize + offset;
            if ni < 0 || ni >= n_nodes as isize {
                continue;
            }
            let ni = ni as usize;
            let back_dir = (-normals[ni] * 0.65
                + (hub - front.envelop_nodes[ni].pos).normalize_or_zero() * 0.35)
                .normalize_or_zero();
            let next_pos = clamp_to_map(
                front.envelop_nodes[ni].pos + back_dir * cfg.territory.retreat_distance,
                cfg,
                45.0,
            );
            front.envelop_nodes[ni].pos = next_pos;
            front.envelop_nodes[ni].retreat_timer = cfg.territory.retreat_duration;
        }
    }

    // Pass 2: advance unobstructed nodes (including trailing-edge envelopment & inward curl!)
    // Anchor envelopment around stalled nodes if any exist, or contested nodes if the center has
    // made contact with enemy territory while the flanks are still in open space.
    let mut stalled_count = 0usize;
    let mut stalled_sum = Vec2::ZERO;
    let mut stalled_max_fwd = f32::NEG_INFINITY;
    let mut contested_count = 0usize;
    let mut contested_sum = Vec2::ZERO;
    let mut contested_max_fwd = f32::NEG_INFINITY;
    for node in &front.envelop_nodes {
        let nf = (node.pos - hub).dot(fwd);
        if node.stalled {
            stalled_count += 1;
            stalled_sum += node.pos;
            stalled_max_fwd = stalled_max_fwd.max(nf);
        }
        if node.contested {
            contested_count += 1;
            contested_sum += node.pos;
            contested_max_fwd = contested_max_fwd.max(nf);
        }
    }
    let any_stalled = stalled_count > 0;
    let any_contact = any_stalled || contested_count > 0;
    let (anchor_centroid, anchor_max_fwd) = if any_stalled {
        (stalled_sum / stalled_count as f32, stalled_max_fwd)
    } else if contested_count > 0 {
        (contested_sum / contested_count as f32, contested_max_fwd)
    } else {
        (hub + fwd * 400.0, 400.0)
    };

    let avg_spacing = if occupied_on_perimeter > 0 {
        arc_len / occupied_on_perimeter as f32
    } else {
        f32::MAX
    };
    let can_stretch_envelop = occupied_on_perimeter > 0
        && avg_spacing
            <= cfg.territory.light_perimeter_spacing
                * cfg.territory.envelop_max_stretch_mult.max(1.0);

    let snap_pos: Vec<Vec2> = front.envelop_nodes.iter().map(|n| n.pos).collect();
    let w_norm = cfg.territory.envelop_normal_weight.clamp(0.0, 0.9);

    for i in 0..n_nodes {
        if front.envelop_nodes[i].stalled || front.envelop_nodes[i].retreat_timer > 0.0 {
            continue;
        }
        let p = snap_pos[i];
        if at_opposite_edge(p) {
            continue;
        }

        let local_friends = my_armed_lights
            .iter()
            .filter(|fp| fp.distance(p) < 220.0)
            .count();
        let local_enemies = enemy_combat
            .iter()
            .filter(|ep| ep.distance(p) < 300.0)
            .count();
        if local_friends == 0
            || (local_enemies > 0 && (local_friends as f32) < (local_enemies as f32) * 1.6)
        {
            continue;
        }

        let n = normals[i];
        let is_uncontested_flank = !front.envelop_nodes[i].contested && local_enemies == 0;
        let envelop_active = any_stalled || (any_contact && is_uncontested_flank);

        let mut move_dir = if envelop_active {
            let node_fwd = (p - hub).dot(fwd);
            if node_fwd < anchor_max_fwd - 30.0 {
                // Trailing wing behind stalled/contact center: push briskly forward to catch up
                (fwd * 0.85 + n * 0.15).normalize_or_zero()
            } else {
                // Level with or past stalled enemy front: curl inward into enemy territory!
                let behind_target = anchor_centroid + fwd * 260.0;
                let to_behind = (behind_target - p).normalize_or_zero();
                (fwd * (1.0 - w_norm) + n * (w_norm * 0.70) + to_behind * (w_norm * 0.30))
                    .normalize_or_zero()
            }
        } else {
            let w_open = w_norm * 0.35;
            (fwd * (1.0 - w_open) + n * w_open).normalize_or_zero()
        };

        // Gentle lateral widening on outer tips when surplus drones are available
        if surplus > 0.0 && !any_contact {
            if i == 0 {
                move_dir = (move_dir - lat * 0.22).normalize_or_zero();
            } else if i + 1 == n_nodes {
                move_dir = (move_dir + lat * 0.22).normalize_or_zero();
            }
        }

        if move_dir.length_squared() < 0.001 {
            continue;
        }

        // Anti-self-intersection / pincer-closure guard: stop if approaching the opposing wing
        let closes_pincer = snap_pos.iter().enumerate().any(|(j, &other)| {
            i.abs_diff(j) >= 5 && p.distance(other) < 130.0 && (other - p).dot(move_dir) > 0.0
        });
        if closes_pincer {
            continue;
        }

        let probe = clamp_to_map(p + move_dir * 120.0, cfg, 20.0);
        let salient_mult = if owner_lookup(probe) == Some(faction.enemy()) && local_enemies == 0 {
            1.45
        } else {
            1.0
        };

        let advance_dist = if surplus > 0.0 {
            let speed_scale = (surplus / 6.0).clamp(0.65, 2.2);
            cfg.territory.perimeter_expand_rate * speed_scale * salient_mult * step_dt
        } else if envelop_active && can_stretch_envelop {
            // Trailing-edge envelopment: unobstructed wings keep advancing & curling inward
            // until they themselves encounter enemy defenders and stall!
            cfg.territory.perimeter_expand_rate * 1.15 * salient_mult * step_dt
        } else if !any_stalled
            && occupancy_ratio >= 0.70
            && local_friends >= 3
            && local_enemies == 0
            && front.envelop_nodes[i].contested
        {
            cfg.territory.perimeter_expand_rate * 0.85 * step_dt
        } else {
            0.0
        };

        if advance_dist > 0.0 {
            front.envelop_nodes[i].pos = clamp_to_map(p + move_dir * advance_dist, cfg, 45.0);
        }
    }

    // Pass 3: tangential regularization + micro-smoothing on non-stalled interior nodes
    // Keeps spacing even as wings curve around an enemy without flattening the pincers!
    let old_pos: Vec<Vec2> = front.envelop_nodes.iter().map(|n| n.pos).collect();
    for i in 1..(n_nodes - 1) {
        if front.envelop_nodes[i].stalled
            || front.envelop_nodes[i].retreat_timer > 0.0
            || at_opposite_edge(old_pos[i])
        {
            continue;
        }
        let mid = (old_pos[i - 1] + old_pos[i + 1]) * 0.5;
        let to_mid = mid - old_pos[i];
        let tang = (old_pos[i + 1] - old_pos[i - 1]).normalize_or_zero();
        let tang_comp = tang * to_mid.dot(tang);
        let norm_comp = to_mid - tang_comp;
        let adjusted = old_pos[i] + tang_comp * 0.35 + norm_comp * 0.05;
        front.envelop_nodes[i].pos = clamp_to_map(adjusted, cfg, 45.0);
    }
}

/// Samples `count` evenly spaced points along an open polyline `pts`, shifted along
/// each interpolated outward normal by `normal_offset` (negative = behind the line,
/// positive = ahead of the line).
pub fn sample_polyline_with_normals(
    pts: &[Vec2],
    normals: &[Vec2],
    count: usize,
    normal_offset: f32,
) -> Vec<Vec2> {
    if count == 0 || pts.is_empty() {
        return Vec::new();
    }
    if pts.len() == 1 {
        let n = normals.first().copied().unwrap_or(Vec2::X);
        return vec![pts[0] + n * normal_offset; count];
    }

    let seg_count = pts.len() - 1;
    let mut seg_lens: Vec<f32> = Vec::with_capacity(seg_count);
    let mut total_len = 0.0_f32;
    for i in 0..seg_count {
        let len = pts[i].distance(pts[i + 1]);
        seg_lens.push(len);
        total_len += len;
    }
    if total_len <= 0.001 {
        let n = normals.first().copied().unwrap_or(Vec2::X);
        return vec![pts[0] + n * normal_offset; count];
    }

    let mut out = Vec::with_capacity(count);
    for k in 0..count {
        let target_d = ((k as f32 + 0.5) / count as f32) * total_len;
        let mut accum = 0.0_f32;
        let mut placed =
            *pts.last().unwrap() + normals.last().copied().unwrap_or(Vec2::X) * normal_offset;
        for i in 0..seg_count {
            let len = seg_lens[i];
            if accum + len >= target_d || i + 1 == seg_count {
                let local_t = if len > 0.001 {
                    ((target_d - accum) / len).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let p = pts[i].lerp(pts[i + 1], local_t);
                let n0 = normals.get(i).copied().unwrap_or(Vec2::X);
                let n1 = normals.get(i + 1).copied().unwrap_or(n0);
                let n = n0.lerp(n1, local_t).normalize_or_zero();
                placed = p + n * normal_offset;
                break;
            }
            accum += len;
        }
        out.push(placed);
    }
    out
}

/// Returns the total Euclidean length of a polyline (open or closed).
fn polyline_length(pts: &[Vec2], is_closed: bool) -> f32 {
    if pts.len() < 2 {
        return 0.0;
    }
    let seg_count = if is_closed { pts.len() } else { pts.len() - 1 };
    let mut total = 0.0_f32;
    for i in 0..seg_count {
        total += pts[i].distance(pts[(i + 1) % pts.len()]);
    }
    total
}

/// Minimum distance from `p` to any segment of a polyline (open or closed).
fn dist_to_polyline(p: Vec2, pts: &[Vec2], is_closed: bool) -> f32 {
    if pts.is_empty() {
        return f32::MAX;
    }
    if pts.len() == 1 {
        return p.distance(pts[0]);
    }
    let seg_count = if is_closed { pts.len() } else { pts.len() - 1 };
    let mut best_sq = f32::MAX;
    for i in 0..seg_count {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        let ab = b - a;
        let len_sq = ab.length_squared();
        let closest = if len_sq > 0.0001 {
            a + ab * ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0)
        } else {
            a
        };
        best_sq = best_sq.min(p.distance_squared(closest));
    }
    best_sq.sqrt()
}

/// Samples `count` evenly spaced points by true Euclidean arc length along `sectors`.
pub fn sample_arc_length_slots(
    front: &FactionFrontline,
    sectors: &[usize],
    is_closed_ring: bool,
    count: usize,
) -> Vec<Vec2> {
    sample_arc_length_slots_with_offset(front, sectors, is_closed_ring, count, 0.0)
}

/// Samples `count` evenly spaced points by true Euclidean arc length along `sectors`,
/// radially shifted by `radius_offset` (negative = behind perimeter, positive = ahead).
pub fn sample_arc_length_slots_with_offset(
    front: &FactionFrontline,
    sectors: &[usize],
    is_closed_ring: bool,
    count: usize,
    radius_offset: f32,
) -> Vec<Vec2> {
    if count == 0 || sectors.is_empty() {
        return Vec::new();
    }
    if sectors.len() == 1 {
        let base = front.sector_point(sectors[0], radius_offset);
        if count == 1 {
            return vec![base];
        }
        let radial = Vec2::from_angle(front.sectors[sectors[0]].angle);
        let tangent = Vec2::new(-radial.y, radial.x);
        let spacing = 42.0;
        let half = (count - 1) as f32 * 0.5;
        return (0..count)
            .map(|k| base + tangent * ((k as f32 - half) * spacing))
            .collect();
    }

    let pts: Vec<Vec2> = sectors
        .iter()
        .map(|&s| front.sector_point(s, radius_offset))
        .collect();
    let seg_count = if is_closed_ring {
        pts.len()
    } else {
        pts.len() - 1
    };

    let mut seg_lens: Vec<f32> = Vec::with_capacity(seg_count);
    let mut total_len = 0.0_f32;
    for i in 0..seg_count {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        let len = a.distance(b);
        seg_lens.push(len);
        total_len += len;
    }

    if total_len <= 0.001 {
        return vec![pts[0]; count];
    }

    let mut out = Vec::with_capacity(count);
    for k in 0..count {
        let target_d = ((k as f32 + 0.5) / count as f32) * total_len;
        let mut accum = 0.0_f32;
        let mut placed = *pts.last().unwrap();
        for i in 0..seg_count {
            let len = seg_lens[i];
            if accum + len >= target_d || i + 1 == seg_count {
                let local_t = if len > 0.001 {
                    ((target_d - accum) / len).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let a = pts[i];
                let b = pts[(i + 1) % pts.len()];
                placed = a.lerp(b, local_t);
                break;
            }
            accum += len;
        }
        out.push(placed);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn territory_is_persistent_and_only_changes_on_enemy_capture() {
        let cfg = GameConfig::load_from_disk();
        let mut ts = TerritoryState::new(&cfg);
        let idx = (ts.rows / 2) * ts.cols + (ts.cols / 2);

        // Blue claims cell
        ts.blue_exertion[idx] = 1.0;
        ts.red_exertion[idx] = 0.0;
        if ts.blue_exertion[idx] > ts.red_exertion[idx] + 0.08 && ts.blue_exertion[idx] > 0.18 {
            ts.owners[idx] = Some(Faction::Blue);
        }
        assert_eq!(ts.owners[idx], Some(Faction::Blue));

        // Drones move away -> exertion drops to 0, but ownership MUST remain Blue (never None)
        ts.blue_exertion[idx] = 0.0;
        ts.red_exertion[idx] = 0.0;
        if ts.blue_exertion[idx] > ts.red_exertion[idx] + 0.08 && ts.blue_exertion[idx] > 0.18 {
            ts.owners[idx] = Some(Faction::Blue);
        } else if ts.red_exertion[idx] > ts.blue_exertion[idx] + 0.08 && ts.red_exertion[idx] > 0.18
        {
            ts.owners[idx] = Some(Faction::Red);
        }
        assert_eq!(ts.owners[idx], Some(Faction::Blue));

        // Enemy exerts stronger control -> cell flips to Red
        ts.red_exertion[idx] = 1.2;
        if ts.red_exertion[idx] > ts.blue_exertion[idx] + 0.08 && ts.red_exertion[idx] > 0.18 {
            ts.owners[idx] = Some(Faction::Red);
        }
        assert_eq!(ts.owners[idx], Some(Faction::Red));
    }

    #[test]
    fn large_frontline_eliminates_rear_corners_and_distributes_slots_evenly() {
        let cfg = GameConfig::load_from_disk();
        let mut front = FactionFrontline::new();
        // Blue Hub on the left side, expanded past the left/top/bottom walls (map-size independent)
        let hub_pos = Vec2::new(-cfg.map.start_x_offset, 0.0);
        front.init(hub_pos, Faction::Blue, &cfg);
        let expand_r =
            (cfg.map.height * 0.7).max(cfg.map.width * 0.5 - cfg.map.start_x_offset + 250.0);
        for s in &mut front.sectors {
            s.radius = expand_r.min(s.max_map_radius);
        }

        let (arc, closed) = primary_valid_arc(&front);
        assert!(!closed);
        assert!(!arc.is_empty());
        // Every sector in the primary arc must face eastward (not trapped NW/SW rear corners)
        for &s_idx in &arc {
            let dir = Vec2::from_angle(front.sectors[s_idx].angle);
            assert!(
                dir.x > 0.0,
                "Primary frontline arc should not include rear-corner sector {} (dir={:?})",
                s_idx,
                dir
            );
        }

        // Sample 20 slots along the large-radius front -> no two slots may clump together
        let slots = sample_arc_length_slots(&front, &arc, closed, 20);
        assert_eq!(slots.len(), 20);
        for i in 0..slots.len() {
            for j in (i + 1)..slots.len() {
                assert!(
                    slots[i].distance(slots[j]) > 40.0,
                    "Slots {} and {} clumped together at {:?} / {:?}",
                    i,
                    j,
                    slots[i],
                    slots[j]
                );
            }
        }
    }

    fn make_territory_test_app() -> App {
        use bevy::time::TimeUpdateStrategy;
        use std::time::Duration;

        let cfg = GameConfig::load_from_disk();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(
                0.3,
            )))
            .insert_resource(cfg.clone())
            .insert_resource(SimSpeed::default())
            .insert_resource(MatchOutcome::Playing)
            .insert_resource(NavGrid::new(&cfg))
            .add_plugins(TerritoryPlugin);
        app.update();
        app
    }

    fn spawn_deployed_hub(app: &mut App, faction: Faction, pos: Vec2, cfg: &GameConfig) {
        let hstate = HubState {
            mode: HubMode::Building,
            ..Default::default()
        };
        app.world_mut().spawn((
            faction,
            Drone {
                kind: DroneKind::Hub,
            },
            Transform::from_translation(pos.extend(1.0)),
            hstate,
            Health::new(cfg.drones.hub.max_health),
            Power::new(cfg.drones.hub.max_power),
            Inventory::new(cfg.drones.hub.storage_capacity),
        ));
    }

    fn spawn_ready_light_drone(
        app: &mut App,
        faction: Faction,
        pos: Vec2,
        cfg: &GameConfig,
    ) -> Entity {
        let mut combat = CombatUnit::new(
            DroneKind::LightCombat,
            cfg.drones.light_combat.storage_capacity,
        );
        combat.ammo = combat.max_ammo;
        combat.ready_to_deploy = true;
        app.world_mut()
            .spawn((
                faction,
                Drone {
                    kind: DroneKind::LightCombat,
                },
                Transform::from_translation(pos.extend(2.0)),
                Health::new(cfg.drones.light_combat.max_health),
                Power::new(cfg.drones.light_combat.max_power),
                combat,
            ))
            .id()
    }

    #[test]
    fn captured_enemy_hub_territory_never_reforms_without_enemy_units() {
        let cfg = GameConfig::load_from_disk();
        let mut app = make_territory_test_app();
        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);
        spawn_deployed_hub(&mut app, Faction::Blue, blue_hub, &cfg);
        spawn_deployed_hub(&mut app, Faction::Red, red_hub, &cfg);

        // Initial tick claims Red's starting Hub territory once
        app.update();
        let probe = Vec2::new(red_hub.x - 180.0, 0.0);
        assert_eq!(
            app.world().resource::<TerritoryState>().owner_at(probe),
            Some(Faction::Red)
        );

        // Simulate Blue's connected advance reaching up to Red's Hub before capturing `probe`
        {
            let mut ts = app.world_mut().resource_mut::<TerritoryState>();
            let reach = (probe.x - blue_hub.x).abs();
            for s in &mut ts.blue_front.sectors {
                s.radius = reach.min(s.max_map_radius);
            }
        }

        // Blue Light Combat drone sweeps through `probe` and captures it
        let blue_drone = spawn_ready_light_drone(&mut app, Faction::Blue, probe, &cfg);
        app.update();
        assert_eq!(
            app.world().resource::<TerritoryState>().owner_at(probe),
            Some(Faction::Blue)
        );

        // Blue drone advances far east past Red's Hub (> light_drone_exertion_radius away),
        // with Red's Hub still alive and zero Red combat drones present.
        let far_east = Vec2::new(cfg.map.width * 0.5 - 60.0, 0.0);
        app.world_mut()
            .get_mut::<Transform>(blue_drone)
            .unwrap()
            .translation = far_east.extend(2.0);
        for _ in 0..20 {
            app.update();
        }
        assert_eq!(
            app.world().resource::<TerritoryState>().owner_at(probe),
            Some(Faction::Blue),
            "Captured territory behind Blue's front must not revert to Red without enemy combat units"
        );

        // Only when an actual Red Light Combat drone moves onto `probe` may it revert to Red
        spawn_ready_light_drone(&mut app, Faction::Red, probe, &cfg);
        app.update();
        assert_eq!(
            app.world().resource::<TerritoryState>().owner_at(probe),
            Some(Faction::Red)
        );
    }

    #[test]
    fn frontline_holds_opposite_map_edge_without_retreating() {
        let cfg = GameConfig::load_from_disk();
        let mut app = make_territory_test_app();
        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        spawn_deployed_hub(&mut app, Faction::Blue, blue_hub, &cfg);
        app.update();

        // Push Blue's frontline all the way to every map edge (including the opposite east edge)
        {
            let mut ts = app.world_mut().resource_mut::<TerritoryState>();
            for s in &mut ts.blue_front.sectors {
                s.radius = s.max_map_radius;
            }
        }

        // Spawn 15 Blue Light Combat drones (fewer than perimeter capacity -> surplus < 0!)
        // and zero enemies. Frontline must hold along the east edge rather than retreating!
        let mut drones = Vec::new();
        for i in 0..15 {
            let y = -900.0 + (i as f32) * 125.0;
            drones.push(spawn_ready_light_drone(
                &mut app,
                Faction::Blue,
                Vec2::new(cfg.map.width * 0.5 - 80.0, y),
                &cfg,
            ));
        }

        for _ in 0..30 {
            app.update();
        }

        let ts = app.world().resource::<TerritoryState>();
        let (arc, closed) = primary_valid_arc(&ts.blue_front);
        assert!(!closed);
        assert!(
            !arc.is_empty(),
            "Opposite-edge frontline arc must remain valid when reaching the far map border"
        );

        let min_hold_x = cfg.map.width * 0.5 - 240.0;
        for &s_idx in &arc {
            let s = &ts.blue_front.sectors[s_idx];
            assert!(
                s.radius >= s.max_map_radius - 1.0,
                "Opposite-edge sector {} retreated from {} to {}",
                s_idx,
                s.max_map_radius,
                s.radius
            );
            let pt = ts.blue_front.sector_point(s_idx, 0.0);
            assert!(
                pt.x >= min_hold_x,
                "Held sector {} point {:?} is not on the opposite east edge (expected x >= {})",
                s_idx,
                pt,
                min_hold_x
            );
        }

        for e in drones {
            let target = app
                .world()
                .get::<CombatUnit>(e)
                .unwrap()
                .move_target
                .expect("Light combat drone should hold an assigned east-edge position");
            assert!(
                target.x >= min_hold_x - 30.0,
                "Blue combat drone target {:?} retreated away from the east map edge!",
                target
            );
        }
    }

    #[test]
    fn territory_border_segments_never_extend_outside_map_bounds() {
        let cfg = GameConfig::load_from_disk();
        let mut ts = TerritoryState::new(&cfg);
        let hw = cfg.map.width * 0.5;
        let hh = cfg.map.height * 0.5;

        // Claim the top row, bottom row, and right column (which used to protrude past +hh/+hw
        // because 2400/64 and 3600/64 are non-integers).
        for cx in 0..ts.cols {
            if cx % 2 == 0 {
                let top = (ts.rows - 1) * ts.cols + cx;
                let bot = cx;
                ts.owners[top] = Some(Faction::Blue);
                ts.owners[bot] = Some(Faction::Blue);
            }
        }
        for cy in 0..ts.rows {
            if cy % 2 == 0 {
                let right = cy * ts.cols + (ts.cols - 1);
                ts.owners[right] = Some(Faction::Blue);
            }
        }

        let segs = extract_border_segments(
            &ts.owners,
            ts.cols,
            ts.rows,
            ts.cell_size,
            hw,
            hh,
            Faction::Blue,
        );
        assert!(!segs.is_empty());
        for (a, b) in segs {
            assert!(
                a.x >= -hw - 0.01 && a.x <= hw + 0.01 && a.y >= -hh - 0.01 && a.y <= hh + 0.01,
                "Border segment start {:?} extends past map bounds ({}, {})",
                a,
                hw,
                hh
            );
            assert!(
                b.x >= -hw - 0.01 && b.x <= hw + 0.01 && b.y >= -hh - 0.01 && b.y <= hh + 0.01,
                "Border segment end {:?} extends past map bounds ({}, {})",
                b,
                hw,
                hh
            );
        }
    }

    #[test]
    fn heavy_and_artillery_slots_never_clump_when_exceeding_sector_count() {
        let cfg = GameConfig::load_from_disk();
        let mut app = make_territory_test_app();
        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        spawn_deployed_hub(&mut app, Faction::Blue, blue_hub, &cfg);
        app.update();

        // Expand Blue's frontline to R = 2400 so only 5 front sectors remain valid (340..20 deg)
        {
            let mut ts = app.world_mut().resource_mut::<TerritoryState>();
            for s in &mut ts.blue_front.sectors {
                s.radius = 2400.0_f32.min(s.max_map_radius);
            }
        }

        // Spawn 10 Heavy Combat drones and 8 Artillery drones (more than the 5 front sectors!)
        let mut heavies = Vec::new();
        for i in 0..10 {
            let mut c = CombatUnit::new(
                DroneKind::HeavyCombat,
                cfg.drones.heavy_combat.storage_capacity,
            );
            c.ammo = c.max_ammo;
            c.ready_to_deploy = true;
            let e = app
                .world_mut()
                .spawn((
                    Faction::Blue,
                    Drone {
                        kind: DroneKind::HeavyCombat,
                    },
                    Transform::from_translation(Vec3::new(800.0, -700.0 + i as f32 * 150.0, 2.0)),
                    Health::new(cfg.drones.heavy_combat.max_health),
                    Power::new(cfg.drones.heavy_combat.max_power),
                    c,
                ))
                .id();
            heavies.push(e);
        }

        let mut artys = Vec::new();
        for i in 0..8 {
            let mut c =
                CombatUnit::new(DroneKind::Artillery, cfg.drones.artillery.storage_capacity);
            c.ammo = c.max_ammo;
            c.ready_to_deploy = true;
            let e = app
                .world_mut()
                .spawn((
                    Faction::Blue,
                    Drone {
                        kind: DroneKind::Artillery,
                    },
                    Transform::from_translation(Vec3::new(650.0, -700.0 + i as f32 * 190.0, 2.0)),
                    Health::new(cfg.drones.artillery.max_health),
                    Power::new(cfg.drones.artillery.max_power),
                    c,
                ))
                .id();
            artys.push(e);
        }

        app.update();

        let heavy_min_sep = cfg.drones.heavy_combat.body_radius * 2.5;
        let heavy_targets: Vec<Vec2> = heavies
            .iter()
            .map(|&e| {
                app.world()
                    .get::<CombatUnit>(e)
                    .unwrap()
                    .move_target
                    .unwrap()
            })
            .collect();
        for i in 0..heavy_targets.len() {
            for j in (i + 1)..heavy_targets.len() {
                assert!(
                    heavy_targets[i].distance(heavy_targets[j]) >= heavy_min_sep,
                    "Heavy Combat slots {} and {} clumped together: {:?} vs {:?}",
                    i,
                    j,
                    heavy_targets[i],
                    heavy_targets[j]
                );
            }
        }

        let arty_min_sep = cfg.drones.artillery.body_radius * 2.5;
        let arty_targets: Vec<Vec2> = artys
            .iter()
            .map(|&e| {
                app.world()
                    .get::<CombatUnit>(e)
                    .unwrap()
                    .move_target
                    .unwrap()
            })
            .collect();
        for i in 0..arty_targets.len() {
            for j in (i + 1)..arty_targets.len() {
                assert!(
                    arty_targets[i].distance(arty_targets[j]) >= arty_min_sep,
                    "Artillery slots {} and {} clumped together: {:?} vs {:?}",
                    i,
                    j,
                    arty_targets[i],
                    arty_targets[j]
                );
            }
        }
    }

    #[test]
    fn depleted_frontline_does_not_advance_until_actual_perimeter_occupancy_rebuilds() {
        let cfg = GameConfig::load_from_disk();
        let mut app = make_territory_test_app();
        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);
        spawn_deployed_hub(&mut app, Faction::Blue, blue_hub, &cfg);
        spawn_deployed_hub(&mut app, Faction::Red, red_hub, &cfg);
        app.update();

        // Set Blue's frontline to mid-map (r = 1600, capacity ~45) adjacent to Red territory
        {
            let mut ts = app.world_mut().resource_mut::<TerritoryState>();
            for s in &mut ts.blue_front.sectors {
                s.radius = 1600.0_f32.min(s.max_map_radius);
            }
            // Mark cells just east of sector 0 as Red territory so sector 0 is `contested`
            let cols = ts.cols;
            let rows = ts.rows;
            let cell = ts.cell_size;
            let hw = ts.map_width * 0.5;
            for cy in 0..rows {
                for cx in 0..cols {
                    let wx = (cx as f32 + 0.5) * cell - hw;
                    if wx > 200.0 {
                        ts.owners[cy * cols + cx] = Some(Faction::Red);
                    }
                }
            }
        }

        // Only 2 armed Blue drones on the perimeter near sector 0 (massively depleted front!)
        let front_pt = Vec2::new(blue_hub.x + 1600.0, 0.0);
        spawn_ready_light_drone(
            &mut app,
            Faction::Blue,
            front_pt + Vec2::new(0.0, -25.0),
            &cfg,
        );
        spawn_ready_light_drone(
            &mut app,
            Faction::Blue,
            front_pt + Vec2::new(0.0, 25.0),
            &cfg,
        );

        // Plus 10 out-of-ammo Blue drones on the perimeter (must NOT count as advancing surplus!)
        for i in 0..10 {
            let mut c = CombatUnit::new(
                DroneKind::LightCombat,
                cfg.drones.light_combat.storage_capacity,
            );
            c.ammo = 0.0;
            c.ready_to_deploy = true;
            app.world_mut().spawn((
                Faction::Blue,
                Drone {
                    kind: DroneKind::LightCombat,
                },
                Transform::from_translation(Vec3::new(front_pt.x, -400.0 + i as f32 * 80.0, 2.0)),
                Health::new(cfg.drones.light_combat.max_health),
                Power::new(cfg.drones.light_combat.max_power),
                c,
            ));
        }

        // Plus 50 freshly-spawned armed Blue drones back at the Hub (1500 units behind the front:
        // must NOT count as occupying the perimeter until they actually arrive!)
        for i in 0..50 {
            spawn_ready_light_drone(
                &mut app,
                Faction::Blue,
                blue_hub + Vec2::new(60.0 + (i % 5) as f32 * 20.0, -100.0 + (i / 5) as f32 * 20.0),
                &cfg,
            );
        }

        let initial_r0 = app.world().resource::<TerritoryState>().blue_front.sectors[0].radius;
        for _ in 0..20 {
            app.update();
        }
        let after_r0 = app.world().resource::<TerritoryState>().blue_front.sectors[0].radius;
        assert!(
            after_r0 <= initial_r0 + 1.0,
            "Depleted frontline advanced aggressively from {:.1} to {:.1} without perimeter occupancy!",
            initial_r0,
            after_r0
        );
    }

    #[test]
    fn isolated_undefended_edge_pockets_decay_while_defended_and_connected_persist() {
        let cfg = GameConfig::load_from_disk();
        let mut app = make_territory_test_app();
        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);
        spawn_deployed_hub(&mut app, Faction::Blue, blue_hub, &cfg);
        spawn_deployed_hub(&mut app, Faction::Red, red_hub, &cfg);
        app.update();

        // Fill right half of map with Red territory, then plant two isolated Blue edge pockets
        // on the top wall:
        // 1. Undefended pocket at (cx = 30..=31, top row) -> MUST decay into Red!
        // 2. Defended pocket at (cx = 40..=41, top row) with a Blue LightCombat drone -> MUST persist!
        let (undefended_pos, defended_pos) = {
            let mut ts = app.world_mut().resource_mut::<TerritoryState>();
            let cols = ts.cols;
            let rows = ts.rows;
            let hw = ts.map_width * 0.5;
            let hh = ts.map_height * 0.5;
            let cell = ts.cell_size;
            for cy in 0..rows {
                for cx in (cols / 2)..cols {
                    ts.owners[cy * cols + cx] = Some(Faction::Red);
                }
            }
            let top = rows - 1;
            let p1 = (cols * 5) / 8;
            let p2 = (cols * 3) / 4;
            ts.owners[top * cols + p1] = Some(Faction::Blue);
            ts.owners[top * cols + p1 + 1] = Some(Faction::Blue);

            ts.owners[top * cols + p2] = Some(Faction::Blue);
            ts.owners[top * cols + p2 + 1] = Some(Faction::Blue);

            let up = Vec2::new(((p1 as f32 + 0.5) * cell) - hw, hh - 16.0);
            let dp = Vec2::new(((p2 as f32 + 0.5) * cell) - hw, hh - 16.0);
            (up, dp)
        };

        // Place an active Blue Light Combat drone defending only the second pocket
        spawn_ready_light_drone(&mut app, Faction::Blue, defended_pos, &cfg);

        // Step well past `pocket_decay_time` (2.0s; each step is 0.3s -> 15 steps = 4.5s)
        for _ in 0..15 {
            app.update();
        }

        let ts = app.world().resource::<TerritoryState>();
        assert_eq!(
            ts.owner_at(undefended_pos),
            Some(Faction::Red),
            "Isolated undefended Blue edge pocket surrounded by Red should decay into Red"
        );
        assert_eq!(
            ts.owner_at(defended_pos),
            Some(Faction::Blue),
            "Isolated Blue pocket actively defended by a Blue unit must NOT decay"
        );
        assert_eq!(
            ts.owner_at(blue_hub),
            Some(Faction::Blue),
            "Connected Blue territory around Blue's Hub must NOT decay"
        );
    }

    #[test]
    fn arc_formation_places_half_circle_facing_enemy_base() {
        let cfg = GameConfig::load_from_disk();
        let mut front = FactionFrontline::new();
        let hub_pos = Vec2::new(-cfg.map.start_x_offset, 0.0);
        front.init(hub_pos, Faction::Blue, &cfg);

        // Default formation is Circle (full 360-degree closed ring when inside map bounds)
        assert_eq!(front.formation, PerimeterFormation::Circle);
        let (circle_arc, circle_closed) = primary_valid_arc(&front);
        assert!(circle_closed);
        assert_eq!(circle_arc.len(), NUM_SECTORS);

        // Switching to Arc forms an open 180-degree half-circle facing right (+X toward enemy)
        front.formation = PerimeterFormation::Arc;
        let (arc_sectors, arc_closed) = primary_valid_arc(&front);
        assert!(!arc_closed);
        assert_eq!(arc_sectors.len(), NUM_SECTORS / 2 + 1);
        for &s_idx in &arc_sectors {
            let dir = Vec2::from_angle(front.sectors[s_idx].angle);
            assert!(
                dir.x >= -0.01,
                "Arc formation sector {} should face toward enemy (+X), got dir={:?}",
                s_idx,
                dir
            );
        }

        // All sampled slots must lie on or to the right of the Hub
        let slots = sample_arc_length_slots(&front, &arc_sectors, arc_closed, 12);
        assert_eq!(slots.len(), 12);
        for pt in slots {
            assert!(
                pt.x >= hub_pos.x - 1.0,
                "Arc formation slot {:?} should be in front of Hub {:?}",
                pt,
                hub_pos
            );
        }
    }

    #[test]
    fn envelop_formation_starts_shallow_and_curls_wings_around_stalled_center() {
        let cfg = GameConfig::load_from_disk();
        let mut app = make_territory_test_app();
        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);
        spawn_deployed_hub(&mut app, Faction::Blue, blue_hub, &cfg);
        spawn_deployed_hub(&mut app, Faction::Red, red_hub, &cfg);
        app.update();

        // Switch Blue to `Envelop` and initialize its shallow front at mid-field
        let (init_center, init_top_wing, init_bot_wing, node_positions) = {
            let mut ts = app.world_mut().resource_mut::<TerritoryState>();
            for s in &mut ts.blue_front.sectors {
                s.radius = 800.0_f32.min(s.max_map_radius);
            }
            ts.blue_front.formation = PerimeterFormation::Envelop;
            ts.blue_front.init_envelop_from_current(&cfg, 21);

            let n = ts.blue_front.envelop_nodes.len();
            assert_eq!(n, NUM_ENVELOP_NODES);
            let center = ts.blue_front.envelop_nodes[n / 2].pos;
            let bot = ts.blue_front.envelop_nodes[0].pos;
            let top = ts.blue_front.envelop_nodes[n - 1].pos;

            // Verify initial curve is shallow (much shallower than a 180-deg semicircle!)
            let bow_depth = center.x - top.x;
            let half_span = top.y.abs();
            assert!(
                bow_depth > 10.0 && bow_depth < half_span * 0.35,
                "Initial Envelop curve should be shallow: bow={:.1}, half_span={:.1}",
                bow_depth,
                half_span
            );
            let positions: Vec<Vec2> = ts
                .blue_front
                .envelop_nodes
                .iter()
                .map(|fn_| fn_.pos)
                .collect();
            (center, top, bot, positions)
        };

        // Spawn armed Blue Light Combat drones along every Envelop node (plus 2 Heavy Combat drones)
        let mut blue_lights = Vec::new();
        for &p in &node_positions {
            blue_lights.push(spawn_ready_light_drone(&mut app, Faction::Blue, p, &cfg));
        }

        // Place Red defenders blocking ONLY the center around `init_center` (strong enough to stall
        // the center without triggering a full retreat, while the wings have zero enemies!)
        for offset_y in [-125.0, -75.0, -25.0, 25.0, 75.0, 125.0] {
            spawn_ready_light_drone(
                &mut app,
                Faction::Red,
                init_center + Vec2::new(110.0, offset_y),
                &cfg,
            );
        }

        // Advance simulation: move Blue drones along with their assigned slots so wings keep pushing!
        for _ in 0..50 {
            app.update();
            let targets: Vec<(Entity, Option<Vec2>)> = blue_lights
                .iter()
                .map(|&e| (e, app.world().get::<CombatUnit>(e).unwrap().move_target))
                .collect();
            for (e, tgt) in targets {
                if let Some(t) = tgt {
                    app.world_mut().get_mut::<Transform>(e).unwrap().translation = t.extend(2.0);
                }
            }
        }

        let ts = app.world().resource::<TerritoryState>();
        let nodes = &ts.blue_front.envelop_nodes;
        let n = nodes.len();
        let center_after = nodes[n / 2].pos;
        let top_wing_after = nodes[n - 2].pos;
        let bot_wing_after = nodes[1].pos;

        // 1. Center stalled near its initial contact X
        assert!(
            nodes[n / 2].stalled,
            "Center node facing Red defenders should be stalled"
        );
        assert!(
            (center_after.x - init_center.x).abs() < 40.0,
            "Stalled center should hold near initial X={:.1}, got {:.1}",
            init_center.x,
            center_after.x
        );

        // 2. Unobstructed trailing wings pushed PAST the stalled center -> emergent envelopment!
        assert!(
            top_wing_after.x > center_after.x + 50.0,
            "North wing ({:?}) should envelop past stalled center ({:?})",
            top_wing_after,
            center_after
        );
        assert!(
            bot_wing_after.x > center_after.x + 50.0,
            "South wing ({:?}) should envelop past stalled center ({:?})",
            bot_wing_after,
            center_after
        );

        // 3. Wings curled inward toward the enemy center (|y| decreased relative to initial tips)
        assert!(
            top_wing_after.y < init_top_wing.y - 10.0 && bot_wing_after.y > init_bot_wing.y + 10.0,
            "Enveloping wings should curl inward: top_y {:.1}->{:.1}, bot_y {:.1}->{:.1}",
            init_top_wing.y,
            top_wing_after.y,
            init_bot_wing.y,
            bot_wing_after.y
        );
    }

    #[test]
    fn envelop_uncontested_wings_advance_on_large_map_when_center_contacts_enemy_territory() {
        let cfg = GameConfig::load_from_disk();
        let mut app = make_territory_test_app();
        let blue_hub = Vec2::new(-cfg.map.start_x_offset, 0.0);
        let red_hub = Vec2::new(cfg.map.start_x_offset, 0.0);
        spawn_deployed_hub(&mut app, Faction::Blue, blue_hub, &cfg);
        spawn_deployed_hub(&mut app, Faction::Red, red_hub, &cfg);
        app.update();

        // Simulate late-game large-map contact (like 10000x5000): Blue's sectors are at r = 2400,
        // Blue switches to Envelop with 40 Light Combat drones, and Red territory sits strictly
        // in front of Blue's center (y in -350..350) while the north & south wings are uncontested.
        {
            let mut ts = app.world_mut().resource_mut::<TerritoryState>();
            for s in &mut ts.blue_front.sectors {
                s.radius = 2400.0_f32.min(s.max_map_radius);
            }
            ts.blue_front.formation = PerimeterFormation::Envelop;
            ts.blue_front.envelop_nodes.clear();
        }

        // First initialize nodes via 40 spawned Blue drones along the front
        let mut blue_lights = Vec::new();
        for i in 0..40 {
            let y = -950.0 + (i as f32 / 39.0) * 1900.0;
            blue_lights.push(spawn_ready_light_drone(
                &mut app,
                Faction::Blue,
                Vec2::new(blue_hub.x + 2350.0, y),
                &cfg,
            ));
        }
        app.update();

        // Paint a Red territory salient directly ahead of the center (y in -320..320) + 3 Red center defenders
        let (init_center, init_top_x, init_bot_x) = {
            let mut ts = app.world_mut().resource_mut::<TerritoryState>();
            let n = ts.blue_front.envelop_nodes.len();
            let center = ts.blue_front.envelop_nodes[n / 2].pos;
            let top = ts.blue_front.envelop_nodes[n - 1].pos;
            let bot = ts.blue_front.envelop_nodes[0].pos;
            // Verify span scaled sensibly to 40 drones (not stretched across the full 5000-tall map!)
            assert!(
                (top.y - bot.y) < 2600.0,
                "Envelop span for 40 drones should not stretch across full map height: {:.1}",
                top.y - bot.y
            );
            let cols = ts.cols;
            let rows = ts.rows;
            let cell = ts.cell_size;
            let hw = ts.map_width * 0.5;
            let hh = ts.map_height * 0.5;
            for cy in 0..rows {
                let wy = (cy as f32 + 0.5) * cell - hh;
                if wy.abs() <= 320.0 {
                    for cx in 0..cols {
                        let wx = (cx as f32 + 0.5) * cell - hw;
                        if wx >= center.x + 30.0 && wx <= center.x + 400.0 {
                            ts.owners[cy * cols + cx] = Some(Faction::Red);
                        }
                    }
                }
            }
            (center, top.x, bot.x)
        };
        for dy in [-120.0, 0.0, 120.0] {
            spawn_ready_light_drone(
                &mut app,
                Faction::Red,
                init_center + Vec2::new(150.0, dy),
                &cfg,
            );
        }

        // Advance simulation, keeping Blue drones tracking their assigned slots
        for _ in 0..40 {
            app.update();
            let targets: Vec<(Entity, Option<Vec2>)> = blue_lights
                .iter()
                .map(|&e| (e, app.world().get::<CombatUnit>(e).unwrap().move_target))
                .collect();
            for (e, tgt) in targets {
                if let Some(t) = tgt {
                    app.world_mut().get_mut::<Transform>(e).unwrap().translation = t.extend(2.0);
                }
            }
        }

        let ts = app.world().resource::<TerritoryState>();
        let nodes = &ts.blue_front.envelop_nodes;
        let top_after = nodes[nodes.len() - 2].pos;
        let bot_after = nodes[1].pos;
        assert!(
            top_after.x > init_top_x + 120.0 && bot_after.x > init_bot_x + 120.0,
            "Uncontested wings should advance decisively on large maps! top_x {:.1}->{:.1}, bot_x {:.1}->{:.1}",
            init_top_x,
            top_after.x,
            init_bot_x,
            bot_after.x
        );
    }
}
