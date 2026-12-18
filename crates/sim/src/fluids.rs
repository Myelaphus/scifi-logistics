use bevy::prelude::*;
use std::collections::{HashMap, HashSet, VecDeque};

use crate::buildings::building_prod_mult;
use crate::config::GameConfig;
use crate::core::MatchResetWorld;
use crate::map::world_to_build_grid;
use crate::perf::{PerfCollector, PerfScope};
use crate::types::*;
use crate::water::footprint_grid_cells;

pub struct FluidsPlugin;

impl Plugin for FluidsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<OilReservoirs>()
            .add_observer(on_match_reset_fluids);
    }
}

fn on_match_reset_fluids(_trigger: On<MatchResetWorld>, mut pipe_net: ResMut<PipeNetworkState>) {
    pipe_net.pressurized_cells.clear();
    pipe_net.cell_fluids.clear();
    pipe_net.conflicted_cells.clear();
}

/// Resolves a valid 1x1 `Pumpjack` placement `(cell, reservoir_id)` on an `OilWell` under `cursor_world`.
pub fn resolve_pumpjack_placement(
    cursor_world: Vec2,
    oil_well_cells: &HashMap<(i32, i32), u32>,
    is_blocked: impl Fn((i32, i32)) -> bool,
    cfg: &GameConfig,
) -> Option<((i32, i32), u32)> {
    let cell = world_to_build_grid(cursor_world, cfg);
    let &reservoir_id = oil_well_cells.get(&cell)?;
    if is_blocked(cell) {
        return None;
    }
    Some((cell, reservoir_id))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NetFluid {
    Empty,
    Typed(FluidKind),
    Conflict,
}

/// Fixed single-fluid type for a building that can only ever connect to one fluid type.
/// Dual-fluid buildings (`PowerPlant`, `OilRefinery`, `ChemicalPlant`) and empty unfiltered
/// `StorageTank`s return `None`.
pub fn fixed_building_fluid(
    kind: BuildingKind,
    fluid_storage: Option<&FluidStorage>,
) -> Option<FluidKind> {
    match kind {
        BuildingKind::WaterPump => Some(FluidKind::Water),
        BuildingKind::Pumpjack => Some(FluidKind::CrudeOil),
        BuildingKind::FuelingStation => Some(FluidKind::Diesel),
        BuildingKind::StorageTank => fluid_storage.and_then(|fs| {
            if fs.amount > FLUID_EMPTY_EPS {
                fs.fluid
            } else {
                fs.filter
            }
        }),
        BuildingKind::Warehouse
        | BuildingKind::SupplyCache
        | BuildingKind::Smelter
        | BuildingKind::RecyclingPlant
        | BuildingKind::Factory
        | BuildingKind::PowerPlant
        | BuildingKind::Pipe
        | BuildingKind::PowerPole
        | BuildingKind::RepairStation
        | BuildingKind::AmmoDepot
        | BuildingKind::ParkingStation
        | BuildingKind::Trench
        | BuildingKind::TransportLine
        | BuildingKind::OilRefinery
        | BuildingKind::ChemicalPlant
        | BuildingKind::LaunchStation
        | BuildingKind::DroneCenter
        | BuildingKind::Road => None,
    }
}

#[inline]
fn merge_net_fluid(cur: NetFluid, incoming: NetFluid) -> NetFluid {
    match (cur, incoming) {
        (NetFluid::Empty, other) | (other, NetFluid::Empty) => other,
        (NetFluid::Typed(a), NetFluid::Typed(b)) if a == b => NetFluid::Typed(a),
        _ => NetFluid::Conflict,
    }
}

/// Precomputed per-cell fluid state for a single faction's existing pipe networks (completed pipes
/// and queued pipe sites) and fixed single-fluid buildings. Used by placement validation and ghost
/// previews to prevent connecting pipe networks that carry different fluid types.
#[derive(Clone, Debug, Default)]
pub struct PipeFluidPreview {
    /// Resolved fluid of the 4-connected pipe component containing each existing pipe cell.
    pub pipe_comp_fluid: HashMap<(i32, i32), NetFluid>,
    /// Fixed single-fluid type on each footprint cell of friendly single-fluid structures
    /// (`WaterPump`, `Pumpjack`, `FuelingStation`, and non-empty/filtered `StorageTank`).
    pub endpoint_fluids: HashMap<(i32, i32), FluidKind>,
}

impl PipeFluidPreview {
    /// Builds the preview lookup from a faction's existing pipe cells (completed + queued sites),
    /// live `PipeNetworkState`, and single-fluid building footprint cells.
    pub fn build(
        existing_pipes: &HashSet<(i32, i32)>,
        pipe_net: &PipeNetworkState,
        endpoint_fluids: HashMap<(i32, i32), FluidKind>,
    ) -> Self {
        const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
        let mut pipe_comp_fluid: HashMap<(i32, i32), NetFluid> =
            HashMap::with_capacity(existing_pipes.len());

        for &start in existing_pipes {
            if pipe_comp_fluid.contains_key(&start) {
                continue;
            }
            let mut comp: Vec<(i32, i32)> = Vec::new();
            let mut q = VecDeque::new();
            q.push_back(start);
            // Reserve with Empty as visited marker while collecting component
            pipe_comp_fluid.insert(start, NetFluid::Empty);
            let mut fluid = NetFluid::Empty;

            while let Some(c) = q.pop_front() {
                comp.push(c);
                if pipe_net.conflicted_cells.contains(&c) {
                    fluid = NetFluid::Conflict;
                } else if let Some(&f) = pipe_net.cell_fluids.get(&c) {
                    fluid = merge_net_fluid(fluid, NetFluid::Typed(f));
                }
                for (dx, dy) in DIRS {
                    let nb = (c.0 + dx, c.1 + dy);
                    if let Some(&ef) = endpoint_fluids.get(&nb) {
                        fluid = merge_net_fluid(fluid, NetFluid::Typed(ef));
                    }
                    if existing_pipes.contains(&nb) && !pipe_comp_fluid.contains_key(&nb) {
                        pipe_comp_fluid.insert(nb, NetFluid::Empty);
                        q.push_back(nb);
                    }
                }
            }
            for c in comp {
                pipe_comp_fluid.insert(c, fluid);
            }
        }

        Self {
            pipe_comp_fluid,
            endpoint_fluids,
        }
    }

    /// Fluid type (or `Conflict`) that a pipe placed at `cell` would inherit from existing
    /// adjacent pipe networks and single-fluid buildings.
    pub fn cell_fluid(&self, cell: (i32, i32)) -> NetFluid {
        const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
        let mut fluid = self
            .pipe_comp_fluid
            .get(&cell)
            .copied()
            .unwrap_or(NetFluid::Empty);
        for (dx, dy) in DIRS {
            let nb = (cell.0 + dx, cell.1 + dy);
            if let Some(&pf) = self.pipe_comp_fluid.get(&nb) {
                fluid = merge_net_fluid(fluid, pf);
            }
            if let Some(&ef) = self.endpoint_fluids.get(&nb) {
                fluid = merge_net_fluid(fluid, NetFluid::Typed(ef));
            }
        }
        fluid
    }

    /// Combined fluid state across a contiguous candidate pipe run `cells`.
    /// Returns `NetFluid::Conflict` if the run would connect two different fluid types.
    pub fn path_fluid(&self, cells: &[(i32, i32)]) -> NetFluid {
        let mut fluid = NetFluid::Empty;
        for &c in cells {
            fluid = merge_net_fluid(fluid, self.cell_fluid(c));
            if fluid == NetFluid::Conflict {
                return NetFluid::Conflict;
            }
        }
        fluid
    }

    /// True if placing a pipe at `cell` would immediately mix two incompatible fluids,
    /// either on its own or relative to an already-locked pipe fluid `locked_fluid`.
    pub fn cell_conflicts_with(&self, cell: (i32, i32), locked_fluid: Option<FluidKind>) -> bool {
        let mut fluid = self.cell_fluid(cell);
        if let Some(lf) = locked_fluid {
            fluid = merge_net_fluid(fluid, NetFluid::Typed(lf));
        }
        fluid == NetFluid::Conflict
    }

    /// True if placing a fixed single-fluid building (`WaterPump`, `Pumpjack`, `FuelingStation`)
    /// covering `cells` would connect to an existing pipe network carrying a different fluid.
    pub fn building_conflicts_with_pipes(
        &self,
        cells: &[(i32, i32)],
        building_fluid: FluidKind,
    ) -> bool {
        const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
        for &(cx, cy) in cells {
            for (dx, dy) in DIRS {
                let nb = (cx + dx, cy + dy);
                if cells.contains(&nb) {
                    continue;
                }
                if let Some(&pf) = self.pipe_comp_fluid.get(&nb)
                    && merge_net_fluid(pf, NetFluid::Typed(building_fluid)) == NetFluid::Conflict
                {
                    return true;
                }
            }
        }
        false
    }

    /// True if placing an unfiltered `StorageTank` covering `cells` would bridge two
    /// existing pipe networks carrying different fluid types.
    pub fn storage_tank_bridges_conflicting_pipes(&self, cells: &[(i32, i32)]) -> bool {
        const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
        let mut seen = NetFluid::Empty;
        for &(cx, cy) in cells {
            for (dx, dy) in DIRS {
                let nb = (cx + dx, cy + dy);
                if cells.contains(&nb) {
                    continue;
                }
                if let Some(&pf) = self.pipe_comp_fluid.get(&nb) {
                    seen = merge_net_fluid(seen, pf);
                    if seen == NetFluid::Conflict {
                        return true;
                    }
                }
            }
        }
        false
    }
}

/// Resolved 4-connected pipe network topology for a single simulation tick.
pub struct PipeTopology {
    pub pipe_cells: HashMap<(Faction, (i32, i32)), usize>,
    pub net_faction: HashMap<usize, Faction>,
    pub net_fluid: HashMap<usize, NetFluid>,
}

impl PipeTopology {
    pub fn adjacent_networks(
        &self,
        faction: Faction,
        cells: &[(i32, i32)],
    ) -> Vec<(usize, NetFluid)> {
        const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
        let mut out = Vec::new();
        for &(cx, cy) in cells {
            for (dx, dy) in DIRS {
                if let Some(&nid) = self.pipe_cells.get(&(faction, (cx + dx, cy + dy)))
                    && !out.iter().any(|&(id, _)| id == nid)
                {
                    let nf = self.net_fluid.get(&nid).copied().unwrap_or(NetFluid::Empty);
                    out.push((nid, nf));
                }
            }
        }
        out
    }

    pub fn cells_touch_any(a: &[(i32, i32)], b: &[(i32, i32)]) -> bool {
        for &(ax, ay) in a {
            for &(bx, by) in b {
                if (ax - bx).abs() + (ay - by).abs() == 1 {
                    return true;
                }
            }
        }
        false
    }
}

/// Lightweight building record collected for pipe fluid typing.
pub struct FluidEndpointInfo {
    pub entity: Entity,
    pub faction: Faction,
    pub kind: BuildingKind,
    pub cells: Vec<(i32, i32)>,
    pub bound_fluid: Option<FluidKind>,
    pub input_fluids: &'static [FluidKind],
    pub output_fluid: Option<FluidKind>,
    pub active_water_pump: bool,
    pub active_pumpjack: bool,
}

/// Builds 4-connected pipe components and solves each component's single `FluidKind` (or conflict).
pub fn solve_pipe_topology(
    pipes: &[(Faction, (i32, i32))],
    endpoints: &[FluidEndpointInfo],
) -> PipeTopology {
    const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    let pipe_set: HashSet<(Faction, (i32, i32))> = pipes.iter().copied().collect();
    let mut pipe_cells: HashMap<(Faction, (i32, i32)), usize> = HashMap::new();
    let mut net_faction: HashMap<usize, Faction> = HashMap::new();
    let mut next_net_id = 1usize;

    for &(faction, start_cell) in pipes {
        if pipe_cells.contains_key(&(faction, start_cell)) {
            continue;
        }
        let nid = next_net_id;
        next_net_id += 1;
        net_faction.insert(nid, faction);
        let mut q = VecDeque::new();
        q.push_back(start_cell);
        pipe_cells.insert((faction, start_cell), nid);
        while let Some(c) = q.pop_front() {
            for (dx, dy) in DIRS {
                let nb = (c.0 + dx, c.1 + dy);
                if pipe_set.contains(&(faction, nb)) && !pipe_cells.contains_key(&(faction, nb)) {
                    pipe_cells.insert((faction, nb), nid);
                    q.push_back(nb);
                }
            }
        }
    }

    let mut net_fluid: HashMap<usize, NetFluid> =
        (1..next_net_id).map(|nid| (nid, NetFluid::Empty)).collect();

    let merge_fluid = |cur: NetFluid, incoming: FluidKind| -> NetFluid {
        match cur {
            NetFluid::Empty => NetFluid::Typed(incoming),
            NetFluid::Typed(existing) if existing == incoming => NetFluid::Typed(existing),
            NetFluid::Typed(_) | NetFluid::Conflict => NetFluid::Conflict,
        }
    };

    // Precompute adjacent networks for each endpoint
    let ep_nets: Vec<Vec<usize>> = endpoints
        .iter()
        .map(|ep| {
            let mut nets = Vec::new();
            for &(cx, cy) in &ep.cells {
                for (dx, dy) in DIRS {
                    if let Some(&nid) = pipe_cells.get(&(ep.faction, (cx + dx, cy + dy)))
                        && !nets.contains(&nid)
                    {
                        nets.push(nid);
                    }
                }
            }
            nets
        })
        .collect();

    // Pass 1: Hard single-fluid endpoints (WaterPump, Pumpjack, FuelingStation, non-empty/filtered StorageTank)
    // Note: PowerPlant is a dual-fluid building (Water in, Brine out) like OilRefinery, so its
    // Water input pipe is typed by WaterPump/Water StorageTank and its Brine output pipe adopts Brine in Pass 3.
    for (i, ep) in endpoints.iter().enumerate() {
        let hard_fluid = match ep.kind {
            BuildingKind::WaterPump => Some(FluidKind::Water),
            BuildingKind::Pumpjack => Some(FluidKind::CrudeOil),
            BuildingKind::FuelingStation => Some(FluidKind::Diesel),
            BuildingKind::StorageTank => ep.bound_fluid,
            _ => None,
        };
        if let Some(f) = hard_fluid {
            for &nid in &ep_nets[i] {
                if let Some(slot) = net_fluid.get_mut(&nid) {
                    *slot = merge_fluid(*slot, f);
                }
            }
        }
    }

    // Pass 2: Propagate resolved fluid types through empty, unfiltered StorageTanks
    // (e.g., Pumpjack --Net1-- EmptyTankA --Net2-- OilRefinery resolves Net2 as CrudeOil immediately)
    let mut tank_inferred: Vec<Option<FluidKind>> = vec![None; endpoints.len()];
    for _ in 0..4 {
        let mut changed = false;
        for (i, ep) in endpoints.iter().enumerate() {
            if ep.kind != BuildingKind::StorageTank || ep.bound_fluid.is_some() {
                continue;
            }
            let mut seen: Option<FluidKind> = tank_inferred[i];
            let mut mixed = false;
            for &nid in &ep_nets[i] {
                match net_fluid.get(&nid).copied().unwrap_or(NetFluid::Empty) {
                    NetFluid::Typed(f) => {
                        if let Some(prev) = seen {
                            if prev != f {
                                mixed = true;
                            }
                        } else {
                            seen = Some(f);
                        }
                    }
                    NetFluid::Conflict => mixed = true,
                    NetFluid::Empty => {}
                }
            }
            if !mixed && let Some(f) = seen {
                if tank_inferred[i] != Some(f) {
                    tank_inferred[i] = Some(f);
                    changed = true;
                }
                for &nid in &ep_nets[i] {
                    if net_fluid.get(&nid) == Some(&NetFluid::Empty) {
                        net_fluid.insert(nid, NetFluid::Typed(f));
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    // Pass 3a: Untyped networks touching a dual-fluid producer (PowerPlant -> Brine, OilRefinery -> Diesel,
    // ChemicalPlant -> SulfuricAcid/Ammonia/NitricAcid) adopt that producer's output fluid — EXCEPT when
    // that network connects to an empty unfiltered StorageTank that is already fed by another producer
    // whose output fluid is one of this producer's required input fluids (preventing output backflow
    // across an empty buffer tank in multi-stage chemical chains!).
    let mut net_output_producers: HashMap<usize, Vec<FluidKind>> = HashMap::new();
    for (i, ep) in endpoints.iter().enumerate() {
        if let Some(out_f) = ep.output_fluid {
            for &nid in &ep_nets[i] {
                let entry = net_output_producers.entry(nid).or_default();
                if !entry.contains(&out_f) {
                    entry.push(out_f);
                }
            }
        }
    }
    let tank_is_upstream_input_for = |nid: usize, ep: &FluidEndpointInfo| -> bool {
        if ep.input_fluids.is_empty() {
            return false;
        }
        endpoints.iter().enumerate().any(|(ti, tank)| {
            tank.kind == BuildingKind::StorageTank
                && tank.bound_fluid.is_none()
                && ep_nets[ti].contains(&nid)
                && ep_nets[ti].iter().any(|&other_nid| {
                    other_nid != nid
                        && net_output_producers
                            .get(&other_nid)
                            .is_some_and(|outs| outs.iter().any(|of| ep.input_fluids.contains(of)))
                })
        })
    };

    let mut output_claims: HashMap<usize, NetFluid> = HashMap::new();
    for (i, ep) in endpoints.iter().enumerate() {
        if let Some(out_f) = ep.output_fluid {
            for &nid in &ep_nets[i] {
                if net_fluid.get(&nid) == Some(&NetFluid::Empty)
                    && !tank_is_upstream_input_for(nid, ep)
                {
                    let entry = output_claims.entry(nid).or_insert(NetFluid::Empty);
                    *entry = merge_fluid(*entry, out_f);
                }
            }
        }
    }
    for (nid, claimed) in output_claims {
        net_fluid.insert(nid, claimed);
    }

    // Pass 3b + 4: Propagate newly claimed output fluids through chained empty StorageTanks
    for _ in 0..4 {
        let mut changed = false;
        for (i, ep) in endpoints.iter().enumerate() {
            if ep.kind != BuildingKind::StorageTank || ep.bound_fluid.is_some() {
                continue;
            }
            let mut seen: Option<FluidKind> = None;
            let mut mixed = false;
            for &nid in &ep_nets[i] {
                match net_fluid.get(&nid).copied().unwrap_or(NetFluid::Empty) {
                    NetFluid::Typed(f) => {
                        if let Some(prev) = seen {
                            if prev != f {
                                mixed = true;
                            }
                        } else {
                            seen = Some(f);
                        }
                    }
                    NetFluid::Conflict => mixed = true,
                    NetFluid::Empty => {}
                }
            }
            if !mixed && let Some(f) = seen {
                for &nid in &ep_nets[i] {
                    if net_fluid.get(&nid) == Some(&NetFluid::Empty) {
                        net_fluid.insert(nid, NetFluid::Typed(f));
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    // Pass 3c: Any still-untyped network touching a producer adopts its output fluid as fallback
    let mut fallback_claims: HashMap<usize, NetFluid> = HashMap::new();
    for (i, ep) in endpoints.iter().enumerate() {
        if let Some(out_f) = ep.output_fluid {
            for &nid in &ep_nets[i] {
                if net_fluid.get(&nid) == Some(&NetFluid::Empty) {
                    let entry = fallback_claims.entry(nid).or_insert(NetFluid::Empty);
                    *entry = merge_fluid(*entry, out_f);
                }
            }
        }
    }
    for (nid, claimed) in fallback_claims {
        net_fluid.insert(nid, claimed);
    }

    PipeTopology {
        pipe_cells,
        net_faction,
        net_fluid,
    }
}

type IndustrialFluidQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static Health,
        &'static PowerStatus,
        Option<&'static BodyHalfExtents>,
        Option<&'static DemolitionOrder>,
        Option<&'static PipeTile>,
        (
            Option<&'static mut WaterPumpState>,
            Option<&'static mut PumpjackState>,
            Option<&'static mut FluidStorage>,
            Option<&'static mut StorageTankState>,
            Option<&'static mut OilRefineryState>,
            Option<&'static mut ChemicalPlantState>,
            Option<&'static FactoryState>,
            Option<&'static mut FuelingStationState>,
            Option<&'static mut PowerPlantState>,
        ),
    ),
>;

/// Runs in `SimSet::Production` (after `PowerNetwork` has computed `PowerStatus.efficiency`):
/// - Resolves single-fluid pipe networks across all fluid buildings (Water, CrudeOil, Diesel, SulfuricAcid)
/// - Extracts Crude Oil via powered Pumpjacks from shared `OilReservoirs` into Storage Tanks & Oil Refineries
/// - Supplies Water from active Water Pumps / Water Storage Tanks to Chemical Plants & Water Storage Tanks
/// - Supplies Crude Oil from Storage Tanks to connected Oil Refineries
/// - Pumps Diesel out of Oil Refineries via separate pipes into Storage Tanks
/// - Pumps Sulfuric Acid out of Chemical Plants via separate pipes into Storage Tanks
/// - Publishes `PipeNetworkState` (pressurized cells, per-cell fluid type, and mixed-fluid conflicts)
#[allow(clippy::too_many_arguments)]
pub fn update_industrial_fluids(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    mut water_bodies: ResMut<WaterBodies>,
    mut oil_reservoirs: ResMut<OilReservoirs>,
    mut pipe_net: ResMut<PipeNetworkState>,
    water_tiles_q: Query<&WaterTile>,
    oil_wells_q: Query<&OilWell>,
    mut bldgs_q: IndustrialFluidQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimBuildings));
    if bldgs_q.is_empty() {
        if !pipe_net.pressurized_cells.is_empty()
            || !pipe_net.cell_fluids.is_empty()
            || !pipe_net.conflicted_cells.is_empty()
        {
            pipe_net.pressurized_cells.clear();
            pipe_net.cell_fluids.clear();
            pipe_net.conflicted_cells.clear();
        }
        return;
    }
    let dt = time.delta_secs();

    let mut active_water_cells: HashMap<(i32, i32), u32> = HashMap::new();
    for wt in water_tiles_q.iter() {
        if wt.remaining > WATER_DRY_EPS {
            active_water_cells.insert(wt.cell, wt.body_id);
        }
    }
    let mut oil_well_cells: HashMap<(i32, i32), u32> = HashMap::new();
    for ow in oil_wells_q.iter() {
        oil_well_cells.insert(ow.cell, ow.reservoir_id);
    }

    // 1. Collect completed Pipes and all fluid-capable buildings
    let mut pipes: Vec<(Faction, (i32, i32))> = Vec::new();
    let mut endpoints: Vec<FluidEndpointInfo> = Vec::new();

    for (
        entity,
        faction,
        bldg,
        tf,
        health,
        _pstatus,
        half_opt,
        demo,
        pipe_tile,
        (wp_opt, pj_opt, fluid_opt, _, _, chem_opt, _, _, _),
    ) in bldgs_q.iter()
    {
        if health.is_destroyed() || demo.is_some() {
            continue;
        }
        let pos = tf.translation.truncate();
        if bldg.kind == BuildingKind::Pipe {
            let cell = pipe_tile
                .map(|p| p.cell)
                .unwrap_or_else(|| world_to_build_grid(pos, &cfg));
            pipes.push((*faction, cell));
            continue;
        }
        match bldg.kind {
            BuildingKind::WaterPump => {
                if let Some(wp) = wp_opt {
                    let active = active_water_cells.contains_key(&wp.water_cell)
                        && water_bodies
                            .get(wp.body_id)
                            .is_some_and(|b| b.remaining > WATER_DRY_EPS);
                    endpoints.push(FluidEndpointInfo {
                        entity,
                        faction: *faction,
                        kind: bldg.kind,
                        cells: vec![wp.land_cell, wp.water_cell],
                        bound_fluid: Some(FluidKind::Water),
                        input_fluids: &[],
                        output_fluid: None,
                        active_water_pump: active,
                        active_pumpjack: false,
                    });
                }
            }
            BuildingKind::PowerPlant => {
                let half = half_opt
                    .map(|h| h.0)
                    .unwrap_or_else(|| bldg.kind.half_extents(&cfg));
                endpoints.push(FluidEndpointInfo {
                    entity,
                    faction: *faction,
                    kind: bldg.kind,
                    cells: footprint_grid_cells(pos, half, &cfg),
                    bound_fluid: None,
                    input_fluids: &[FluidKind::Water],
                    output_fluid: Some(FluidKind::Brine),
                    active_water_pump: false,
                    active_pumpjack: false,
                });
            }
            BuildingKind::Pumpjack => {
                let cell = pj_opt
                    .map(|p| p.cell)
                    .unwrap_or_else(|| world_to_build_grid(pos, &cfg));
                let res_id = pj_opt
                    .map(|p| p.reservoir_id)
                    .filter(|&id| id != 0)
                    .or_else(|| oil_well_cells.get(&cell).copied())
                    .unwrap_or(0);
                let has_oil = res_id != 0
                    && oil_reservoirs
                        .get(res_id)
                        .is_some_and(|r| r.remaining > FLUID_EMPTY_EPS);
                endpoints.push(FluidEndpointInfo {
                    entity,
                    faction: *faction,
                    kind: bldg.kind,
                    cells: vec![cell],
                    bound_fluid: Some(FluidKind::CrudeOil),
                    input_fluids: &[],
                    output_fluid: None,
                    active_water_pump: false,
                    active_pumpjack: has_oil,
                });
            }
            BuildingKind::StorageTank => {
                let half = half_opt
                    .map(|h| h.0)
                    .unwrap_or_else(|| bldg.kind.half_extents(&cfg));
                endpoints.push(FluidEndpointInfo {
                    entity,
                    faction: *faction,
                    kind: bldg.kind,
                    cells: footprint_grid_cells(pos, half, &cfg),
                    bound_fluid: fluid_opt.and_then(|fs| fs.bound_fluid()),
                    input_fluids: &[],
                    output_fluid: None,
                    active_water_pump: false,
                    active_pumpjack: false,
                });
            }
            BuildingKind::OilRefinery => {
                let half = half_opt
                    .map(|h| h.0)
                    .unwrap_or_else(|| bldg.kind.half_extents(&cfg));
                endpoints.push(FluidEndpointInfo {
                    entity,
                    faction: *faction,
                    kind: bldg.kind,
                    cells: footprint_grid_cells(pos, half, &cfg),
                    bound_fluid: None,
                    input_fluids: &[FluidKind::CrudeOil],
                    output_fluid: Some(FluidKind::Diesel),
                    active_water_pump: false,
                    active_pumpjack: false,
                });
            }
            BuildingKind::ChemicalPlant => {
                let half = half_opt
                    .map(|h| h.0)
                    .unwrap_or_else(|| bldg.kind.half_extents(&cfg));
                let rec = chem_opt.and_then(|c| c.effective_recipe());
                let in_f = rec.map(|r| r.fluid_inputs()).unwrap_or(&[]);
                let out_f = rec.and_then(|r| r.fluid_output());
                endpoints.push(FluidEndpointInfo {
                    entity,
                    faction: *faction,
                    kind: bldg.kind,
                    cells: footprint_grid_cells(pos, half, &cfg),
                    bound_fluid: None,
                    input_fluids: in_f,
                    output_fluid: out_f,
                    active_water_pump: false,
                    active_pumpjack: false,
                });
            }
            BuildingKind::Factory => {
                let half = half_opt
                    .map(|h| h.0)
                    .unwrap_or_else(|| bldg.kind.half_extents(&cfg));
                endpoints.push(FluidEndpointInfo {
                    entity,
                    faction: *faction,
                    kind: bldg.kind,
                    cells: footprint_grid_cells(pos, half, &cfg),
                    bound_fluid: None,
                    input_fluids: &[],
                    output_fluid: None,
                    active_water_pump: false,
                    active_pumpjack: false,
                });
            }
            BuildingKind::FuelingStation => {
                let half = half_opt
                    .map(|h| h.0)
                    .unwrap_or_else(|| bldg.kind.half_extents(&cfg));
                endpoints.push(FluidEndpointInfo {
                    entity,
                    faction: *faction,
                    kind: bldg.kind,
                    cells: footprint_grid_cells(pos, half, &cfg),
                    bound_fluid: Some(FluidKind::Diesel),
                    input_fluids: &[FluidKind::Diesel],
                    output_fluid: None,
                    active_water_pump: false,
                    active_pumpjack: false,
                });
            }
            _ => {}
        }
    }

    let topo = solve_pipe_topology(&pipes, &endpoints);

    // Map each endpoint entity -> index in `endpoints` and its adjacent networks
    let ep_nets: Vec<Vec<(usize, NetFluid)>> = endpoints
        .iter()
        .map(|ep| topo.adjacent_networks(ep.faction, &ep.cells))
        .collect();

    // Index Storage Tanks by (faction, net_id) and list all tank indices
    let mut tank_indices: Vec<usize> = Vec::new();
    let mut net_to_tanks: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut net_to_refineries: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut net_to_chem_plants: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut net_to_factories: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut net_to_fueling_stations: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut net_has_producer: HashMap<(usize, FluidKind), bool> = HashMap::new();

    for (i, ep) in endpoints.iter().enumerate() {
        match ep.kind {
            BuildingKind::StorageTank => {
                tank_indices.push(i);
                for &(nid, _) in &ep_nets[i] {
                    net_to_tanks.entry(nid).or_default().push(i);
                }
            }
            BuildingKind::PowerPlant => {
                for &(nid, nf) in &ep_nets[i] {
                    if nf == NetFluid::Typed(FluidKind::Brine) {
                        net_has_producer.insert((nid, FluidKind::Brine), true);
                    }
                }
            }
            BuildingKind::OilRefinery => {
                for &(nid, nf) in &ep_nets[i] {
                    net_to_refineries.entry(nid).or_default().push(i);
                    if nf == NetFluid::Typed(FluidKind::Diesel) {
                        net_has_producer.insert((nid, FluidKind::Diesel), true);
                    }
                }
            }
            BuildingKind::ChemicalPlant => {
                for &(nid, nf) in &ep_nets[i] {
                    net_to_chem_plants.entry(nid).or_default().push(i);
                    if let Some(out_f) = ep.output_fluid
                        && nf == NetFluid::Typed(out_f)
                    {
                        net_has_producer.insert((nid, out_f), true);
                    }
                }
            }
            BuildingKind::Factory => {
                for &(nid, _) in &ep_nets[i] {
                    net_to_factories.entry(nid).or_default().push(i);
                }
            }
            BuildingKind::Pumpjack => {
                if ep.active_pumpjack {
                    for &(nid, nf) in &ep_nets[i] {
                        if nf == NetFluid::Typed(FluidKind::CrudeOil) {
                            net_has_producer.insert((nid, FluidKind::CrudeOil), true);
                        }
                    }
                }
            }
            BuildingKind::WaterPump if ep.active_water_pump => {
                for &(nid, nf) in &ep_nets[i] {
                    if nf == NetFluid::Typed(FluidKind::Water) {
                        net_has_producer.insert((nid, FluidKind::Water), true);
                    }
                }
            }
            BuildingKind::FuelingStation => {
                for &(nid, _) in &ep_nets[i] {
                    net_to_fueling_stations.entry(nid).or_default().push(i);
                }
            }
            _ => {}
        }
    }

    // Track which networks have active fluid presence for rendering
    let mut active_net_fluids: HashMap<usize, FluidKind> = HashMap::new();
    for (&nid, &nf) in &topo.net_fluid {
        if let NetFluid::Typed(f) = nf {
            // Pressurized if it has an active producer OR a non-empty StorageTank
            let has_prod = net_has_producer.get(&(nid, f)).copied().unwrap_or(false);
            let has_tank_stock = net_to_tanks.get(&nid).is_some_and(|tlist| {
                tlist.iter().any(|&ti| {
                    bldgs_q
                        .get(endpoints[ti].entity)
                        .ok()
                        .and_then(|row| row.9.2)
                        .is_some_and(|fs| fs.amount_of(f) > FLUID_EMPTY_EPS)
                })
            });
            if has_prod || has_tank_stock {
                active_net_fluids.insert(nid, f);
            }
        }
    }

    // 2. Update StorageTankState metadata (producer_fed + connected_network_id)
    for &ti in &tank_indices {
        let ep = &endpoints[ti];
        let mut prod_fed = false;
        let mut primary_net = 0usize;
        let tank_fluid = bldgs_q
            .get(ep.entity)
            .ok()
            .and_then(|row| row.9.2)
            .and_then(|fs| fs.bound_fluid());
        for &(nid, nf) in &ep_nets[ti] {
            if let NetFluid::Typed(f) = nf {
                if primary_net == 0 {
                    primary_net = nid;
                }
                if tank_fluid.is_none_or(|tf| tf == f)
                    && net_has_producer.get(&(nid, f)).copied().unwrap_or(false)
                {
                    prod_fed = true;
                }
            }
        }
        // Also check direct adjacency to producers
        if !prod_fed {
            for other in &endpoints {
                if other.faction != ep.faction || other.entity == ep.entity {
                    continue;
                }
                if !PipeTopology::cells_touch_any(&ep.cells, &other.cells) {
                    continue;
                }
                let direct_prod = match other.kind {
                    BuildingKind::Pumpjack if other.active_pumpjack => Some(FluidKind::CrudeOil),
                    BuildingKind::WaterPump if other.active_water_pump => Some(FluidKind::Water),
                    BuildingKind::PowerPlant => Some(FluidKind::Brine),
                    BuildingKind::OilRefinery => Some(FluidKind::Diesel),
                    BuildingKind::ChemicalPlant => other.output_fluid,
                    _ => None,
                };
                if let Some(df) = direct_prod
                    && tank_fluid.is_none_or(|tf| tf == df)
                {
                    prod_fed = true;
                    break;
                }
            }
        }
        if let Ok(mut row) = bldgs_q.get_mut(ep.entity) {
            let is_infinite = row.9.2.as_ref().is_some_and(|f| f.infinite_supply);
            if let Some(ref mut st) = row.9.3 {
                st.producer_fed = prod_fed || is_infinite;
                st.connected_network_id = primary_net;
            }
        }
    }

    // 3. Pumpjacks extract CrudeOil -> connected CrudeOil StorageTanks & OilRefineries
    for (i, ep) in endpoints.iter().enumerate() {
        if ep.kind != BuildingKind::Pumpjack {
            continue;
        }
        let Ok(row) = bldgs_q.get(ep.entity) else {
            continue;
        };
        let mult = building_prod_mult(row.4, row.5, &cfg);
        let cell = row.9.1.map(|p| p.cell).unwrap_or(ep.cells[0]);
        let res_id = row
            .9
            .1
            .map(|p| p.reservoir_id)
            .filter(|&id| id != 0)
            .or_else(|| oil_well_cells.get(&cell).copied())
            .unwrap_or(0);
        let rem_oil = if res_id != 0 {
            oil_reservoirs
                .get(res_id)
                .map(|r| r.remaining)
                .unwrap_or(0.0)
        } else {
            0.0
        };
        let has_oil = res_id != 0 && rem_oil > FLUID_EMPTY_EPS;

        let mut pumped = 0.0_f32;
        if has_oil && mult > 0.0 && dt > 0.0 {
            let max_pull = (cfg.buildings.pumpjack.pump_rate * mult * dt).min(rem_oil);
            let mut budget = max_pull;

            // Collect reachable CrudeOil sinks: OilRefineries first, then StorageTanks
            let mut ref_targets: Vec<Entity> = Vec::new();
            let mut tank_targets: Vec<Entity> = Vec::new();
            for &(nid, nf) in &ep_nets[i] {
                if nf != NetFluid::Typed(FluidKind::CrudeOil) {
                    continue;
                }
                if let Some(rlist) = net_to_refineries.get(&nid) {
                    for &ri in rlist {
                        let re = endpoints[ri].entity;
                        if !ref_targets.contains(&re) {
                            ref_targets.push(re);
                        }
                    }
                }
                if let Some(tlist) = net_to_tanks.get(&nid) {
                    for &ti in tlist {
                        let te = endpoints[ti].entity;
                        if !tank_targets.contains(&te) {
                            tank_targets.push(te);
                        }
                    }
                }
            }
            // Direct adjacency
            for other in &endpoints {
                if other.faction != ep.faction || other.entity == ep.entity {
                    continue;
                }
                if !PipeTopology::cells_touch_any(&ep.cells, &other.cells) {
                    continue;
                }
                if other.kind == BuildingKind::OilRefinery && !ref_targets.contains(&other.entity) {
                    ref_targets.push(other.entity);
                } else if other.kind == BuildingKind::StorageTank
                    && !tank_targets.contains(&other.entity)
                {
                    tank_targets.push(other.entity);
                }
            }

            for re in ref_targets {
                if budget <= 0.0001 {
                    break;
                }
                if let Ok(mut rrow) = bldgs_q.get_mut(re)
                    && let Some(ref mut ref_state) = rrow.9.4
                {
                    let space = ref_state.crude_free_space();
                    let want = budget.min(space);
                    if want > 0.0001 {
                        let got = oil_reservoirs.extract(res_id, want);
                        let added = ref_state.add_crude(got);
                        budget = (budget - added).max(0.0);
                        pumped += added;
                    }
                }
            }
            for te in tank_targets {
                if budget <= 0.0001 {
                    break;
                }
                if let Ok(mut trow) = bldgs_q.get_mut(te)
                    && let Some(ref mut fs) = trow.9.2
                {
                    let space = fs.free_space_for(FluidKind::CrudeOil);
                    let want = budget.min(space);
                    if want > 0.0001 {
                        let got = oil_reservoirs.extract(res_id, want);
                        let added = fs.add(FluidKind::CrudeOil, got);
                        budget = (budget - added).max(0.0);
                        pumped += added;
                    }
                }
            }
        }

        if let Ok(mut row) = bldgs_q.get_mut(ep.entity)
            && let Some(ref mut pj) = row.9.1
        {
            if res_id != 0 {
                pj.reservoir_id = res_id;
            }
            pj.has_oil = has_oil;
            pj.last_pumped_rate = if dt > 0.0 { pumped / dt } else { 0.0 };
        }
    }

    // 4. WaterPumps supply Water -> connected ChemicalPlants & Water StorageTanks
    for (i, ep) in endpoints.iter().enumerate() {
        if ep.kind != BuildingKind::WaterPump || !ep.active_water_pump || dt <= 0.0 {
            continue;
        }
        let Ok(row) = bldgs_q.get(ep.entity) else {
            continue;
        };
        let Some(wp) = row.9.0 else {
            continue;
        };
        let body_id = wp.body_id;
        let dmg_mult = if row.4.tier(&cfg.health) == DamageTier::Heavy {
            cfg.health.building_heavy_damage_prod_mult
        } else {
            1.0
        };
        let used_rate = wp.last_pumped_rate;
        let rem_rate = (cfg.buildings.water_pump.pump_rate * dmg_mult - used_rate).max(0.0);
        let body_rem = water_bodies
            .get(body_id)
            .map(|b| b.remaining)
            .unwrap_or(0.0);
        let mut budget = (rem_rate * dt).min(body_rem);
        if budget <= 0.0001 {
            continue;
        }

        let mut chem_targets: Vec<Entity> = Vec::new();
        let mut tank_targets: Vec<Entity> = Vec::new();
        for &(nid, nf) in &ep_nets[i] {
            if nf != NetFluid::Typed(FluidKind::Water) {
                continue;
            }
            if let Some(clist) = net_to_chem_plants.get(&nid) {
                for &ci in clist {
                    let ce = endpoints[ci].entity;
                    if !chem_targets.contains(&ce) {
                        chem_targets.push(ce);
                    }
                }
            }
            if let Some(tlist) = net_to_tanks.get(&nid) {
                for &ti in tlist {
                    let te = endpoints[ti].entity;
                    if !tank_targets.contains(&te) {
                        tank_targets.push(te);
                    }
                }
            }
        }
        for other in &endpoints {
            if other.faction != ep.faction || other.entity == ep.entity {
                continue;
            }
            if !PipeTopology::cells_touch_any(&ep.cells, &other.cells) {
                continue;
            }
            if other.kind == BuildingKind::ChemicalPlant && !chem_targets.contains(&other.entity) {
                chem_targets.push(other.entity);
            } else if other.kind == BuildingKind::StorageTank
                && !tank_targets.contains(&other.entity)
            {
                tank_targets.push(other.entity);
            }
        }

        let mut extra_pumped = 0.0_f32;
        for ce in chem_targets {
            if budget <= 0.0001 {
                break;
            }
            if let Ok(mut crow) = bldgs_q.get_mut(ce)
                && let Some(ref mut cs) = crow.9.5
                && cs
                    .effective_recipe()
                    .is_some_and(|r| r.requires_fluid(FluidKind::Water))
            {
                let want = budget.min(cs.fluid_in_free_space(FluidKind::Water));
                if want > 0.0001 {
                    let got = water_bodies.drain(body_id, want);
                    let added = cs.add_fluid_in(FluidKind::Water, got);
                    budget = (budget - added).max(0.0);
                    extra_pumped += added;
                }
            }
        }
        for te in tank_targets {
            if budget <= 0.0001 {
                break;
            }
            if let Ok(mut trow) = bldgs_q.get_mut(te)
                && let Some(ref mut fs) = trow.9.2
            {
                let want = budget.min(fs.free_space_for(FluidKind::Water));
                if want > 0.0001 {
                    let got = water_bodies.drain(body_id, want);
                    let added = fs.add(FluidKind::Water, got);
                    budget = (budget - added).max(0.0);
                    extra_pumped += added;
                }
            }
        }

        if extra_pumped > 0.0
            && let Ok(mut row) = bldgs_q.get_mut(ep.entity)
            && let Some(ref mut wp) = row.9.0
        {
            wp.last_pumped_rate += extra_pumped / dt;
        }
    }

    // 5. Storage Tanks feed connected fluid consumers (CrudeOil -> OilRefinery, Water -> ChemicalPlant,
    //    SulfuricAcid -> Factory producing BatteryPack)
    if dt > 0.0 {
        let tank_rate = cfg.buildings.storage_tank.pump_rate.max(10.0) * dt;
        for &ti in &tank_indices {
            let ep = &endpoints[ti];
            let Some((tank_fluid, mut avail)) = bldgs_q
                .get(ep.entity)
                .ok()
                .and_then(|row| row.9.2)
                .and_then(|fs| fs.fluid.map(|f| (f, fs.amount)))
            else {
                continue;
            };
            if avail <= FLUID_EMPTY_EPS {
                continue;
            }
            let mut budget = avail.min(tank_rate);
            let mut total_sent = 0.0_f32;

            let mut target_entities: Vec<(Entity, BuildingKind)> = Vec::new();
            for &(nid, nf) in &ep_nets[ti] {
                if nf != NetFluid::Typed(tank_fluid) {
                    continue;
                }
                match tank_fluid {
                    FluidKind::CrudeOil => {
                        if let Some(rlist) = net_to_refineries.get(&nid) {
                            for &ri in rlist {
                                let re = endpoints[ri].entity;
                                if !target_entities.iter().any(|&(e, _)| e == re) {
                                    target_entities.push((re, BuildingKind::OilRefinery));
                                }
                            }
                        }
                    }
                    FluidKind::Water
                    | FluidKind::Brine
                    | FluidKind::Ammonia
                    | FluidKind::NitricAcid => {
                        if let Some(clist) = net_to_chem_plants.get(&nid) {
                            for &ci in clist {
                                let ce = endpoints[ci].entity;
                                if !target_entities.iter().any(|&(e, _)| e == ce) {
                                    target_entities.push((ce, BuildingKind::ChemicalPlant));
                                }
                            }
                        }
                    }
                    FluidKind::SulfuricAcid => {
                        if let Some(clist) = net_to_chem_plants.get(&nid) {
                            for &ci in clist {
                                let ce = endpoints[ci].entity;
                                if !target_entities.iter().any(|&(e, _)| e == ce) {
                                    target_entities.push((ce, BuildingKind::ChemicalPlant));
                                }
                            }
                        }
                        if let Some(flist) = net_to_factories.get(&nid) {
                            for &fi in flist {
                                let fe = endpoints[fi].entity;
                                if !target_entities.iter().any(|&(e, _)| e == fe) {
                                    target_entities.push((fe, BuildingKind::Factory));
                                }
                            }
                        }
                    }
                    FluidKind::Diesel => {
                        if let Some(fslist) = net_to_fueling_stations.get(&nid) {
                            for &fsi in fslist {
                                let fse = endpoints[fsi].entity;
                                if !target_entities.iter().any(|&(e, _)| e == fse) {
                                    target_entities.push((fse, BuildingKind::FuelingStation));
                                }
                            }
                        }
                        if let Some(flist) = net_to_factories.get(&nid) {
                            for &fi in flist {
                                let fe = endpoints[fi].entity;
                                if !target_entities.iter().any(|&(e, _)| e == fe) {
                                    target_entities.push((fe, BuildingKind::Factory));
                                }
                            }
                        }
                    }
                }
            }
            // Direct adjacency
            for other in &endpoints {
                if other.faction != ep.faction || other.entity == ep.entity {
                    continue;
                }
                if !PipeTopology::cells_touch_any(&ep.cells, &other.cells) {
                    continue;
                }
                let matches_consumer = (tank_fluid == FluidKind::CrudeOil
                    && other.kind == BuildingKind::OilRefinery)
                    || (matches!(
                        tank_fluid,
                        FluidKind::Water
                            | FluidKind::Brine
                            | FluidKind::SulfuricAcid
                            | FluidKind::Ammonia
                            | FluidKind::NitricAcid
                    ) && other.kind == BuildingKind::ChemicalPlant)
                    || (tank_fluid == FluidKind::SulfuricAcid
                        && other.kind == BuildingKind::Factory)
                    || (tank_fluid == FluidKind::Diesel
                        && matches!(
                            other.kind,
                            BuildingKind::FuelingStation | BuildingKind::Factory
                        ));
                if matches_consumer && !target_entities.iter().any(|&(e, _)| e == other.entity) {
                    target_entities.push((other.entity, other.kind));
                }
            }

            for (te, tkind) in target_entities {
                if budget <= 0.0001 {
                    break;
                }
                if let Ok(mut trow) = bldgs_q.get_mut(te) {
                    let added = match tkind {
                        BuildingKind::OilRefinery => trow
                            .9
                            .4
                            .as_mut()
                            .map(|rs| rs.add_crude(budget))
                            .unwrap_or(0.0),
                        BuildingKind::ChemicalPlant => trow
                            .9
                            .5
                            .as_mut()
                            .filter(|cs| {
                                cs.effective_recipe()
                                    .is_some_and(|r| r.requires_fluid(tank_fluid))
                            })
                            .map(|cs| cs.add_fluid_in(tank_fluid, budget))
                            .unwrap_or(0.0),
                        BuildingKind::FuelingStation => {
                            let step =
                                budget.min(cfg.buildings.fueling_station.pump_rate.max(10.0) * dt);
                            trow.9
                                .2
                                .as_mut()
                                .map(|fs| fs.add(FluidKind::Diesel, step))
                                .unwrap_or(0.0)
                        }
                        BuildingKind::Factory => {
                            let wants_fluid = trow
                                .9
                                .6
                                .and_then(|f| f.effective_recipe())
                                .and_then(|r| r.required_fluid(&cfg))
                                .is_some_and(|(fk, _)| fk == tank_fluid);
                            if wants_fluid {
                                trow.9
                                    .2
                                    .as_mut()
                                    .map(|fs| fs.add(tank_fluid, budget))
                                    .unwrap_or(0.0)
                            } else {
                                0.0
                            }
                        }
                        _ => 0.0,
                    };
                    if added > 0.0 {
                        budget = (budget - added).max(0.0);
                        avail = (avail - added).max(0.0);
                        total_sent += added;
                    }
                }
            }

            if total_sent > 0.0
                && let Ok(mut row) = bldgs_q.get_mut(ep.entity)
                && let Some(ref mut fs) = row.9.2
            {
                fs.take(tank_fluid, total_sent);
            }
        }
    }

    // 6. Oil Refineries: update connectivity flags & pump Diesel output into connected Storage Tanks
    for (i, ep) in endpoints.iter().enumerate() {
        if ep.kind != BuildingKind::OilRefinery {
            continue;
        }
        let mut crude_connected = false;
        let mut crude_net_id = 0usize;
        let mut diesel_tanks: Vec<Entity> = Vec::new();
        for &(nid, nf) in &ep_nets[i] {
            if nf == NetFluid::Typed(FluidKind::CrudeOil) {
                if active_net_fluids.get(&nid) == Some(&FluidKind::CrudeOil) {
                    crude_connected = true;
                }
                if crude_net_id == 0 {
                    crude_net_id = nid;
                }
            } else if nf == NetFluid::Typed(FluidKind::Diesel)
                && let Some(tlist) = net_to_tanks.get(&nid)
            {
                for &ti in tlist {
                    let te = endpoints[ti].entity;
                    if !diesel_tanks.contains(&te) {
                        diesel_tanks.push(te);
                    }
                }
            }
        }
        // Check direct adjacency for CrudeOil source or Diesel StorageTank
        for other in &endpoints {
            if other.faction != ep.faction || other.entity == ep.entity {
                continue;
            }
            if !PipeTopology::cells_touch_any(&ep.cells, &other.cells) {
                continue;
            }
            if other.kind == BuildingKind::Pumpjack && other.active_pumpjack {
                crude_connected = true;
            } else if other.kind == BuildingKind::StorageTank {
                if other.bound_fluid == Some(FluidKind::CrudeOil) {
                    crude_connected = true;
                } else if (other.bound_fluid.is_none()
                    || other.bound_fluid == Some(FluidKind::Diesel))
                    && !diesel_tanks.contains(&other.entity)
                {
                    diesel_tanks.push(other.entity);
                }
            }
        }
        // Filter diesel_tanks to tanks that actually accept Diesel
        let mut valid_diesel_tanks: Vec<Entity> = Vec::new();
        for te in diesel_tanks {
            if let Ok(trow) = bldgs_q.get(te)
                && trow.9.2.is_some_and(|fs| fs.accepts(FluidKind::Diesel))
            {
                valid_diesel_tanks.push(te);
            }
        }

        let mut diesel_to_send = if dt > 0.0 {
            bldgs_q
                .get(ep.entity)
                .ok()
                .and_then(|r| r.9.4)
                .map(|rs| {
                    rs.diesel_out
                        .min(cfg.buildings.oil_refinery.pump_rate.max(10.0) * dt)
                })
                .unwrap_or(0.0)
        } else {
            0.0
        };
        let mut diesel_sent = 0.0_f32;
        for &te in &valid_diesel_tanks {
            if diesel_to_send <= 0.0001 {
                break;
            }
            if let Ok(mut trow) = bldgs_q.get_mut(te)
                && let Some(ref mut fs) = trow.9.2
            {
                let added = fs.add(FluidKind::Diesel, diesel_to_send);
                diesel_to_send = (diesel_to_send - added).max(0.0);
                diesel_sent += added;
            }
        }

        if let Ok(mut row) = bldgs_q.get_mut(ep.entity)
            && let Some(ref mut rs) = row.9.4
        {
            rs.crude_pipe_connected = crude_connected;
            rs.crude_network_id = crude_net_id;
            rs.diesel_pipe_connected = !valid_diesel_tanks.is_empty();
            if diesel_sent > 0.0 {
                rs.take_diesel(diesel_sent);
            }
        }
    }

    // 6b. Power Plants: pump Brine byproduct out via connected Pipes (or direct adjacency) into Storage Tanks
    for (i, ep) in endpoints.iter().enumerate() {
        if ep.kind != BuildingKind::PowerPlant {
            continue;
        }
        let mut brine_tanks: Vec<Entity> = Vec::new();
        for &(nid, nf) in &ep_nets[i] {
            if nf == NetFluid::Typed(FluidKind::Brine)
                && let Some(tlist) = net_to_tanks.get(&nid)
            {
                for &ti in tlist {
                    let te = endpoints[ti].entity;
                    if !brine_tanks.contains(&te) {
                        brine_tanks.push(te);
                    }
                }
            }
        }
        for other in &endpoints {
            if other.faction != ep.faction || other.entity == ep.entity {
                continue;
            }
            if !PipeTopology::cells_touch_any(&ep.cells, &other.cells) {
                continue;
            }
            if other.kind == BuildingKind::StorageTank
                && (other.bound_fluid.is_none() || other.bound_fluid == Some(FluidKind::Brine))
                && !brine_tanks.contains(&other.entity)
            {
                brine_tanks.push(other.entity);
            }
        }
        let mut valid_brine_tanks: Vec<Entity> = Vec::new();
        for te in brine_tanks {
            if let Ok(trow) = bldgs_q.get(te)
                && trow.9.2.is_some_and(|fs| fs.accepts(FluidKind::Brine))
            {
                valid_brine_tanks.push(te);
            }
        }
        let mut brine_to_send = if dt > 0.0 {
            bldgs_q
                .get(ep.entity)
                .ok()
                .and_then(|r| r.9.8)
                .map(|ps| {
                    ps.brine_out
                        .min(cfg.buildings.power_plant.pump_rate.max(10.0) * dt)
                })
                .unwrap_or(0.0)
        } else {
            0.0
        };
        let mut brine_sent = 0.0_f32;
        for &te in &valid_brine_tanks {
            if brine_to_send <= 0.0001 {
                break;
            }
            if let Ok(mut trow) = bldgs_q.get_mut(te)
                && let Some(ref mut fs) = trow.9.2
            {
                let added = fs.add(FluidKind::Brine, brine_to_send);
                brine_to_send = (brine_to_send - added).max(0.0);
                brine_sent += added;
            }
        }
        if let Ok(mut row) = bldgs_q.get_mut(ep.entity)
            && let Some(ref mut ps) = row.9.8
        {
            ps.brine_pipe_connected = !valid_brine_tanks.is_empty();
            if brine_sent > 0.0 {
                ps.take_brine(brine_sent);
            }
        }
    }

    // 7. Chemical Plants: update multi-fluid input/output connectivity & pump fluid output into connected Storage Tanks
    for (i, ep) in endpoints.iter().enumerate() {
        if ep.kind != BuildingKind::ChemicalPlant {
            continue;
        }
        let recipe_opt = bldgs_q
            .get(ep.entity)
            .ok()
            .and_then(|r| r.9.5)
            .and_then(|cs| cs.effective_recipe());
        let out_fluid = ep.output_fluid;
        let mut in_connected = [false; FluidKind::COUNT];
        let mut in_net_ids = [0usize; FluidKind::COUNT];
        let mut out_tanks: Vec<Entity> = Vec::new();
        for &(nid, nf) in &ep_nets[i] {
            if let NetFluid::Typed(fk) = nf {
                if recipe_opt.is_some_and(|r| r.requires_fluid(fk)) {
                    if in_net_ids[fk.index()] == 0 {
                        in_net_ids[fk.index()] = nid;
                    }
                    if active_net_fluids.get(&nid) == Some(&fk) {
                        in_connected[fk.index()] = true;
                    }
                }
                if out_fluid == Some(fk)
                    && let Some(tlist) = net_to_tanks.get(&nid)
                {
                    for &ti in tlist {
                        let te = endpoints[ti].entity;
                        if !out_tanks.contains(&te) {
                            out_tanks.push(te);
                        }
                    }
                }
            }
        }
        for other in &endpoints {
            if other.faction != ep.faction || other.entity == ep.entity {
                continue;
            }
            if !PipeTopology::cells_touch_any(&ep.cells, &other.cells) {
                continue;
            }
            if other.kind == BuildingKind::WaterPump && other.active_water_pump {
                in_connected[FluidKind::Water.index()] = true;
            } else if other.kind == BuildingKind::PowerPlant {
                in_connected[FluidKind::Brine.index()] = true;
            } else if other.kind == BuildingKind::StorageTank {
                if let Some(bf) = other.bound_fluid
                    && recipe_opt.is_some_and(|r| r.requires_fluid(bf))
                {
                    in_connected[bf.index()] = true;
                }
                if let Some(of) = out_fluid
                    && (other.bound_fluid.is_none() || other.bound_fluid == Some(of))
                    && !out_tanks.contains(&other.entity)
                {
                    out_tanks.push(other.entity);
                }
            }
        }

        let mut valid_out_tanks: Vec<Entity> = Vec::new();
        if let Some(of) = out_fluid {
            for te in out_tanks {
                if let Ok(trow) = bldgs_q.get(te)
                    && trow.9.2.is_some_and(|fs| fs.accepts(of))
                {
                    valid_out_tanks.push(te);
                }
            }
        }

        let mut out_sent = 0.0_f32;
        if let Some(of) = out_fluid
            && dt > 0.0
        {
            let mut to_send = bldgs_q
                .get(ep.entity)
                .ok()
                .and_then(|r| r.9.5)
                .map(|cs| {
                    cs.fluid_out
                        .min(cfg.buildings.chemical_plant.pump_rate.max(10.0) * dt)
                })
                .unwrap_or(0.0);
            for &te in &valid_out_tanks {
                if to_send <= 0.0001 {
                    break;
                }
                if let Ok(mut trow) = bldgs_q.get_mut(te)
                    && let Some(ref mut fs) = trow.9.2
                {
                    let added = fs.add(of, to_send);
                    to_send = (to_send - added).max(0.0);
                    out_sent += added;
                }
            }
        }

        if let Ok(mut row) = bldgs_q.get_mut(ep.entity)
            && let Some(ref mut cs) = row.9.5
        {
            cs.input_pipes_connected = in_connected;
            cs.input_network_ids = in_net_ids;
            cs.output_pipe_connected = !valid_out_tanks.is_empty();
            if out_sent > 0.0 {
                cs.take_fluid_out(out_sent);
            }
        }
    }

    // 7b. Fueling Stations: update Diesel pipe connectivity metadata
    for (i, ep) in endpoints.iter().enumerate() {
        if ep.kind != BuildingKind::FuelingStation {
            continue;
        }
        let mut diesel_connected = false;
        let mut diesel_net_id = 0usize;
        for &(nid, nf) in &ep_nets[i] {
            if nf == NetFluid::Typed(FluidKind::Diesel) {
                if diesel_net_id == 0 {
                    diesel_net_id = nid;
                }
                if active_net_fluids.get(&nid) == Some(&FluidKind::Diesel)
                    || net_to_tanks
                        .get(&nid)
                        .is_some_and(|tlist| !tlist.is_empty())
                {
                    diesel_connected = true;
                }
            }
        }
        for other in &endpoints {
            if other.faction != ep.faction || other.entity == ep.entity {
                continue;
            }
            if !PipeTopology::cells_touch_any(&ep.cells, &other.cells) {
                continue;
            }
            if (other.kind == BuildingKind::StorageTank
                && other.bound_fluid == Some(FluidKind::Diesel))
                || other.kind == BuildingKind::OilRefinery
            {
                diesel_connected = true;
            }
        }
        if let Ok(mut row) = bldgs_q.get_mut(ep.entity)
            && let Some(ref mut fst) = row.9.7
        {
            fst.diesel_pipe_connected = diesel_connected;
            fst.diesel_network_id = diesel_net_id;
        }
    }

    // 8. Publish PipeNetworkState for crisp fluid-colored pipe rendering & selection panel
    pipe_net.pressurized_cells.clear();
    pipe_net.cell_fluids.clear();
    pipe_net.conflicted_cells.clear();
    for (&(_faction, cell), &nid) in &topo.pipe_cells {
        match topo.net_fluid.get(&nid).copied().unwrap_or(NetFluid::Empty) {
            NetFluid::Conflict => {
                pipe_net.conflicted_cells.insert(cell);
            }
            NetFluid::Typed(f) => {
                if active_net_fluids.contains_key(&nid) {
                    pipe_net.pressurized_cells.insert(cell);
                    pipe_net.cell_fluids.insert(cell, f);
                } else {
                    // Also record typed (connected) fluid even before stock builds up so pipes show fluid color
                    pipe_net.cell_fluids.insert(cell, f);
                }
            }
            NetFluid::Empty => {}
        }
    }
}

type FuelingStationQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static Health,
        &'static mut FluidStorage,
        &'static mut FuelingStationState,
    ),
    (Without<Drone>, Without<DemolitionOrder>),
>;

type FuelingDroneQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static Health,
        &'static mut Fuel,
        &'static MovementFlag,
    ),
    (Without<Building>, Without<CarriedBy>),
>;

/// Refuels up to 4 Diesel-powered drones (Support or Combat) simultaneously across the 4
/// traversable refueling bays of each `BuildingKind::FuelingStation`.
pub fn update_fueling_stations(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    perf: Option<Res<PerfCollector>>,
    mut stations_q: FuelingStationQuery,
    mut drones_q: FuelingDroneQuery,
) {
    let _perf = perf.as_deref().map(|p| p.scope(PerfScope::SimBuildings));
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    let bay_r = cfg.map.build_grid_size * 0.55;
    let base_rate = cfg.buildings.fueling_station.transfer_rate.max(1.0);

    for (sfaction, bldg, stf, shealth, mut fluid, mut state) in stations_q.iter_mut() {
        if bldg.kind != BuildingKind::FuelingStation || shealth.is_destroyed() {
            continue;
        }
        let dmg_mult = if shealth.tier(&cfg.health) == DamageTier::Heavy {
            cfg.health.building_heavy_damage_prod_mult
        } else {
            1.0
        };
        let rate = base_rate * dmg_mult;
        let bays = BuildingKind::fueling_bay_slots(stf.translation.truncate(), &cfg);
        state.slots = [None; BuildingKind::FUELING_BAY_COUNT];
        state.active_refueling = 0;

        let mut claimed_here: Vec<Entity> = Vec::with_capacity(BuildingKind::FUELING_BAY_COUNT);
        for (bay_idx, &bay_pos) in bays.iter().enumerate() {
            let best_drone = drones_q
                .iter()
                .filter(|(de, df, d, dtf, dh, _, _)| {
                    *df == sfaction
                        && d.kind.uses_diesel()
                        && !dh.is_destroyed()
                        && !claimed_here.contains(de)
                        && dtf.translation.truncate().distance(bay_pos) <= bay_r
                })
                .min_by(|a, b| {
                    a.3.translation
                        .truncate()
                        .distance(bay_pos)
                        .total_cmp(&b.3.translation.truncate().distance(bay_pos))
                })
                .map(|(de, ..)| de);

            let Some(de) = best_drone else {
                continue;
            };
            claimed_here.push(de);
            state.slots[bay_idx] = Some(de);

            if let Ok((_, _, drone, _, _, mut fuel, moved)) = drones_q.get_mut(de) {
                if drone.kind.is_combat() && moved.is_moving() {
                    continue;
                }
                let need = (fuel.max - fuel.current).max(0.0);
                if need <= 0.05 || fluid.amount_of(FluidKind::Diesel) <= 0.001 {
                    continue;
                }
                let want = (rate * dt).min(need);
                let taken = fluid.take(FluidKind::Diesel, want);
                if taken > 0.0 {
                    fuel.current = (fuel.current + taken).min(fuel.max);
                    state.active_refueling += 1;
                }
            }
        }
    }
}
