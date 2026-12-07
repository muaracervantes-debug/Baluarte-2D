//! Horde movement built around shared flow fields rather than per-zombie pathfinding.
//!
//! Zombies are stored in dense arrays and partitioned into small contiguous hordes.
//! Every horde currently shares the player's destination, so the whole crowd uses
//! one cached reverse-Dijkstra flow field. Distance-based simulation LOD reduces
//! steering/separation/collision frequency for distant zombies while preserving
//! continuous movement. A spatial hash bounds local neighbor queries.

use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap, HashSet, TryReserveError, VecDeque},
    time::Instant,
};

use glam::Vec2;
use rayon::prelude::*;
use serde::Serialize;

pub const NAV_CELL_WORLD_SIZE: f32 = 32.0;
const NAV_CELL_SIZE: f32 = NAV_CELL_WORLD_SIZE;
const FLOW_FIELD_RADIUS: i32 = 48;
const FLOW_FIELD_WIDTH: usize = (FLOW_FIELD_RADIUS as usize) * 2 + 1;
const FLOW_FIELD_AREA: usize = FLOW_FIELD_WIDTH * FLOW_FIELD_WIDTH;
// Reuse one destination field while the player moves inside an 8x8-cell sector.
const FLOW_TARGET_SECTOR_SIZE: i32 = 8;
const FLOW_FIELD_CACHE_CAPACITY: usize = 4;
// The measured many-portals scenario needs 106 fields at once; retain headroom.
pub const PORTAL_FLOW_FIELD_CACHE_CAPACITY: usize = 128;
const DIRECT_TARGET_STEERING_RADIUS: f32 = NAV_CELL_SIZE * 1.5;

const HORDE_MAX_SIZE: usize = 50;
// Small crowds stay on the main thread to avoid parallel scheduling overhead.
pub const DEFAULT_PARALLEL_MIN_ZOMBIES: usize = 2_048;
const DEBUG_WAVE_SIZE: usize = 1_000;
const ZOMBIE_SPEED: f32 = 82.0;

// Simulation LOD: close zombies receive full 20 Hz steering and collision;
// medium zombies update that expensive logic at 10 Hz; distant zombies at 4 Hz.
const NEAR_SIMULATION_RADIUS: f32 = 384.0;
const MEDIUM_SIMULATION_RADIUS: f32 = 1_536.0;
const MEDIUM_UPDATE_INTERVAL: u64 = 2;
const FAR_UPDATE_INTERVAL: u64 = 5;

const SPATIAL_CELL_SIZE: f32 = 32.0;
const SEPARATION_RADIUS: f32 = 22.0;
const MAX_SEPARATION_NEIGHBORS: usize = 12;
const MAX_COLLISION_NEIGHBORS: usize = 8;
const COLLISION_DIAMETER: f32 = 12.0;
const MAX_COLLISION_CORRECTION: f32 = 8.0;
const SEPARATION_WEIGHT: f32 = 2.0;

const MAX_BEHAVIOR_NEIGHBORS: usize = 16;
/// Hard upper bound on bucket entries inspected by each local crowd query.
pub const MAX_NEIGHBOR_CANDIDATES_PER_BUCKET: usize = 8;

/// Selects when local separation steering is allowed to influence movement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SeparationMode {
    /// Existing behavior: consider nearby zombies throughout the configured radius.
    Continuous,
    /// Only steer away from zombies closer than the collision diameter.
    OverlapOnly,
    /// Do not apply separation steering.
    Disabled,
}

/// Experimental crowd solvers used only by the independent behavior benchmark.
/// The production default remains the original steering + positional correction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CrowdSolver {
    Steering,
    Pbd,
    Sph,
    PbdSph,
    OrcaInspired,
    OrcaRvo2,
    DensityPressure,
    AggregateDynamics,
    ContinuumCongestion,
    AggregateUic,
    /// Solid-body crowd: no steering repulsion, only iterative positional contact constraints.
    HardBody,
}

#[derive(Debug, Clone, Copy)]
struct OrcaLine {
    point: Vec2,
    direction: Vec2,
}

/// One occupied cell in the coarse aggregate crowd grid. Pressure is unilateral:
/// it can resist compression, but never attracts agents. This is a UIC-inspired
/// grid projection, not a full reproduction of the original academic solver.
#[derive(Debug, Clone, Copy, Default)]
struct AggregateUicCell {
    mean_velocity: Vec2,
    pressure_source: f32,
    pressure: f32,
    pressure_gradient: Vec2,
}

/// Runtime-tunable local crowd behavior. Production defaults preserve the existing
/// movement constants; the independent crowd-behavior benchmark overrides these
/// values per fresh simulation without changing the game's F6-F9 benchmarks.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct CrowdBehaviorConfig {
    pub solver: CrowdSolver,
    pub pbd_iterations: usize,
    pub sph_pressure: f32,
    pub sph_viscosity: f32,
    pub orca_horizon_seconds: f32,
    pub aggregate_alignment: f32,
    pub aggregate_pressure: f32,
    pub continuum_density_weight: f32,
    /// Maximum zombies per 32x32 aggregate cell before pressure is generated.
    pub uic_max_density: f32,
    /// Jacobi relaxation passes for the unilateral aggregate pressure field.
    pub uic_pressure_iterations: usize,
    /// Converts the pressure gradient into a velocity correction.
    pub uic_pressure_strength: f32,
    pub separation_mode: SeparationMode,
    pub separation_radius: f32,
    pub separation_weight: f32,
    pub max_separation_neighbors: usize,
    /// Benchmark-only option: inspect every entity in nearby buckets for separation.
    /// Disabled in production because dense buckets can make the query quadratic.
    pub exhaustive_separation_search: bool,
    /// Uses penetration-only, magnitude-preserving separation with temporal smoothing.
    pub soft_separation: bool,
    /// Penetration smaller than this amount is ignored by soft separation.
    pub separation_dead_zone: f32,
    /// Time constant (seconds) for smoothing the separation response.
    pub separation_smoothing: f32,
    /// Legacy combined switch retained for the existing behavior benchmark.
    pub stuck_sleep_enabled: bool,
    /// Detect persistently blocked zombies without putting them to sleep.
    pub stuck_detection_enabled: bool,
    /// Legacy experimental sleep/wake switch.
    pub sleep_wake_enabled: bool,
    /// Freeze persistently blocked zombies while keeping them solid in the Spatial Hash.
    pub collision_freeze_enabled: bool,
    /// Recompute steering only when the zombie changes navigation cell, its target changes, or navigation changes.
    pub event_driven_movement: bool,
    /// Distribute LOD steering updates across ticks instead of updating all due zombies together.
    pub staggered_updates_enabled: bool,
    /// Consecutive blocked updates required before entering the sleeping state.
    pub stuck_sleep_threshold_ticks: usize,
    /// Period between legacy wake checks.
    pub stuck_wake_interval_ticks: usize,
    pub collision_freeze_stuck_ticks: usize,
    pub collision_freeze_progress_epsilon: f32,
    pub collision_freeze_safety_phases: usize,
    pub collision_freeze_wake_cooldown_ticks: usize,
    /// Benchmark-only: bias steering away from crowded spatial cells.
    pub cell_capacity_enabled: bool,
    /// Occupancy at which the destination cell starts receiving a cost penalty.
    pub cell_capacity_soft_start: usize,
    /// Destination cells at or above this occupancy are treated as unavailable.
    pub cell_capacity_hard_limit: usize,
    /// Additional world-distance cost per zombie above the soft-start threshold.
    pub cell_capacity_penalty_per_zombie: f32,
    /// Distribute wake checks across stable per-zombie phases.
    pub stuck_wake_staggered: bool,
    pub collision_enabled: bool,
    pub collision_diameter: f32,
    pub max_collision_neighbors: usize,
    pub max_collision_correction: f32,
}

impl Default for CrowdBehaviorConfig {
    fn default() -> Self {
        Self {
            solver: CrowdSolver::Steering,
            pbd_iterations: 2,
            sph_pressure: 0.35,
            sph_viscosity: 0.25,
            orca_horizon_seconds: 1.0,
            aggregate_alignment: 0.35,
            aggregate_pressure: 0.45,
            continuum_density_weight: 0.8,
            uic_max_density: 2.0,
            uic_pressure_iterations: 6,
            uic_pressure_strength: 1.25,
            separation_mode: SeparationMode::Continuous,
            separation_radius: SEPARATION_RADIUS,
            separation_weight: SEPARATION_WEIGHT,
            max_separation_neighbors: MAX_SEPARATION_NEIGHBORS,
            exhaustive_separation_search: false,
            soft_separation: false,
            separation_dead_zone: 1.0,
            separation_smoothing: 0.12,
            stuck_sleep_enabled: false,
            stuck_detection_enabled: false,
            sleep_wake_enabled: false,
            collision_freeze_enabled: false,
            event_driven_movement: false,
            staggered_updates_enabled: true,
            stuck_sleep_threshold_ticks: 10,
            stuck_wake_interval_ticks: 8,
            collision_freeze_stuck_ticks: 8,
            collision_freeze_progress_epsilon: 0.5,
            collision_freeze_safety_phases: 32,
            collision_freeze_wake_cooldown_ticks: 12,
            stuck_wake_staggered: true,
            cell_capacity_enabled: false,
            cell_capacity_soft_start: 5,
            cell_capacity_hard_limit: 8,
            cell_capacity_penalty_per_zombie: 12.0,
            collision_enabled: true,
            collision_diameter: COLLISION_DIAMETER,
            max_collision_neighbors: MAX_COLLISION_NEIGHBORS,
            max_collision_correction: MAX_COLLISION_CORRECTION,
        }
    }
}

impl CrowdBehaviorConfig {
    fn sanitized(mut self) -> Self {
        let defaults = Self::default();
        if !self.sph_pressure.is_finite() {
            self.sph_pressure = defaults.sph_pressure;
        }
        if !self.sph_viscosity.is_finite() {
            self.sph_viscosity = defaults.sph_viscosity;
        }
        if !self.orca_horizon_seconds.is_finite() {
            self.orca_horizon_seconds = defaults.orca_horizon_seconds;
        }
        if !self.aggregate_alignment.is_finite() {
            self.aggregate_alignment = defaults.aggregate_alignment;
        }
        if !self.aggregate_pressure.is_finite() {
            self.aggregate_pressure = defaults.aggregate_pressure;
        }
        if !self.continuum_density_weight.is_finite() {
            self.continuum_density_weight = defaults.continuum_density_weight;
        }
        if !self.uic_max_density.is_finite() {
            self.uic_max_density = defaults.uic_max_density;
        }
        if !self.uic_pressure_strength.is_finite() {
            self.uic_pressure_strength = defaults.uic_pressure_strength;
        }
        if !self.separation_radius.is_finite() {
            self.separation_radius = defaults.separation_radius;
        }
        if !self.separation_weight.is_finite() {
            self.separation_weight = defaults.separation_weight;
        }
        if !self.collision_diameter.is_finite() {
            self.collision_diameter = defaults.collision_diameter;
        }
        if !self.max_collision_correction.is_finite() {
            self.max_collision_correction = defaults.max_collision_correction;
        }
        if !self.separation_dead_zone.is_finite() {
            self.separation_dead_zone = defaults.separation_dead_zone;
        }
        if !self.separation_smoothing.is_finite() {
            self.separation_smoothing = defaults.separation_smoothing;
        }
        if !self.cell_capacity_penalty_per_zombie.is_finite() {
            self.cell_capacity_penalty_per_zombie = defaults.cell_capacity_penalty_per_zombie;
        }

        self.cell_capacity_hard_limit = self.cell_capacity_hard_limit.clamp(1, 128);
        self.cell_capacity_soft_start = self
            .cell_capacity_soft_start
            .clamp(1, self.cell_capacity_hard_limit);
        self.cell_capacity_penalty_per_zombie =
            self.cell_capacity_penalty_per_zombie.clamp(0.0, 128.0);

        self.stuck_sleep_threshold_ticks = self.stuck_sleep_threshold_ticks.clamp(1, 120);
        self.stuck_wake_interval_ticks = self.stuck_wake_interval_ticks.clamp(1, 120);
        self.collision_freeze_stuck_ticks = self.collision_freeze_stuck_ticks.clamp(2, 120);
        if !self.collision_freeze_progress_epsilon.is_finite() {
            self.collision_freeze_progress_epsilon = defaults.collision_freeze_progress_epsilon;
        }
        self.collision_freeze_progress_epsilon =
            self.collision_freeze_progress_epsilon.clamp(0.05, 8.0);
        self.collision_freeze_safety_phases = self.collision_freeze_safety_phases.clamp(4, 256);
        self.collision_freeze_wake_cooldown_ticks =
            self.collision_freeze_wake_cooldown_ticks.clamp(1, 240);
        self.pbd_iterations = self.pbd_iterations.clamp(1, 8);
        self.sph_pressure = self.sph_pressure.clamp(0.0, 4.0);
        self.sph_viscosity = self.sph_viscosity.clamp(0.0, 2.0);
        self.orca_horizon_seconds = self.orca_horizon_seconds.clamp(0.1, 5.0);
        self.aggregate_alignment = self.aggregate_alignment.clamp(0.0, 2.0);
        self.aggregate_pressure = self.aggregate_pressure.clamp(0.0, 2.0);
        self.continuum_density_weight = self.continuum_density_weight.clamp(0.0, 3.0);
        self.uic_max_density = self.uic_max_density.clamp(0.25, 32.0);
        self.uic_pressure_iterations = self.uic_pressure_iterations.clamp(1, 16);
        self.uic_pressure_strength = self.uic_pressure_strength.clamp(0.0, 8.0);
        self.separation_radius = self.separation_radius.clamp(1.0, 128.0);
        self.separation_weight = self.separation_weight.clamp(0.0, 8.0);
        self.max_separation_neighbors = self
            .max_separation_neighbors
            .clamp(1, MAX_BEHAVIOR_NEIGHBORS);
        self.collision_diameter = self.collision_diameter.clamp(1.0, 64.0);
        self.max_collision_neighbors = self
            .max_collision_neighbors
            .clamp(1, MAX_BEHAVIOR_NEIGHBORS);
        self.max_collision_correction = self.max_collision_correction.clamp(0.0, 32.0);
        self.separation_dead_zone = self.separation_dead_zone.clamp(0.0, 8.0);
        self.separation_smoothing = self.separation_smoothing.clamp(0.0, 1.0);
        self
    }
}

// Spawn at most three zombies in each 32x32 world block. These offsets form
// a staggered grid: all three in one block and neighboring blocks remain at
// least 16 world units apart.
const MAX_ZOMBIES_PER_SPAWN_CELL: usize = 3;
const SPAWN_MIN_SEPARATION: f32 = 16.0;
const SPAWN_MIN_DISTANCE_FROM_CENTER: f32 = 220.0;
const SPAWN_SLOT_OFFSETS: [(f32, f32); MAX_ZOMBIES_PER_SPAWN_CELL] =
    [(8.0, 8.0), (24.0, 8.0), (16.0, 24.0)];

const GOLDEN_ANGLE: f32 = 2.399_963_1;
const NEIGHBORS: [(i32, i32, u32); 8] = [
    (1, 0, 100),
    (-1, 0, 100),
    (0, 1, 100),
    (0, -1, 100),
    (1, 1, 141),
    (1, -1, 141),
    (-1, 1, 141),
    (-1, -1, 141),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct NavCell {
    x: i32,
    y: i32,
}

impl NavCell {
    fn from_world(position: Vec2) -> Self {
        Self {
            x: (position.x / NAV_CELL_SIZE).floor() as i32,
            y: (position.y / NAV_CELL_SIZE).floor() as i32,
        }
    }

    /// Stable destination anchor shared by nearby player cells. Euclidean
    /// division keeps sectors consistent across negative world coordinates.
    fn flow_anchor(self) -> Self {
        Self {
            x: self.x.div_euclid(FLOW_TARGET_SECTOR_SIZE) * FLOW_TARGET_SECTOR_SIZE,
            y: self.y.div_euclid(FLOW_TARGET_SECTOR_SIZE) * FLOW_TARGET_SECTOR_SIZE,
        }
    }
}

/// Sparse walkability data. It is empty in the current prototype because there
/// are no solid terrain cells yet. Terrain/building systems can mark blocked
/// navigation cells later; changing one invalidates cached flow fields.
#[derive(Debug, Default)]
pub struct NavigationGrid {
    blocked: HashSet<NavCell>,
    revision: u64,
}

impl NavigationGrid {
    pub fn set_blocked(&mut self, world_cell_x: i32, world_cell_y: i32, blocked: bool) -> bool {
        let cell = NavCell {
            x: world_cell_x,
            y: world_cell_y,
        };
        let changed = if blocked {
            self.blocked.insert(cell)
        } else {
            self.blocked.remove(&cell)
        };

        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }

    fn is_walkable(&self, cell: NavCell) -> bool {
        // Preserve the original zero-obstacle hot path: the common early-game
        // case avoids hashing every candidate cell for every zombie.
        self.blocked.is_empty() || !self.blocked.contains(&cell)
    }

    fn has_obstacles(&self) -> bool {
        !self.blocked.is_empty()
    }

    /// Checks the navigation cells between two points using integer Bresenham.
    /// Direct steering is allowed only when no solid cell lies along the segment.
    fn has_clear_line(&self, start: NavCell, end: NavCell) -> bool {
        if self.blocked.is_empty() || start == end {
            return true;
        }

        let mut x = start.x;
        let mut y = start.y;
        let dx = (end.x - start.x).abs();
        let sx = if start.x < end.x { 1 } else { -1 };
        let dy = -(end.y - start.y).abs();
        let sy = if start.y < end.y { 1 } else { -1 };
        let mut error = dx + dy;

        loop {
            // Ignore the starting cell so a unit can recover if it was already
            // inside a cell that became blocked due to an external world edit.
            if (x != start.x || y != start.y) && !self.is_walkable(NavCell { x, y }) {
                return false;
            }
            if x == end.x && y == end.y {
                return true;
            }

            let doubled_error = 2 * error;
            if doubled_error >= dy {
                error += dy;
                x += sx;
            }
            if doubled_error <= dx {
                error += dx;
                y += sy;
            }
        }
    }
}

const NAV_SECTOR_SIZE: i32 = 32;
const SECTOR_ROUTE_CACHE_CAPACITY: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct SectorNode {
    x: i32,
    y: i32,
    component: usize,
}

#[derive(Debug)]
struct SectorData {
    // -1 = not visited, -2 = blocked, >= 0 = component index.
    // Direct indexing makes cell-to-component lookup O(1).
    component_ids: [i16; (NAV_SECTOR_SIZE * NAV_SECTOR_SIZE) as usize],
    components: Vec<Vec<NavCell>>,
    // Only boundary cells can connect this component to another sector.
    // Keeping this list avoids cloning and scanning all 1,024 cells during A*.
    component_boundaries: Vec<Vec<NavCell>>,
}

#[derive(Debug, Default)]
struct SectorNavigator {
    // Persistent across simulation ticks. Cleared only when navigation topology changes.
    sectors: HashMap<(i32, i32), SectorData>,
}

impl SectorNavigator {
    fn sector_of(cell: NavCell) -> (i32, i32) {
        (
            cell.x.div_euclid(NAV_SECTOR_SIZE),
            cell.y.div_euclid(NAV_SECTOR_SIZE),
        )
    }

    fn sector_data<'a>(
        &'a mut self,
        sector: (i32, i32),
        navigation: &NavigationGrid,
    ) -> &'a SectorData {
        self.sectors.entry(sector).or_insert_with(|| {
            let mut data = SectorData {
                component_ids: [-1; (NAV_SECTOR_SIZE * NAV_SECTOR_SIZE) as usize],
                components: Vec::new(),
                component_boundaries: Vec::new(),
            };
            for local_y in 0..NAV_SECTOR_SIZE {
                for local_x in 0..NAV_SECTOR_SIZE {
                    let index = (local_x + local_y * NAV_SECTOR_SIZE) as usize;
                    if data.component_ids[index] != -1 {
                        continue;
                    }
                    let seed = NavCell {
                        x: sector.0 * NAV_SECTOR_SIZE + local_x,
                        y: sector.1 * NAV_SECTOR_SIZE + local_y,
                    };
                    if !navigation.is_walkable(seed) {
                        data.component_ids[index] = -2;
                        continue;
                    }

                    let component_id = data.components.len() as i16;
                    data.component_ids[index] = component_id;
                    let mut queue = VecDeque::from([seed]);
                    let mut component = Vec::new();
                    while let Some(cell) = queue.pop_front() {
                        component.push(cell);
                        for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                            let next = NavCell {
                                x: cell.x + dx,
                                y: cell.y + dy,
                            };
                            if Self::sector_of(next) != sector {
                                continue;
                            }
                            let lx = next.x.rem_euclid(NAV_SECTOR_SIZE);
                            let ly = next.y.rem_euclid(NAV_SECTOR_SIZE);
                            let next_index = (lx + ly * NAV_SECTOR_SIZE) as usize;
                            if data.component_ids[next_index] != -1 {
                                continue;
                            }
                            if !navigation.is_walkable(next) {
                                data.component_ids[next_index] = -2;
                                continue;
                            }
                            data.component_ids[next_index] = component_id;
                            queue.push_back(next);
                        }
                    }
                    let boundary_cells = component
                        .iter()
                        .copied()
                        .filter(|cell| {
                            let local_x = cell.x.rem_euclid(NAV_SECTOR_SIZE);
                            let local_y = cell.y.rem_euclid(NAV_SECTOR_SIZE);
                            local_x == 0
                                || local_x == NAV_SECTOR_SIZE - 1
                                || local_y == 0
                                || local_y == NAV_SECTOR_SIZE - 1
                        })
                        .collect();
                    data.components.push(component);
                    data.component_boundaries.push(boundary_cells);
                }
            }
            data
        })
    }

    fn node_for_cell(&mut self, cell: NavCell, navigation: &NavigationGrid) -> Option<SectorNode> {
        if !navigation.is_walkable(cell) {
            return None;
        }
        let (x, y) = Self::sector_of(cell);
        let lx = cell.x.rem_euclid(NAV_SECTOR_SIZE);
        let ly = cell.y.rem_euclid(NAV_SECTOR_SIZE);
        let index = (lx + ly * NAV_SECTOR_SIZE) as usize;
        let component = self.sector_data((x, y), navigation).component_ids[index];
        (component >= 0).then_some(SectorNode {
            x,
            y,
            component: component as usize,
        })
    }

    fn heuristic(a: SectorNode, b: SectorNode) -> u32 {
        a.x.abs_diff(b.x)
            .saturating_add(a.y.abs_diff(b.y))
            .saturating_mul(100)
    }

    /// Searches connected sector-components. Edges exist only at real,
    /// walkable crossings between adjacent sectors.
    fn route_waypoint(
        &mut self,
        start: SectorNode,
        goal: SectorNode,
        goal_cell: NavCell,
        navigation: &NavigationGrid,
    ) -> Option<Vec2> {
        if start == goal {
            return Some(Self::cell_center(goal_cell));
        }
        let mut open = BinaryHeap::new();
        let mut costs = HashMap::new();
        let mut previous: HashMap<SectorNode, (SectorNode, NavCell)> = HashMap::new();
        costs.insert(start, 0_u32);
        open.push(Reverse((Self::heuristic(start, goal), 0_u32, start)));

        while let Some(Reverse((_estimate, cost, current))) = open.pop() {
            if costs.get(&current).copied() != Some(cost) {
                continue;
            }
            if current == goal {
                let mut cursor = goal;
                while let Some((parent, portal_cell)) = previous.get(&cursor).copied() {
                    if parent == start {
                        return Some(Self::cell_center(portal_cell));
                    }
                    cursor = parent;
                }
                return None;
            }

            let boundary_cells = self
                .sector_data((current.x, current.y), navigation)
                .component_boundaries
                .get(current.component)?
                .clone();
            for cell in boundary_cells {
                let lx = cell.x.rem_euclid(NAV_SECTOR_SIZE);
                let ly = cell.y.rem_euclid(NAV_SECTOR_SIZE);
                let edges = [
                    (lx == NAV_SECTOR_SIZE - 1, 1, 0),
                    (lx == 0, -1, 0),
                    (ly == NAV_SECTOR_SIZE - 1, 0, 1),
                    (ly == 0, 0, -1),
                ];
                for (is_boundary, dx, dy) in edges {
                    if !is_boundary {
                        continue;
                    }
                    let neighbor = NavCell {
                        x: cell.x + dx,
                        y: cell.y + dy,
                    };
                    if !navigation.is_walkable(neighbor) {
                        continue;
                    }
                    let Some(next) = self.node_for_cell(neighbor, navigation) else {
                        continue;
                    };
                    let next_cost = cost.saturating_add(100);
                    if next_cost < costs.get(&next).copied().unwrap_or(u32::MAX) {
                        costs.insert(next, next_cost);
                        previous.insert(next, (current, neighbor));
                        open.push(Reverse((
                            next_cost.saturating_add(Self::heuristic(next, goal)),
                            next_cost,
                            next,
                        )));
                    }
                }
            }
        }
        None
    }

    fn cell_center(cell: NavCell) -> Vec2 {
        Vec2::new(
            (cell.x as f32 + 0.5) * NAV_CELL_SIZE,
            (cell.y as f32 + 0.5) * NAV_CELL_SIZE,
        )
    }
}

/// Reverse-Dijkstra integration field for one destination cell. Distances are
/// computed once from the goal; each zombie then samples a local direction in O(1).
#[derive(Debug)]
struct FlowField {
    target_cell: NavCell,
    origin: NavCell,
    distances: Vec<u32>,
    directions: Vec<Vec2>,
    navigation_revision: u64,
    goal_cell: Option<NavCell>,
}

impl FlowField {
    fn build(target_cell: NavCell, navigation: &NavigationGrid) -> Self {
        let origin = NavCell {
            x: target_cell.x - FLOW_FIELD_RADIUS,
            y: target_cell.y - FLOW_FIELD_RADIUS,
        };
        let mut distances = vec![u32::MAX; FLOW_FIELD_AREA];
        let mut directions = vec![Vec2::ZERO; FLOW_FIELD_AREA];

        let goal = Self::nearest_walkable_goal(target_cell, origin, navigation);
        if let Some(goal) = goal {
            let goal_index = Self::index_in(origin, goal).expect("goal is inside the flow field");
            let mut open = BinaryHeap::new();
            distances[goal_index] = 0;
            open.push(Reverse((0_u32, goal_index)));

            while let Some(Reverse((cost, index))) = open.pop() {
                if cost != distances[index] {
                    continue;
                }

                let current = Self::cell_from_index(origin, index);
                for (dx, dy, step_cost) in NEIGHBORS {
                    let next = NavCell {
                        x: current.x + dx,
                        y: current.y + dy,
                    };

                    if Self::index_in(origin, next).is_none() || !navigation.is_walkable(next) {
                        continue;
                    }

                    // Do not allow diagonal movement through the corner of two walls.
                    if dx != 0
                        && dy != 0
                        && (!navigation.is_walkable(NavCell {
                            x: current.x + dx,
                            y: current.y,
                        }) || !navigation.is_walkable(NavCell {
                            x: current.x,
                            y: current.y + dy,
                        }))
                    {
                        continue;
                    }

                    let next_index =
                        Self::index_in(origin, next).expect("next cell was bounds-checked");
                    let next_cost = cost.saturating_add(step_cost);
                    if next_cost < distances[next_index] {
                        distances[next_index] = next_cost;
                        open.push(Reverse((next_cost, next_index)));
                    }
                }
            }

            // Convert the scalar integration field into a direction per cell.
            // Each direction points to a neighbor with strictly lower travel cost.
            for index in 0..FLOW_FIELD_AREA {
                let current_cost = distances[index];
                if current_cost == u32::MAX || current_cost == 0 {
                    continue;
                }

                let current = Self::cell_from_index(origin, index);
                let mut best_cost = current_cost;
                let mut best_direction = Vec2::ZERO;

                for (dx, dy, _) in NEIGHBORS {
                    let next = NavCell {
                        x: current.x + dx,
                        y: current.y + dy,
                    };
                    let Some(next_index) = Self::index_in(origin, next) else {
                        continue;
                    };
                    if !navigation.is_walkable(next) {
                        continue;
                    }
                    if dx != 0
                        && dy != 0
                        && (!navigation.is_walkable(NavCell {
                            x: current.x + dx,
                            y: current.y,
                        }) || !navigation.is_walkable(NavCell {
                            x: current.x,
                            y: current.y + dy,
                        }))
                    {
                        continue;
                    }

                    let next_cost = distances[next_index];
                    if next_cost < best_cost {
                        best_cost = next_cost;
                        best_direction = Vec2::new(dx as f32, dy as f32).normalize_or_zero();
                    }
                }

                directions[index] = best_direction;
            }
        }

        Self {
            target_cell,
            origin,
            distances,
            directions,
            navigation_revision: navigation.revision,
            goal_cell: goal,
        }
    }

    fn nearest_walkable_goal(
        target: NavCell,
        origin: NavCell,
        navigation: &NavigationGrid,
    ) -> Option<NavCell> {
        if navigation.is_walkable(target) {
            return Some(target);
        }

        // If a future building occupies the player's exact cell, use the closest
        // reachable cell inside this field instead of generating an invalid goal.
        for radius in 1..=FLOW_FIELD_RADIUS {
            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    if dx.abs() + dy.abs() != radius {
                        continue;
                    }
                    let candidate = NavCell {
                        x: target.x + dx,
                        y: target.y + dy,
                    };
                    if Self::index_in(origin, candidate).is_some()
                        && navigation.is_walkable(candidate)
                    {
                        return Some(candidate);
                    }
                }
            }
        }
        None
    }

    fn index_in(origin: NavCell, cell: NavCell) -> Option<usize> {
        let x = cell.x - origin.x;
        let y = cell.y - origin.y;
        if !(0..FLOW_FIELD_WIDTH as i32).contains(&x) || !(0..FLOW_FIELD_WIDTH as i32).contains(&y)
        {
            return None;
        }
        Some(x as usize + y as usize * FLOW_FIELD_WIDTH)
    }

    fn cell_from_index(origin: NavCell, index: usize) -> NavCell {
        NavCell {
            x: origin.x + (index % FLOW_FIELD_WIDTH) as i32,
            y: origin.y + (index / FLOW_FIELD_WIDTH) as i32,
        }
    }

    fn sample_direction(&self, world_position: Vec2) -> Vec2 {
        // Outside the local field, steer toward its destination instead of
        // clamping to an unrelated edge cell. This keeps far-away hordes moving
        // into the region covered by the detailed field.
        let world_cell = NavCell::from_world(world_position);
        if Self::index_in(self.origin, world_cell).is_none() {
            let destination = Vec2::new(
                (self.target_cell.x as f32 + 0.5) * NAV_CELL_SIZE,
                (self.target_cell.y as f32 + 0.5) * NAV_CELL_SIZE,
            );
            return (destination - world_position).normalize_or_zero();
        }

        // Bilinear interpolation between cell-center directions softens the
        // 8-direction field and avoids visible right-angle steering changes.
        let grid_x = world_position.x / NAV_CELL_SIZE - self.origin.x as f32 - 0.5;
        let grid_y = world_position.y / NAV_CELL_SIZE - self.origin.y as f32 - 0.5;
        let x0 = grid_x.floor() as i32;
        let y0 = grid_y.floor() as i32;
        let tx = (grid_x - x0 as f32).clamp(0.0, 1.0);
        let ty = (grid_y - y0 as f32).clamp(0.0, 1.0);

        let sample = |x: i32, y: i32| {
            let x = x.clamp(0, FLOW_FIELD_WIDTH as i32 - 1);
            let y = y.clamp(0, FLOW_FIELD_WIDTH as i32 - 1);
            self.directions[x as usize + y as usize * FLOW_FIELD_WIDTH]
        };

        let top = sample(x0, y0).lerp(sample(x0 + 1, y0), tx);
        let bottom = sample(x0, y0 + 1).lerp(sample(x0 + 1, y0 + 1), tx);
        top.lerp(bottom, ty).normalize_or_zero()
    }

    fn is_stale(&self, target_cell: NavCell, navigation: &NavigationGrid) -> bool {
        self.target_cell != target_cell || self.navigation_revision != navigation.revision
    }

    #[cfg(test)]
    fn distance_at_world_cell(&self, cell: NavCell) -> Option<u32> {
        Self::index_in(self.origin, cell).map(|index| self.distances[index])
    }
}

#[derive(Debug, Clone, Copy)]
struct Horde {
    start: usize,
    len: usize,
}

/// Timings and cache counters from the most recently completed simulation update.
/// Durations are CPU-side only; rendering and GPU work are deliberately excluded.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct ZombieFrameDiagnostics {
    pub zombie_count: usize,
    pub horde_count: usize,
    pub spatial_bucket_count: usize,
    pub sector_cache_entries: usize,
    pub sector_route_cache_entries: usize,
    pub portal_flow_cache_entries: usize,
    pub source_sector_count: usize,
    pub distinct_portal_count: usize,
    pub unresolved_source_zombies: usize,
    pub route_cache_hits: usize,
    pub route_cache_misses: usize,
    pub portal_cache_hits: usize,
    pub portal_cache_misses: usize,
    pub navigation_revision: u64,
    pub flow_field_cache_hit: bool,
    pub flow_field_ms: f64,
    pub route_planning_ms: f64,
    pub portal_flow_build_ms: f64,
    pub spatial_hash_ms: f64,
    pub steering_ms: f64,
    pub integration_ms: f64,
    pub collision_ms: f64,
    pub stuck_detection_ms: f64,
    pub collision_freeze_ms: f64,
    pub awake_zombies: usize,
    pub sleeping_zombies: usize,
    pub collision_freeze_wakeups: usize,
    pub wakeups_this_update: usize,
    /// True when Rayon was selected for the per-zombie simulation phases.
    pub parallel_execution: bool,
    pub total_update_ms: f64,
}

/// Bounded-cost crowd quality metrics. Neighbor/overlap values are estimates
/// from a deterministic zombie sample; bucket occupancy and speed are exact.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct ZombieBehaviorMetrics {
    pub zombie_count: usize,
    pub sampled_zombies: usize,
    pub occupied_spatial_buckets: usize,
    pub mean_zombies_per_occupied_bucket: f64,
    pub p95_zombies_per_bucket: usize,
    pub max_zombies_in_bucket: usize,
    pub sampled_mean_neighbors_within_separation_radius: f64,
    pub sampled_max_neighbors_within_separation_radius: usize,
    pub sampled_zombies_with_overlap_percent: f64,
    pub sampled_mean_overlap_neighbors: f64,
    pub sampled_mean_penetration_depth: f64,
    pub sampled_max_penetration_depth: f64,
    pub sampled_separation_candidates_examined_total: usize,
    pub sampled_separation_candidates_examined_mean_per_zombie: f64,
    pub sampled_separation_candidates_examined_max_per_zombie: usize,
    pub sampled_collision_candidates_examined_total: usize,
    pub sampled_collision_candidates_examined_mean_per_zombie: f64,
    pub sampled_collision_candidates_examined_max_per_zombie: usize,
    pub average_speed: f64,
    pub stopped_zombies_percent: f64,
    pub average_distance_to_target: f64,
    /// Mean projection of the stored steering velocity toward the target.
    /// This is measured before positional collision correction and helps
    /// distinguish navigation intent from displacement caused by contacts.
    pub average_steering_alignment_toward_target: f64,
    pub average_progress_toward_target_per_update: f64,
    pub zombies_making_progress_percent: f64,
}

/// Compact reverse-Dijkstra field for one source-sector component and its
/// selected exit portal. Unlike the general player field (97x97 cells), this
/// field covers only the source sector (32x32 cells), which is all its zombies
/// need before crossing into the next sector.
#[derive(Debug)]
struct PortalFlowField {
    source_node: SectorNode,
    target_cell: NavCell,
    origin: NavCell,
    distances: Vec<u32>,
    directions: Vec<Vec2>,
    navigation_revision: u64,
}

impl PortalFlowField {
    const WIDTH: usize = NAV_SECTOR_SIZE as usize;
    const AREA: usize = Self::WIDTH * Self::WIDTH;

    fn index_in(origin: NavCell, cell: NavCell) -> Option<usize> {
        let x = cell.x - origin.x;
        let y = cell.y - origin.y;
        if !(0..Self::WIDTH as i32).contains(&x) || !(0..Self::WIDTH as i32).contains(&y) {
            return None;
        }
        Some(x as usize + y as usize * Self::WIDTH)
    }

    fn cell_from_index(origin: NavCell, index: usize) -> NavCell {
        NavCell {
            x: origin.x + (index % Self::WIDTH) as i32,
            y: origin.y + (index / Self::WIDTH) as i32,
        }
    }

    fn build(source_node: SectorNode, target_cell: NavCell, navigation: &NavigationGrid) -> Self {
        let origin = NavCell {
            x: source_node.x * NAV_SECTOR_SIZE,
            y: source_node.y * NAV_SECTOR_SIZE,
        };
        let mut distances = vec![u32::MAX; Self::AREA];
        let mut directions = vec![Vec2::ZERO; Self::AREA];
        let mut open = BinaryHeap::new();

        // The portal lies just outside the source sector. Seed every walkable
        // neighbor inside the sector with its exact cardinal/diagonal cost.
        if navigation.is_walkable(target_cell) {
            // Sector routing only creates cardinal crossings. Do not let a
            // diagonal seed bypass the actual portal edge at a sector corner.
            for &(dx, dy, step_cost) in &NEIGHBORS[..4] {
                let cell = NavCell {
                    x: target_cell.x + dx,
                    y: target_cell.y + dy,
                };
                let Some(index) = Self::index_in(origin, cell) else {
                    continue;
                };
                if !navigation.is_walkable(cell) {
                    continue;
                }
                if dx != 0
                    && dy != 0
                    && (!navigation.is_walkable(NavCell {
                        x: target_cell.x + dx,
                        y: target_cell.y,
                    }) || !navigation.is_walkable(NavCell {
                        x: target_cell.x,
                        y: target_cell.y + dy,
                    }))
                {
                    continue;
                }
                if step_cost < distances[index] {
                    distances[index] = step_cost;
                    open.push(Reverse((step_cost, index)));
                }
            }
        }

        while let Some(Reverse((cost, index))) = open.pop() {
            if cost != distances[index] {
                continue;
            }
            let current = Self::cell_from_index(origin, index);
            for (dx, dy, step_cost) in NEIGHBORS {
                let next = NavCell {
                    x: current.x + dx,
                    y: current.y + dy,
                };
                let Some(next_index) = Self::index_in(origin, next) else {
                    continue;
                };
                if !navigation.is_walkable(next) {
                    continue;
                }
                if dx != 0
                    && dy != 0
                    && (!navigation.is_walkable(NavCell {
                        x: current.x + dx,
                        y: current.y,
                    }) || !navigation.is_walkable(NavCell {
                        x: current.x,
                        y: current.y + dy,
                    }))
                {
                    continue;
                }
                let next_cost = cost.saturating_add(step_cost);
                if next_cost < distances[next_index] {
                    distances[next_index] = next_cost;
                    open.push(Reverse((next_cost, next_index)));
                }
            }
        }

        // Store a downhill direction for each reachable cell. Sampling then
        // costs O(1) per zombie and performs no path search.
        for index in 0..Self::AREA {
            let current_cost = distances[index];
            if current_cost == u32::MAX {
                continue;
            }
            let current = Self::cell_from_index(origin, index);
            let mut best_cost = current_cost;
            let mut best_direction = Vec2::ZERO;
            for (dx, dy, _) in NEIGHBORS {
                let next = NavCell {
                    x: current.x + dx,
                    y: current.y + dy,
                };
                let Some(next_index) = Self::index_in(origin, next) else {
                    continue;
                };
                if !navigation.is_walkable(next) {
                    continue;
                }
                if dx != 0
                    && dy != 0
                    && (!navigation.is_walkable(NavCell {
                        x: current.x + dx,
                        y: current.y,
                    }) || !navigation.is_walkable(NavCell {
                        x: current.x,
                        y: current.y + dy,
                    }))
                {
                    continue;
                }
                if distances[next_index] < best_cost {
                    best_cost = distances[next_index];
                    best_direction = Vec2::new(dx as f32, dy as f32).normalize_or_zero();
                }
            }
            directions[index] = best_direction;
        }

        Self {
            source_node,
            target_cell,
            origin,
            distances,
            directions,
            navigation_revision: navigation.revision,
        }
    }

    fn is_stale(
        &self,
        source_node: SectorNode,
        target_cell: NavCell,
        navigation: &NavigationGrid,
    ) -> bool {
        self.source_node != source_node
            || self.target_cell != target_cell
            || self.navigation_revision != navigation.revision
    }

    fn sample_direction(&self, world_position: Vec2) -> Vec2 {
        let world_cell = NavCell::from_world(world_position);
        if Self::index_in(self.origin, world_cell).is_none() {
            let target = Vec2::new(
                (self.target_cell.x as f32 + 0.5) * NAV_CELL_SIZE,
                (self.target_cell.y as f32 + 0.5) * NAV_CELL_SIZE,
            );
            return (target - world_position).normalize_or_zero();
        }

        let grid_x = world_position.x / NAV_CELL_SIZE - self.origin.x as f32 - 0.5;
        let grid_y = world_position.y / NAV_CELL_SIZE - self.origin.y as f32 - 0.5;
        let x0 = grid_x.floor() as i32;
        let y0 = grid_y.floor() as i32;
        let tx = (grid_x - x0 as f32).clamp(0.0, 1.0);
        let ty = (grid_y - y0 as f32).clamp(0.0, 1.0);
        let sample = |x: i32, y: i32| {
            let x = x.clamp(0, Self::WIDTH as i32 - 1);
            let y = y.clamp(0, Self::WIDTH as i32 - 1);
            self.directions[x as usize + y as usize * Self::WIDTH]
        };
        let top = sample(x0, y0).lerp(sample(x0 + 1, y0), tx);
        let bottom = sample(x0, y0 + 1).lerp(sample(x0 + 1, y0 + 1), tx);
        top.lerp(bottom, ty).normalize_or_zero()
    }

    #[cfg(test)]
    fn distance_at_world_cell(&self, cell: NavCell) -> Option<u32> {
        Self::index_in(self.origin, cell).map(|index| self.distances[index])
    }
}

fn fill_portal_flow_field_lookup(
    lookup: &mut HashMap<SectorNode, (NavCell, usize)>,
    portal_targets: &HashMap<SectorNode, NavCell>,
    portal_flow_fields: &VecDeque<PortalFlowField>,
) {
    // Keep the allocation across ticks; indices are rebuilt because LRU order changes.
    lookup.clear();
    lookup.reserve(portal_targets.len());
    for (field_index, field) in portal_flow_fields.iter().enumerate() {
        if let Some(&portal_cell) = portal_targets.get(&field.source_node) {
            if portal_cell == field.target_cell {
                lookup.insert(field.source_node, (portal_cell, field_index));
            }
        }
    }
}

/// Grouped combat/movement attributes are stored in parallel arrays, one value per zombie.
/// Data-oriented crowd storage. Positions are contiguous and hordes are ranges
/// into those arrays, keeping iteration cache-friendly and avoiding one heap
/// allocation per zombie.
#[derive(Debug, Default)]
pub struct ZombieCrowd {
    positions: Vec<Vec2>,
    previous_positions: Vec<Vec2>,
    strengths: Vec<u8>,
    displacements: Vec<u8>,
    health: Vec<f32>,
    spawn_stats_remaining: u8,
    spawn_stats_group_index: u64,
    current_spawn_strength: u8,
    current_spawn_displacement: u8,
    current_spawn_health: f32,
    velocities: Vec<Vec2>,
    next_velocities: Vec<Vec2>,
    // Last event state used to invalidate cached steering decisions.
    event_steering_state: Vec<(NavCell, NavCell, u64)>,
    // Low-pass state for the experimental soft-separation response.
    separation_memory: Vec<Vec2>,
    // Consecutive congestion ticks and next scheduled wake tick for experimental sleeping.
    stuck_ticks: Vec<u8>,
    sleeping_until_tick: Vec<u64>,
    collision_freeze_sleeping: Vec<u8>,
    collision_freeze_blocked_seconds: Vec<f32>,
    collision_freeze_last_check_position: Vec<Vec2>,
    collision_freeze_last_check_tick: Vec<u64>,
    collision_freeze_cooldown_until: Vec<u64>,
    last_target: Vec2,
    collision_freeze_wakeups_pending: usize,
    collision_freeze_sleeping_count: usize,
    collision_due: Vec<u8>,
    alive: Vec<u8>,
    alive_count: usize,
    // Night groups retain an independent destination per zombie.
    custom_targets: Vec<Option<Vec2>>,
    // (world position, sound radius in world units, attraction priority).
    structure_targets: Vec<(Vec2, f32, u8)>,
    hordes: Vec<Horde>,
    spatial_buckets: HashMap<NavCell, Vec<usize>>,
    // Reused scratch storage for the parallel spatial-hash rebuild. Avoids
    // allocating and dropping a (cell, zombie-index) vector every simulation tick.
    spatial_entries: Vec<(NavCell, usize)>,
    // None uses the production default; benchmarks can force serial or Rayon.
    parallel_min_zombies_override: Option<usize>,
    navigation: NavigationGrid,
    flow_fields: VecDeque<FlowField>,
    portal_flow_fields: VecDeque<PortalFlowField>,
    // Reusable O(1) portal-field index; slot indices are refreshed each update.
    portal_field_lookup: HashMap<SectorNode, (NavCell, usize)>,
    // Reused only when obstacle-aware hierarchical routing is needed.
    source_nodes: Vec<Option<SectorNode>>,
    // None preserves the production default; benchmarks may override it per crowd.
    portal_flow_cache_capacity_override: Option<usize>,
    behavior_config: CrowdBehaviorConfig,
    // Reused sparse aggregate grid; cells align with the 32x32 Spatial Hash.
    aggregate_uic_grid: HashMap<NavCell, AggregateUicCell>,
    aggregate_uic_scratch: Vec<(NavCell, f32)>,
    aggregate_uic_gradient_scratch: Vec<(NavCell, Vec2)>,
    simulation_tick: u64,
    sector_route_cache: HashMap<(SectorNode, SectorNode), Option<Vec2>>,
    sector_cache_revision: u64,
    sector_navigator: SectorNavigator,
    last_diagnostics: ZombieFrameDiagnostics,
}

impl ZombieCrowd {
    /// Number of living zombies. Dead slots are compacted occasionally rather
    /// than shifting every following entity whenever a turret scores a kill.
    pub fn len(&self) -> usize {
        self.alive_count
    }

    /// Current health for a live zombie at its dense storage index.
    pub fn zombie_health(&self, index: usize) -> Option<f32> {
        (index < self.health.len() && self.alive[index] != 0).then_some(self.health[index])
    }

    /// Sum of the strength values of at most two zombies attacking one block face.
    pub fn zombie_attack_damage_on_face(&self, cell_x: i32, cell_y: i32, face: u8) -> u16 {
        const FACE_DEPTH: f32 = 20.0;
        const FACE_INSET: f32 = 6.0;
        let min_x = cell_x as f32 * NAV_CELL_WORLD_SIZE;
        let min_y = cell_y as f32 * NAV_CELL_WORLD_SIZE;
        let max_x = min_x + NAV_CELL_WORLD_SIZE;
        let max_y = min_y + NAV_CELL_WORLD_SIZE;

        let (query_min, query_max) = match face {
            0 => (
                Vec2::new(min_x - FACE_DEPTH, min_y + FACE_INSET),
                Vec2::new(min_x, max_y - FACE_INSET),
            ),
            1 => (
                Vec2::new(max_x, min_y + FACE_INSET),
                Vec2::new(max_x + FACE_DEPTH, max_y - FACE_INSET),
            ),
            2 => (
                Vec2::new(min_x + FACE_INSET, min_y - FACE_DEPTH),
                Vec2::new(max_x - FACE_INSET, min_y),
            ),
            3 => (
                Vec2::new(min_x + FACE_INSET, max_y),
                Vec2::new(max_x - FACE_INSET, max_y + FACE_DEPTH),
            ),
            _ => return 0,
        };

        let first = Self::spatial_cell(query_min);
        let last = Self::spatial_cell(query_max);
        let mut damage = 0u16;
        let mut attackers = 0usize;
        for bucket_y in first.y..=last.y {
            for bucket_x in first.x..=last.x {
                let Some(bucket) = self.spatial_buckets.get(&NavCell {
                    x: bucket_x,
                    y: bucket_y,
                }) else {
                    continue;
                };
                for &index in bucket {
                    if self.alive[index] == 0 {
                        continue;
                    }
                    let position = self.positions[index];
                    if position.x >= query_min.x
                        && position.x <= query_max.x
                        && position.y >= query_min.y
                        && position.y <= query_max.y
                    {
                        damage = damage.saturating_add(self.strengths[index] as u16);
                        attackers += 1;
                        if attackers == 2 {
                            return damage;
                        }
                    }
                }
            }
        }
        damage
    }

    pub fn is_empty(&self) -> bool {
        self.alive_count == 0
    }

    /// Overrides the Rayon activation threshold. Use None for the production
    /// default, Some(0) to force Rayon, or Some(usize::MAX) to force serial work.
    pub fn set_parallel_min_zombies_override(&mut self, minimum: Option<usize>) {
        self.parallel_min_zombies_override = minimum;
    }

    fn parallel_min_zombies(&self) -> usize {
        self.parallel_min_zombies_override
            .unwrap_or(DEFAULT_PARALLEL_MIN_ZOMBIES)
    }

    /// Replaces active sound sources and local building attack targets.
    pub fn set_structure_targets(&mut self, targets: Vec<(Vec2, f32, u8)>) {
        self.structure_targets = targets;
    }

    fn preferred_target(
        position: Vec2,
        fallback_target: Vec2,
        structure_targets: &[(Vec2, f32, u8)],
    ) -> (Vec2, bool) {
        // Evaluate sound sources per zombie. Alarm priority is higher than
        // mineradora noise; nearest wins within the same priority.
        let mut selected_attractor: Option<(Vec2, u8, f32)> = None;
        for &(target, radius, priority) in structure_targets {
            if radius <= 0.0 {
                continue;
            }
            let distance_squared = position.distance_squared(target);
            if distance_squared > radius * radius {
                continue;
            }
            let replace = selected_attractor.is_none_or(|(_, best_priority, best_distance)| {
                priority > best_priority
                    || (priority == best_priority && distance_squared < best_distance)
            });
            if replace {
                selected_attractor = Some((target, priority, distance_squared));
            }
        }
        if let Some((target, _, _)) = selected_attractor {
            return (target, true);
        }

        // Structures remain local attack targets within four blocks even
        // when they do not emit long-range sound.
        let building_range = NAV_CELL_WORLD_SIZE * 4.0;
        let mut nearest_building: Option<(Vec2, f32)> = None;
        for &(target, _radius, _priority) in structure_targets {
            let distance_squared = position.distance_squared(target);
            if distance_squared <= building_range * building_range
                && nearest_building.is_none_or(|(_, best)| distance_squared < best)
            {
                nearest_building = Some((target, distance_squared));
            }
        }
        if let Some((target, _)) = nearest_building {
            return (target, true);
        }

        // Outside every alarm radius, this zombie returns to the player's
        // destination. Night groups therefore split dynamically: members
        // inside the sound radius move to the alarm, while the others pursue
        // the player. The assignment is evaluated per zombie, not per horde.
        (fallback_target, false)
    }

    /// Counts at most two zombies attacking one side of one 32-unit block.
    /// Face ids: 0=left, 1=right, 2=bottom, 3=top.
    pub fn zombie_attackers_on_face(&self, cell_x: i32, cell_y: i32, face: u8) -> usize {
        const FACE_DEPTH: f32 = 20.0;
        const FACE_INSET: f32 = 6.0;
        let min_x = cell_x as f32 * NAV_CELL_WORLD_SIZE;
        let min_y = cell_y as f32 * NAV_CELL_WORLD_SIZE;
        let max_x = min_x + NAV_CELL_WORLD_SIZE;
        let max_y = min_y + NAV_CELL_WORLD_SIZE;

        let (query_min, query_max) = match face {
            0 => (
                Vec2::new(min_x - FACE_DEPTH, min_y + FACE_INSET),
                Vec2::new(min_x, max_y - FACE_INSET),
            ),
            1 => (
                Vec2::new(max_x, min_y + FACE_INSET),
                Vec2::new(max_x + FACE_DEPTH, max_y - FACE_INSET),
            ),
            2 => (
                Vec2::new(min_x + FACE_INSET, min_y - FACE_DEPTH),
                Vec2::new(max_x - FACE_INSET, min_y),
            ),
            3 => (
                Vec2::new(min_x + FACE_INSET, max_y),
                Vec2::new(max_x - FACE_INSET, max_y + FACE_DEPTH),
            ),
            _ => return 0,
        };

        let first = Self::spatial_cell(query_min);
        let last = Self::spatial_cell(query_max);
        let mut attackers = 0usize;
        for bucket_y in first.y..=last.y {
            for bucket_x in first.x..=last.x {
                let Some(bucket) = self.spatial_buckets.get(&NavCell {
                    x: bucket_x,
                    y: bucket_y,
                }) else {
                    continue;
                };
                for &index in bucket {
                    if self.alive[index] == 0 {
                        continue;
                    }
                    let position = self.positions[index];
                    if position.x >= query_min.x
                        && position.x <= query_max.x
                        && position.y >= query_min.y
                        && position.y <= query_max.y
                    {
                        attackers += 1;
                        if attackers == 2 {
                            return 2;
                        }
                    }
                }
            }
        }
        attackers
    }

    pub fn horde_count(&self) -> usize {
        self.alive_count.div_ceil(HORDE_MAX_SIZE)
    }

    /// Marks one world-space navigation cell as blocked/unblocked by a building.
    /// The normal navigation revision mechanism invalidates dependent caches.
    pub fn set_navigation_cell_blocked(&mut self, cell_x: i32, cell_y: i32, blocked: bool) -> bool {
        let changed = self.navigation.set_blocked(cell_x, cell_y, blocked);
        if changed && !blocked {
            let center = Vec2::new(
                (cell_x as f32 + 0.5) * NAV_CELL_WORLD_SIZE,
                (cell_y as f32 + 0.5) * NAV_CELL_WORLD_SIZE,
            );
            self.wake_sleepers_near(center, self.last_target);
        }
        changed
    }

    /// Building placement calls this only on a click. The construction and
    /// navigation cell is also one 32-unit spatial bucket, so occupancy checks
    /// inspect a tiny local list instead of scanning the whole crowd.
    pub fn is_navigation_cell_occupied(&self, cell_x: i32, cell_y: i32) -> bool {
        let buckets_per_cell = (NAV_CELL_WORLD_SIZE / SPATIAL_CELL_SIZE) as i32;
        let first_x = cell_x.saturating_mul(buckets_per_cell);
        let first_y = cell_y.saturating_mul(buckets_per_cell);
        let target = NavCell {
            x: cell_x,
            y: cell_y,
        };

        // Collision correction can move a zombie by a few world units
        // after the last spatial-hash rebuild. Inspect a one-bucket margin so
        // placement validation cannot miss a zombie crossing a bucket edge.
        for bucket_y in first_y.saturating_sub(1)..first_y.saturating_add(buckets_per_cell + 1) {
            for bucket_x in first_x.saturating_sub(1)..first_x.saturating_add(buckets_per_cell + 1)
            {
                let bucket = NavCell {
                    x: bucket_x,
                    y: bucket_y,
                };
                if let Some(indices) = self.spatial_buckets.get(&bucket) {
                    if indices.iter().any(|&index| {
                        self.alive[index] != 0
                            && NavCell::from_world(self.positions[index]) == target
                    }) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Instantly kills the nearest living zombie inside a circular world-space
    /// radius. Spatial buckets bound the query to local cells; no all-zombie
    /// scan or per-kill vector shifting is performed.
    pub fn kill_nearest_zombie_in_range(
        &mut self,
        center: Vec2,
        radius_world: f32,
    ) -> Option<Vec2> {
        let radius = radius_world.max(0.0);
        let radius_squared = radius * radius;
        let min_cell = Self::spatial_cell(center - Vec2::splat(radius));
        let max_cell = Self::spatial_cell(center + Vec2::splat(radius));
        let mut nearest: Option<(usize, f32)> = None;

        for cell_y in min_cell.y..=max_cell.y {
            for cell_x in min_cell.x..=max_cell.x {
                let Some(bucket) = self.spatial_buckets.get(&NavCell {
                    x: cell_x,
                    y: cell_y,
                }) else {
                    continue;
                };

                for &index in bucket {
                    if self.alive[index] == 0 {
                        continue;
                    }
                    let distance_squared = self.positions[index].distance_squared(center);
                    if distance_squared > radius_squared {
                        continue;
                    }
                    if nearest.is_none_or(|(_, best_distance)| distance_squared < best_distance) {
                        nearest = Some((index, distance_squared));
                    }
                }
            }
        }

        let (index, _) = nearest?;
        Some(self.mark_zombie_dead(index))
    }

    /// Finds the nearest living zombie inside a circular world-space radius.
    /// The spatial hash bounds the search to nearby buckets and does not mutate the crowd.
    pub fn nearest_zombie_position_in_range(
        &self,
        center: Vec2,
        radius_world: f32,
    ) -> Option<Vec2> {
        let radius = radius_world.max(0.0);
        let radius_squared = radius * radius;
        let min_cell = Self::spatial_cell(center - Vec2::splat(radius));
        let max_cell = Self::spatial_cell(center + Vec2::splat(radius));
        let mut nearest: Option<(Vec2, f32)> = None;

        for cell_y in min_cell.y..=max_cell.y {
            for cell_x in min_cell.x..=max_cell.x {
                let Some(bucket) = self.spatial_buckets.get(&NavCell {
                    x: cell_x,
                    y: cell_y,
                }) else {
                    continue;
                };
                for &index in bucket {
                    if self.alive[index] == 0 {
                        continue;
                    }
                    let position = self.positions[index];
                    let distance_squared = position.distance_squared(center);
                    if distance_squared <= radius_squared
                        && nearest.is_none_or(|(_, best)| distance_squared < best)
                    {
                        nearest = Some((position, distance_squared));
                    }
                }
            }
        }
        nearest.map(|(position, _)| position)
    }

    /// Finds the closest living zombie touched by a swept projectile segment.
    fn zombie_intersecting_segment_index(
        &self,
        start: Vec2,
        end: Vec2,
        hit_radius: f32,
    ) -> Option<usize> {
        let radius = hit_radius.max(0.0);
        let padding = Vec2::splat(radius);
        let min_cell = Self::spatial_cell(start.min(end) - padding);
        let max_cell = Self::spatial_cell(start.max(end) + padding);
        let segment = end - start;
        let segment_length_squared = segment.length_squared();
        let radius_squared = radius * radius;
        let mut hit: Option<(usize, f32)> = None;

        for cell_y in min_cell.y..=max_cell.y {
            for cell_x in min_cell.x..=max_cell.x {
                let Some(bucket) = self.spatial_buckets.get(&NavCell {
                    x: cell_x,
                    y: cell_y,
                }) else {
                    continue;
                };
                for &index in bucket {
                    if self.alive[index] == 0 {
                        continue;
                    }
                    let position = self.positions[index];
                    let t = if segment_length_squared > 0.0001 {
                        ((position - start).dot(segment) / segment_length_squared).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let closest = start + segment * t;
                    let distance_squared = position.distance_squared(closest);
                    if distance_squared <= radius_squared
                        && hit.is_none_or(|(_, best)| distance_squared < best)
                    {
                        hit = Some((index, distance_squared));
                    }
                }
            }
        }
        hit.map(|(index, _)| index)
    }

    /// Applies projectile damage to the closest intersected zombie. Returns its position
    /// whenever a hit occurs, even if the zombie survives and the projectile is consumed.
    pub fn damage_zombie_intersecting_segment(
        &mut self,
        start: Vec2,
        end: Vec2,
        hit_radius: f32,
        damage: f32,
    ) -> Option<Vec2> {
        let index = self.zombie_intersecting_segment_index(start, end, hit_radius)?;
        let hit_position = self.positions[index];
        self.health[index] = (self.health[index] - damage.max(0.0)).max(0.0);
        if self.health[index] <= 0.0 {
            self.mark_zombie_dead(index);
        }
        Some(hit_position)
    }

    /// Instant-kill variant retained for benchmarks and explicit one-hit effects.
    pub fn kill_zombie_intersecting_segment(
        &mut self,
        start: Vec2,
        end: Vec2,
        hit_radius: f32,
    ) -> Option<Vec2> {
        let index = self.zombie_intersecting_segment_index(start, end, hit_radius)?;
        Some(self.mark_zombie_dead(index))
    }

    fn mark_zombie_dead(&mut self, index: usize) -> Vec2 {
        let killed_position = self.positions[index];
        self.alive[index] = 0;
        self.alive_count = self.alive_count.saturating_sub(1);
        if self.collision_freeze_sleeping[index] != 0 {
            self.collision_freeze_sleeping[index] = 0;
            self.collision_freeze_sleeping_count =
                self.collision_freeze_sleeping_count.saturating_sub(1);
        }
        self.wake_sleepers_near(killed_position, self.last_target);

        // Keep the spatial hash and dense arrays untouched during turret
        // projectile processing. Queries already skip dead slots via alive[];
        // the next normal crowd update rebuilds the hash and compacts safely.
        killed_position
    }

    /// Packs living entities only after enough turret kills have accumulated.
    /// This keeps the normal per-shot operation O(1) while periodically
    /// restoring dense iteration and accurate horde ranges.
    fn compact_dead_slots(&mut self) {
        let mut write = 0usize;
        for read in 0..self.positions.len() {
            if self.alive[read] == 0 {
                continue;
            }

            if write != read {
                self.positions[write] = self.positions[read];
                self.previous_positions[write] = self.previous_positions[read];
                self.strengths[write] = self.strengths[read];
                self.displacements[write] = self.displacements[read];
                self.health[write] = self.health[read];
                self.velocities[write] = self.velocities[read];
                self.next_velocities[write] = self.next_velocities[read];
                self.event_steering_state[write] = self.event_steering_state[read];
                self.separation_memory[write] = self.separation_memory[read];
                self.stuck_ticks[write] = self.stuck_ticks[read];
                self.sleeping_until_tick[write] = self.sleeping_until_tick[read];
                self.collision_freeze_sleeping[write] = self.collision_freeze_sleeping[read];
                self.collision_freeze_blocked_seconds[write] =
                    self.collision_freeze_blocked_seconds[read];
                self.collision_freeze_last_check_position[write] =
                    self.collision_freeze_last_check_position[read];
                self.collision_freeze_last_check_tick[write] =
                    self.collision_freeze_last_check_tick[read];
                self.collision_freeze_cooldown_until[write] =
                    self.collision_freeze_cooldown_until[read];
                self.collision_due[write] = self.collision_due[read];
                self.custom_targets[write] = self.custom_targets[read];
            }
            self.alive[write] = 1;
            write += 1;
        }

        self.positions.truncate(write);
        self.previous_positions.truncate(write);
        self.strengths.truncate(write);
        self.displacements.truncate(write);
        self.health.truncate(write);
        self.velocities.truncate(write);
        self.next_velocities.truncate(write);
        self.event_steering_state.truncate(write);
        self.separation_memory.truncate(write);
        self.stuck_ticks.truncate(write);
        self.sleeping_until_tick.truncate(write);
        self.collision_freeze_sleeping.truncate(write);
        self.collision_freeze_blocked_seconds.truncate(write);
        self.collision_freeze_last_check_position.truncate(write);
        self.collision_freeze_last_check_tick.truncate(write);
        self.collision_freeze_cooldown_until.truncate(write);
        self.collision_due.truncate(write);
        self.alive.truncate(write);
        self.collision_freeze_sleeping_count = self
            .collision_freeze_sleeping
            .iter()
            .map(|&state| state as usize)
            .sum();
        self.custom_targets.truncate(write);
        self.alive_count = write;

        self.hordes.clear();
        for start in (0..write).step_by(HORDE_MAX_SIZE) {
            self.hordes.push(Horde {
                start,
                len: (write - start).min(HORDE_MAX_SIZE),
            });
        }
        self.rebuild_spatial_hash();
    }

    /// Returns diagnostics for the most recently completed simulation update.
    pub fn diagnostics(&self) -> ZombieFrameDiagnostics {
        self.last_diagnostics
    }

    /// Sets local separation/collision behavior. Normal game instances retain
    /// the production defaults; this is primarily used by the isolated benchmark.
    pub fn set_behavior_config(&mut self, config: CrowdBehaviorConfig) {
        self.behavior_config = config.sanitized();
        if !self.behavior_config.collision_freeze_enabled {
            self.collision_freeze_sleeping.fill(0);
            self.collision_freeze_blocked_seconds.fill(0.0);
            self.collision_freeze_sleeping_count = 0;
        }
    }

    /// Returns the effective configuration after runtime sanitization.
    pub fn behavior_config(&self) -> CrowdBehaviorConfig {
        self.behavior_config
    }

    /// Returns bounded-cost diagnostics about current crowd density and motion.
    /// Spatial-neighbor statistics sample at most 4,096 zombies and use the same
    /// bounded, spatially distributed bucket sampling as the simulation queries.
    /// Counts living zombies at or beyond a world-space X coordinate.
    /// Used by the independent bottleneck benchmark to measure actual passage throughput.
    pub fn count_alive_at_or_beyond_x(&self, world_x: f32) -> usize {
        self.positions
            .iter()
            .zip(self.alive.iter())
            .filter(|(position, alive)| **alive != 0 && position.x >= world_x)
            .count()
    }

    pub fn behavior_metrics(&self, target: Vec2) -> ZombieBehaviorMetrics {
        const MAX_SAMPLED_ZOMBIES: usize = 4_096;
        const STOPPED_SPEED: f32 = ZOMBIE_SPEED * 0.1;

        if self.alive_count == 0 {
            return ZombieBehaviorMetrics::default();
        }

        let mut bucket_populations = Vec::with_capacity(self.spatial_buckets.len());
        for bucket in self.spatial_buckets.values() {
            let population = bucket
                .iter()
                .filter(|&&index| self.alive.get(index).copied().unwrap_or(0) != 0)
                .count();
            if population > 0 {
                bucket_populations.push(population);
            }
        }
        bucket_populations.sort_unstable();
        let occupied_buckets = bucket_populations.len();
        let max_bucket_population = bucket_populations.last().copied().unwrap_or(0);
        let p95_bucket_population = if bucket_populations.is_empty() {
            0
        } else {
            let index = ((bucket_populations.len() - 1) as f64 * 0.95).ceil() as usize;
            bucket_populations[index.min(bucket_populations.len() - 1)]
        };

        let sample_stride = self.positions.len().div_ceil(MAX_SAMPLED_ZOMBIES).max(1);
        let mut sampled_zombies = 0usize;
        let mut total_neighbors = 0usize;
        let mut maximum_neighbors = 0usize;
        let mut zombies_with_overlap = 0usize;
        let mut overlap_neighbors = 0usize;
        let mut penetration_sum = 0.0_f64;
        let mut penetration_count = 0usize;
        let mut maximum_penetration = 0.0_f64;
        let mut separation_candidates_total = 0usize;
        let mut separation_candidates_max = 0usize;
        let mut collision_candidates_total = 0usize;
        let mut collision_candidates_max = 0usize;
        let mut speed_sum = 0.0_f64;
        let mut stopped_zombies = 0usize;
        let separation_radius =
            if self.behavior_config.separation_mode == SeparationMode::OverlapOnly {
                self.behavior_config.collision_diameter
            } else {
                self.behavior_config.separation_radius
            };
        let separation_radius_squared = separation_radius.powi(2);
        let collision_diameter = self.behavior_config.collision_diameter;
        let collision_diameter_squared = collision_diameter * collision_diameter;
        let mut distance_to_target_sum = 0.0_f64;
        let mut steering_alignment_sum = 0.0_f64;
        let mut progress_sum = 0.0_f64;
        let mut zombies_making_progress = 0usize;
        for index in 0..self.positions.len() {
            if self.alive[index] == 0 {
                continue;
            }
            let speed = self.velocities[index].length();
            speed_sum += speed as f64;
            if speed < STOPPED_SPEED {
                stopped_zombies += 1;
            }
            let previous_distance = self.previous_positions[index].distance(target);
            let current_distance = self.positions[index].distance(target);
            // Velocities are assigned by steering/integration and are not
            // changed by the later positional collision-correction phase.
            // Positive projection means steering intended to move toward target.
            let target_direction = (target - self.positions[index]).normalize_or_zero();
            steering_alignment_sum += self.velocities[index].dot(target_direction) as f64;
            let progress = previous_distance - current_distance;
            distance_to_target_sum += current_distance as f64;
            progress_sum += progress as f64;
            if progress > 0.001 {
                zombies_making_progress += 1;
            }
        }

        for index in (0..self.positions.len()).step_by(sample_stride) {
            if self.alive[index] == 0 {
                continue;
            }
            sampled_zombies += 1;
            let position = self.positions[index];
            let cell = Self::spatial_cell(position);
            let mut neighbors = 0usize;
            let mut overlaps_for_zombie = 0usize;
            let mut separation_candidates_for_zombie = 0usize;
            let mut collision_candidates_for_zombie = 0usize;
            for offset_y in -1..=1 {
                for offset_x in -1..=1 {
                    let neighbor_cell = NavCell {
                        x: cell.x + offset_x,
                        y: cell.y + offset_y,
                    };
                    let Some(bucket) = self.spatial_buckets.get(&neighbor_cell) else {
                        continue;
                    };
                    if bucket.is_empty() {
                        continue;
                    }
                    let candidate_count = if self.behavior_config.solver == CrowdSolver::HardBody {
                        bucket.len()
                    } else {
                        bucket.len().min(MAX_NEIGHBOR_CANDIDATES_PER_BUCKET)
                    };
                    let start =
                        Self::neighbor_sample_start(index, cell, offset_x, offset_y, bucket.len());
                    for candidate in 0..candidate_count {
                        let bucket_offset =
                            (start + candidate * bucket.len() / candidate_count) % bucket.len();
                        let other_index = bucket[bucket_offset];
                        if self.behavior_config.separation_mode != SeparationMode::Disabled {
                            separation_candidates_for_zombie += 1;
                        }
                        if self.behavior_config.collision_enabled {
                            collision_candidates_for_zombie += 1;
                        }
                        if other_index == index || self.alive[other_index] == 0 {
                            continue;
                        }
                        let distance_squared =
                            position.distance_squared(self.positions[other_index]);
                        if distance_squared < separation_radius_squared {
                            neighbors += 1;
                        }
                        if distance_squared < collision_diameter_squared {
                            overlaps_for_zombie += 1;
                            let penetration = (collision_diameter - distance_squared.sqrt()) as f64;
                            penetration_sum += penetration;
                            penetration_count += 1;
                            maximum_penetration = maximum_penetration.max(penetration);
                        }
                    }
                }
            }
            total_neighbors += neighbors;
            maximum_neighbors = maximum_neighbors.max(neighbors);
            separation_candidates_total += separation_candidates_for_zombie;
            separation_candidates_max =
                separation_candidates_max.max(separation_candidates_for_zombie);
            collision_candidates_total += collision_candidates_for_zombie;
            collision_candidates_max =
                collision_candidates_max.max(collision_candidates_for_zombie);
            overlap_neighbors += overlaps_for_zombie;
            if overlaps_for_zombie > 0 {
                zombies_with_overlap += 1;
            }
        }

        let sampled = sampled_zombies.max(1) as f64;
        ZombieBehaviorMetrics {
            zombie_count: self.alive_count,
            sampled_zombies,
            occupied_spatial_buckets: occupied_buckets,
            mean_zombies_per_occupied_bucket: if occupied_buckets > 0 {
                self.alive_count as f64 / occupied_buckets as f64
            } else {
                0.0
            },
            p95_zombies_per_bucket: p95_bucket_population,
            max_zombies_in_bucket: max_bucket_population,
            sampled_mean_neighbors_within_separation_radius: total_neighbors as f64 / sampled,
            sampled_max_neighbors_within_separation_radius: maximum_neighbors,
            sampled_zombies_with_overlap_percent: zombies_with_overlap as f64 / sampled * 100.0,
            sampled_mean_overlap_neighbors: overlap_neighbors as f64 / sampled,
            sampled_mean_penetration_depth: if penetration_count > 0 {
                penetration_sum / penetration_count as f64
            } else {
                0.0
            },
            sampled_max_penetration_depth: maximum_penetration,
            sampled_separation_candidates_examined_total: separation_candidates_total,
            sampled_separation_candidates_examined_mean_per_zombie: separation_candidates_total
                as f64
                / sampled,
            sampled_separation_candidates_examined_max_per_zombie: separation_candidates_max,
            sampled_collision_candidates_examined_total: collision_candidates_total,
            sampled_collision_candidates_examined_mean_per_zombie: collision_candidates_total
                as f64
                / sampled,
            sampled_collision_candidates_examined_max_per_zombie: collision_candidates_max,
            average_speed: speed_sum / self.alive_count as f64,
            stopped_zombies_percent: stopped_zombies as f64 / self.alive_count as f64 * 100.0,
            average_distance_to_target: distance_to_target_sum / self.alive_count as f64,
            average_steering_alignment_toward_target: steering_alignment_sum
                / self.alive_count as f64,
            average_progress_toward_target_per_update: progress_sum / self.alive_count as f64,
            zombies_making_progress_percent: zombies_making_progress as f64
                / self.alive_count as f64
                * 100.0,
        }
    }

    /// Overrides the portal Flow Field LRU capacity for controlled benchmarks.
    /// Production crowds keep the conservative default unless explicitly changed.
    pub fn set_portal_flow_field_cache_capacity(&mut self, capacity: usize) {
        self.portal_flow_cache_capacity_override = Some(capacity.max(1));
        while self.portal_flow_fields.len() > capacity.max(1) {
            self.portal_flow_fields.pop_back();
        }
    }

    /// Repositions debug zombies in a deterministic square grid for repeatable
    /// stress tests. Interpolation and velocity state are reset as well.
    pub fn spread_debug_zombies(&mut self, center: Vec2, spacing_world: f32) {
        if self.is_empty() {
            return;
        }

        let spacing = spacing_world.max(COLLISION_DIAMETER * 1.5);
        let columns = (self.alive_count as f64).sqrt().ceil() as usize;
        let rows = self.alive_count.div_ceil(columns);
        let half_width = columns.saturating_sub(1) as f32 * 0.5;
        let half_height = rows.saturating_sub(1) as f32 * 0.5;

        let mut living_index = 0usize;
        for index in 0..self.positions.len() {
            if self.alive[index] == 0 {
                continue;
            }
            let column = (living_index % columns) as f32;
            let row = (living_index / columns) as f32;
            let position = center
                + Vec2::new(
                    (column - half_width) * spacing,
                    (row - half_height) * spacing,
                );
            self.positions[index] = position;
            self.previous_positions[index] = position;
            self.velocities[index] = Vec2::ZERO;
            self.next_velocities[index] = Vec2::ZERO;
            living_index += 1;
        }

        self.rebuild_spatial_hash();
    }

    /// Places every living debug zombie at exactly the same point.
    /// Intended for controlled crowd-behavior stress tests.
    pub fn stack_debug_zombies(&mut self, position: Vec2) {
        for index in 0..self.positions.len() {
            if self.alive[index] == 0 {
                continue;
            }
            self.positions[index] = position;
            self.previous_positions[index] = position;
            self.velocities[index] = Vec2::ZERO;
            self.next_velocities[index] = Vec2::ZERO;
        }
        self.rebuild_spatial_hash();
    }

    /// Adds one manually requested debug wave. There is intentionally no timer,
    /// world event, day/night hook, or automatic spawn system in this prototype.
    pub fn spawn_debug_wave(&mut self, center: Vec2) -> Result<usize, TryReserveError> {
        self.spawn_debug_zombies(center, DEBUG_WAVE_SIZE)
    }

    /// Spawns a distinct horde whose members all share this horde's independent
    /// destination. Storage remains dense and uses the existing spatial hash.
    pub fn spawn_night_group(
        &mut self,
        center: Vec2,
        requested: usize,
        destination: Vec2,
    ) -> Result<usize, TryReserveError> {
        let first_index = self.positions.len();
        let added = self.spawn_debug_zombies(center, requested)?;
        for target in &mut self.custom_targets[first_index..first_index + added] {
            *target = Some(destination);
        }
        Ok(added)
    }

    /// Adds the exact requested amount. There is no artificial population cap:
    /// the only limit is whether every simulation array can reserve the memory.
    /// All reservations happen before inserting the first zombie, so allocation
    /// failure never leaves a partially-created wave.
    pub fn spawn_debug_zombies(
        &mut self,
        center: Vec2,
        requested: usize,
    ) -> Result<usize, TryReserveError> {
        if requested == 0 {
            return Ok(0);
        }

        self.positions.try_reserve(requested)?;
        self.previous_positions.try_reserve(requested)?;
        self.strengths.try_reserve(requested)?;
        self.displacements.try_reserve(requested)?;
        self.health.try_reserve(requested)?;
        self.alive.try_reserve(requested)?;
        self.custom_targets.try_reserve(requested)?;
        self.velocities.try_reserve(requested)?;
        self.next_velocities.try_reserve(requested)?;
        self.stuck_ticks.try_reserve(requested)?;
        self.sleeping_until_tick.try_reserve(requested)?;
        self.collision_freeze_sleeping.try_reserve(requested)?;
        self.collision_freeze_blocked_seconds
            .try_reserve(requested)?;
        self.collision_freeze_last_check_position
            .try_reserve(requested)?;
        self.collision_freeze_last_check_tick
            .try_reserve(requested)?;
        self.collision_freeze_cooldown_until
            .try_reserve(requested)?;
        self.collision_due.try_reserve(requested)?;
        self.hordes
            .try_reserve(requested.div_ceil(HORDE_MAX_SIZE))?;

        let amount = requested;

        // Refresh once before placement so per-cell counts and spacing checks
        // include all currently living zombies, even after collision corrections.
        self.rebuild_spatial_hash();

        let origin = NavCell::from_world(center);
        let mut spawned = 0usize;

        // Visit square rings around the spawn center. Keeping a 220-unit safety
        // radius preserves the previous distance from the player while the
        // occupied area expands only as much as this wave requires.
        'rings: for radius in 0_i32.. {
            if radius == 0 {
                self.try_spawn_in_cell(origin, center, amount, &mut spawned);
            } else {
                let bottom_y = origin.y.saturating_sub(radius);
                for offset_x in -radius..=radius {
                    let cell = NavCell {
                        x: origin.x.saturating_add(offset_x),
                        y: bottom_y,
                    };
                    self.try_spawn_in_cell(cell, center, amount, &mut spawned);
                    if spawned == amount {
                        break 'rings;
                    }
                }

                let right_x = origin.x.saturating_add(radius);
                for offset_y in (-radius + 1)..=radius {
                    let cell = NavCell {
                        x: right_x,
                        y: origin.y.saturating_add(offset_y),
                    };
                    self.try_spawn_in_cell(cell, center, amount, &mut spawned);
                    if spawned == amount {
                        break 'rings;
                    }
                }

                let top_y = origin.y.saturating_add(radius);
                for offset_x in (-radius..radius).rev() {
                    let cell = NavCell {
                        x: origin.x.saturating_add(offset_x),
                        y: top_y,
                    };
                    self.try_spawn_in_cell(cell, center, amount, &mut spawned);
                    if spawned == amount {
                        break 'rings;
                    }
                }

                let left_x = origin.x.saturating_sub(radius);
                for offset_y in ((-radius + 1)..radius).rev() {
                    let cell = NavCell {
                        x: left_x,
                        y: origin.y.saturating_add(offset_y),
                    };
                    self.try_spawn_in_cell(cell, center, amount, &mut spawned);
                    if spawned == amount {
                        break 'rings;
                    }
                }
            }
        }

        Ok(spawned)
    }

    /// Attempts the three staggered spawn slots inside one world block. The
    /// spatial hash is updated as each zombie is inserted, so later slots and
    /// later cells immediately account for the newly spawned entities.
    fn try_spawn_in_cell(
        &mut self,
        cell: NavCell,
        spawn_center: Vec2,
        requested: usize,
        spawned: &mut usize,
    ) {
        if *spawned >= requested || !self.navigation.is_walkable(cell) {
            return;
        }

        let mut cell_population = self
            .spatial_buckets
            .get(&cell)
            .map(|bucket| {
                bucket
                    .iter()
                    .filter(|&&index| self.alive[index] != 0)
                    .count()
            })
            .unwrap_or(0);
        if cell_population >= MAX_ZOMBIES_PER_SPAWN_CELL {
            return;
        }

        let cell_origin = Vec2::new(
            cell.x as f32 * NAV_CELL_WORLD_SIZE,
            cell.y as f32 * NAV_CELL_WORLD_SIZE,
        );
        let minimum_distance_squared = SPAWN_MIN_SEPARATION * SPAWN_MIN_SEPARATION;
        let center_exclusion_squared =
            SPAWN_MIN_DISTANCE_FROM_CENTER * SPAWN_MIN_DISTANCE_FROM_CENTER;
        for (offset_x, offset_y) in SPAWN_SLOT_OFFSETS {
            if *spawned >= requested || cell_population >= MAX_ZOMBIES_PER_SPAWN_CELL {
                break;
            }

            let position = cell_origin + Vec2::new(offset_x, offset_y);
            if position.distance_squared(spawn_center) < center_exclusion_squared
                || !self.spawn_position_is_clear(position, minimum_distance_squared)
            {
                continue;
            }

            let index = self.positions.len();
            if *spawned % HORDE_MAX_SIZE == 0 {
                self.hordes.push(Horde {
                    start: index,
                    len: 0,
                });
            }

            if self.spawn_stats_remaining == 0 {
                let seed = self.spawn_stats_group_index.wrapping_add(1);
                let pick = |salt: u64, count: u64| -> u64 {
                    let mut value = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(salt);
                    value ^= value >> 30;
                    value = value.wrapping_mul(0xBF58_476D_1CE4_E5B9);
                    value ^= value >> 27;
                    value = value.wrapping_mul(0x94D0_49BB_1331_11EB);
                    value ^= value >> 31;
                    value % count
                };
                self.current_spawn_strength = (10 + pick(0xA076_1D64_78BD_642F, 5) * 10) as u8;
                self.current_spawn_displacement = (10 + pick(0xE703_7ED1_A0B4_28DB, 5) * 5) as u8;
                self.current_spawn_health = (20 + pick(0x8EBC_6AF0_9C88_C6E3, 5) * 10) as f32;
                self.spawn_stats_group_index = self.spawn_stats_group_index.wrapping_add(1);
                self.spawn_stats_remaining = 5;
            }
            self.strengths.push(self.current_spawn_strength);
            self.displacements.push(self.current_spawn_displacement);
            self.health.push(self.current_spawn_health);
            self.spawn_stats_remaining -= 1;

            self.positions.push(position);
            self.previous_positions.push(position);
            self.alive.push(1);
            self.custom_targets.push(None);
            self.alive_count += 1;
            self.velocities.push(Vec2::ZERO);
            self.next_velocities.push(Vec2::ZERO);
            self.event_steering_state.push((
                NavCell {
                    x: i32::MIN,
                    y: i32::MIN,
                },
                NavCell {
                    x: i32::MIN,
                    y: i32::MIN,
                },
                u64::MAX,
            ));
            self.stuck_ticks.push(0);
            self.sleeping_until_tick.push(0);
            self.collision_freeze_sleeping.push(0);
            self.collision_freeze_blocked_seconds.push(0.0);
            self.collision_freeze_last_check_position.push(position);
            self.collision_freeze_last_check_tick
                .push(self.simulation_tick);
            self.collision_freeze_cooldown_until.push(0);
            self.collision_due.push(0);

            self.spatial_buckets.entry(cell).or_default().push(index);
            cell_population += 1;
            *spawned += 1;

            if let Some(horde) = self.hordes.last_mut() {
                horde.len += 1;
            }
        }
    }

    /// Checks the candidate and its eight neighboring spatial buckets. A
    /// 16-unit separation is smaller than one 32-unit bucket, so this 3x3
    /// query finds every living zombie that could be too close.
    fn spawn_position_is_clear(&self, candidate: Vec2, minimum_distance_squared: f32) -> bool {
        let cell = Self::spatial_cell(candidate);
        for offset_y in -1..=1 {
            for offset_x in -1..=1 {
                let neighbor_cell = NavCell {
                    x: cell.x.saturating_add(offset_x),
                    y: cell.y.saturating_add(offset_y),
                };
                let Some(bucket) = self.spatial_buckets.get(&neighbor_cell) else {
                    continue;
                };

                for &index in bucket {
                    if self.alive[index] != 0
                        && self.positions[index].distance_squared(candidate)
                            < minimum_distance_squared
                    {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Removes all test zombies but retains vector/hash capacities for reuse.
    pub fn clear(&mut self) {
        self.positions.clear();
        self.previous_positions.clear();
        self.strengths.clear();
        self.displacements.clear();
        self.health.clear();
        self.spawn_stats_remaining = 0;
        self.spawn_stats_group_index = 0;
        self.current_spawn_strength = 0;
        self.current_spawn_displacement = 0;
        self.current_spawn_health = 0.0;
        self.velocities.clear();
        self.next_velocities.clear();
        self.event_steering_state.clear();
        self.stuck_ticks.clear();
        self.sleeping_until_tick.clear();
        self.collision_freeze_sleeping.clear();
        self.collision_freeze_blocked_seconds.clear();
        self.collision_freeze_last_check_position.clear();
        self.collision_freeze_last_check_tick.clear();
        self.collision_freeze_cooldown_until.clear();
        self.collision_freeze_wakeups_pending = 0;
        self.collision_freeze_sleeping_count = 0;
        self.collision_due.clear();
        self.alive.clear();
        self.custom_targets.clear();
        self.structure_targets.clear();
        self.spatial_entries.clear();
        self.alive_count = 0;
        self.hordes.clear();
        for bucket in self.spatial_buckets.values_mut() {
            bucket.clear();
        }
        self.flow_fields.clear();
        self.portal_flow_fields.clear();
        self.source_nodes.clear();
        self.aggregate_uic_grid.clear();
        self.aggregate_uic_scratch.clear();
        self.aggregate_uic_gradient_scratch.clear();
        self.last_diagnostics = ZombieFrameDiagnostics::default();
    }

    /// Detects a persistently blocked unit using a bounded local crowd query.
    /// Two nearby agents are enough to avoid sleeping isolated units against walls.
    fn has_crowd_blocking_neighbors(
        positions: &[Vec2],
        alive: &[u8],
        spatial_buckets: &HashMap<NavCell, Vec<usize>>,
        index: usize,
        position: Vec2,
        radius: f32,
    ) -> bool {
        let cell = Self::spatial_cell(position);
        let radius_squared = radius * radius;
        let mut close_neighbors = 0usize;
        for offset_y in -1..=1 {
            for offset_x in -1..=1 {
                let neighbor_cell = NavCell {
                    x: cell.x + offset_x,
                    y: cell.y + offset_y,
                };
                let Some(bucket) = spatial_buckets.get(&neighbor_cell) else {
                    continue;
                };
                let count = bucket.len().min(MAX_NEIGHBOR_CANDIDATES_PER_BUCKET);
                let start =
                    Self::neighbor_sample_start(index, cell, offset_x, offset_y, bucket.len());
                for candidate in 0..count {
                    let bucket_offset = (start + candidate * bucket.len() / count) % bucket.len();
                    let other = bucket[bucket_offset];
                    if other == index || alive[other] == 0 {
                        continue;
                    }
                    if position.distance_squared(positions[other]) < radius_squared {
                        close_neighbors += 1;
                        if close_neighbors >= 2 {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    fn collision_freeze_can_wake(&self, index: usize, target: Vec2) -> bool {
        if self.alive.get(index).copied().unwrap_or(0) == 0 {
            return false;
        }
        let position = self.positions[index];
        let (selected_target, _) =
            Self::preferred_target(position, target, &self.structure_targets);
        let direction = (selected_target - position).normalize_or_zero();
        if direction == Vec2::ZERO {
            return false;
        }
        let candidate = position + direction * self.behavior_config.collision_diameter;
        if !self.navigation.is_walkable(NavCell::from_world(candidate)) {
            return false;
        }
        let cell = Self::spatial_cell(candidate);
        let radius_squared = self.behavior_config.collision_diameter.powi(2);
        let mut blockers = 0usize;
        for oy in -1..=1 {
            for ox in -1..=1 {
                if let Some(bucket) = self.spatial_buckets.get(&NavCell {
                    x: cell.x + ox,
                    y: cell.y + oy,
                }) {
                    for &other in bucket {
                        if other != index
                            && self.alive[other] != 0
                            && candidate.distance_squared(self.positions[other]) < radius_squared
                        {
                            blockers += 1;
                            if blockers >= 2 {
                                return false;
                            }
                        }
                    }
                }
            }
        }
        true
    }

    /// Local event wake: inspect only the nine Spatial Hash buckets around a death,
    /// a departing neighbor, or a newly opened obstacle cell.
    fn wake_sleepers_near(&mut self, event_position: Vec2, target: Vec2) -> usize {
        if !self.behavior_config.collision_freeze_enabled
            || self.collision_freeze_sleeping_count == 0
        {
            return 0;
        }
        let center = Self::spatial_cell(event_position);
        let radius_squared = (SPATIAL_CELL_SIZE * 2.0).powi(2);
        let mut woken = 0usize;
        for oy in -1..=1 {
            for ox in -1..=1 {
                let cell = NavCell {
                    x: center.x + ox,
                    y: center.y + oy,
                };
                let Some(bucket) = self.spatial_buckets.get(&cell) else {
                    continue;
                };
                for &index in bucket {
                    if self.collision_freeze_sleeping[index] == 0
                        || self.alive[index] == 0
                        || self.positions[index].distance_squared(event_position) > radius_squared
                    {
                        continue;
                    }
                    if self.collision_freeze_can_wake(index, target) {
                        self.collision_freeze_sleeping[index] = 0;
                        self.collision_freeze_sleeping_count =
                            self.collision_freeze_sleeping_count.saturating_sub(1);
                        self.collision_freeze_blocked_seconds[index] = 0.0;
                        self.collision_freeze_last_check_position[index] = self.positions[index];
                        self.collision_freeze_last_check_tick[index] = self.simulation_tick;
                        self.collision_freeze_cooldown_until[index] = self.simulation_tick
                            + self.behavior_config.collision_freeze_wake_cooldown_ticks as u64;
                        self.velocities[index] = Vec2::ZERO;
                        self.next_velocities[index] = Vec2::ZERO;
                        self.collision_due[index] = 0;
                        woken += 1;
                    }
                }
            }
        }
        self.collision_freeze_wakeups_pending += woken;
        woken
    }

    pub fn update(&mut self, delta_seconds: f32, target: Vec2) {
        let update_started = Instant::now();
        self.last_target = target;

        // Kills only mark slots as dead. Move the expensive array compaction
        // out of turret/projectile processing and perform it at a safe update
        // boundary, including the case where the last zombie was killed.
        let dead_count = self.positions.len().saturating_sub(self.alive_count);
        if dead_count > 0
            && (self.alive_count == 0 || dead_count >= 128.max(self.positions.len() / 8))
        {
            self.compact_dead_slots();
        }

        if self.is_empty() || delta_seconds <= 0.0 {
            return;
        }

        let mut diagnostics = ZombieFrameDiagnostics::default();
        let target_cell = NavCell::from_world(target);
        let flow_anchor = target_cell.flow_anchor();
        let has_navigation_obstacles = self.navigation.has_obstacles();

        // On an open map the shortest path is always the direct segment to the
        // current target. Building grid gradients and hierarchical routes in
        // this case creates artificial lanes and sends zombies toward the
        // coarse flow-field anchor instead of the actual player position.
        if has_navigation_obstacles {
            // Keep a tiny LRU cache of destination fields. Player movement
            // inside the target sector reuses the current field.
            let flow_started = Instant::now();
            if let Some(cached_index) = self
                .flow_fields
                .iter()
                .position(|field| !field.is_stale(flow_anchor, &self.navigation))
            {
                diagnostics.flow_field_cache_hit = true;
                if cached_index != 0 {
                    let cached = self
                        .flow_fields
                        .remove(cached_index)
                        .expect("cache index exists");
                    self.flow_fields.push_front(cached);
                }
            } else {
                self.flow_fields
                    .push_front(FlowField::build(flow_anchor, &self.navigation));
                while self.flow_fields.len() > FLOW_FIELD_CACHE_CAPACITY {
                    self.flow_fields.pop_back();
                }
            }
            diagnostics.flow_field_ms = flow_started.elapsed().as_secs_f64() * 1_000.0;
        } else {
            // There is no obstacle to route around, so do not keep or rebuild
            // pathfinding data that the steering pass cannot use.
            self.flow_fields.clear();
            self.portal_flow_fields.clear();
        }

        let tick = self.simulation_tick;
        self.simulation_tick = self.simulation_tick.wrapping_add(1);

        // The spatial index reflects the crowd's latest completed movement step.
        let spatial_started = Instant::now();
        self.rebuild_spatial_hash();
        diagnostics.spatial_hash_ms += spatial_started.elapsed().as_secs_f64() * 1_000.0;
        let zombie_count = self.positions.len();
        if self.behavior_config.collision_freeze_enabled && self.collision_freeze_sleeping_count > 0
        {
            let freeze_started = Instant::now();
            let phases = self.behavior_config.collision_freeze_safety_phases;
            let phase = tick as usize % phases;
            for index in (phase..zombie_count).step_by(phases) {
                if self.collision_freeze_sleeping[index] != 0
                    && self.collision_freeze_can_wake(index, target)
                {
                    self.collision_freeze_sleeping[index] = 0;
                    self.collision_freeze_sleeping_count =
                        self.collision_freeze_sleeping_count.saturating_sub(1);
                    self.collision_freeze_blocked_seconds[index] = 0.0;
                    self.collision_freeze_last_check_position[index] = self.positions[index];
                    self.collision_freeze_last_check_tick[index] = tick;
                    self.collision_freeze_cooldown_until[index] =
                        tick + self.behavior_config.collision_freeze_wake_cooldown_ticks as u64;
                    self.collision_freeze_wakeups_pending += 1;
                }
            }
            diagnostics.collision_freeze_ms += freeze_started.elapsed().as_secs_f64() * 1_000.0;
        }
        if self.behavior_config.solver == CrowdSolver::AggregateUic {
            self.rebuild_aggregate_uic_grid();
        } else {
            self.aggregate_uic_grid.clear();
        }
        self.next_velocities.resize(zombie_count, Vec2::ZERO);
        self.separation_memory.resize(zombie_count, Vec2::ZERO);
        self.stuck_ticks.resize(zombie_count, 0);
        self.sleeping_until_tick.resize(zombie_count, 0);
        self.collision_due.resize(zombie_count, 0);
        // Invalidate topology-dependent caches before borrowing the active field.
        self.invalidate_navigation_caches();

        self.source_nodes.clear();
        let mut portal_targets: HashMap<SectorNode, NavCell> = HashMap::new();

        if has_navigation_obstacles {
            // Allocate only when this update actually needs hierarchical routing.
            // resize reuses capacity retained from previous obstacle-heavy updates.
            self.source_nodes.resize(zombie_count, None);
            // Only zombies outside the detailed field need hierarchical routing.
            // Zombies sharing a connected sector component reuse the same portal.
            let main_field_origin = self
                .flow_fields
                .front()
                .expect("obstacle navigation requires a destination flow field")
                .origin;
            let route_started = Instant::now();
            let goal_cell = self
                .flow_fields
                .front()
                .expect("obstacle navigation requires a destination flow field")
                .goal_cell
                .unwrap_or(flow_anchor);
            let goal_node = self
                .sector_navigator
                .node_for_cell(goal_cell, &self.navigation);
            let mut route_waypoints: HashMap<SectorNode, Option<Vec2>> = HashMap::new();

            for (index, position) in self.positions.iter().enumerate() {
                if self.alive[index] == 0 {
                    continue;
                }
                let source_cell = NavCell::from_world(*position);
                if FlowField::index_in(main_field_origin, source_cell).is_some() {
                    continue;
                }
                let source_node = self
                    .sector_navigator
                    .node_for_cell(source_cell, &self.navigation);
                if let (Some(source_node), Some(goal_node)) = (source_node, goal_node) {
                    if !route_waypoints.contains_key(&source_node) {
                        let key = (source_node, goal_node);
                        let waypoint = if let Some(cached) = self.sector_route_cache.get(&key) {
                            diagnostics.route_cache_hits += 1;
                            *cached
                        } else {
                            diagnostics.route_cache_misses += 1;
                            let calculated = self.sector_navigator.route_waypoint(
                                source_node,
                                goal_node,
                                goal_cell,
                                &self.navigation,
                            );
                            if self.sector_route_cache.len() >= SECTOR_ROUTE_CACHE_CAPACITY {
                                self.sector_route_cache.clear();
                            }
                            self.sector_route_cache.insert(key, calculated);
                            calculated
                        };
                        route_waypoints.insert(source_node, waypoint);
                    }
                }
                self.source_nodes[index] = source_node;
            }
            diagnostics.route_planning_ms = route_started.elapsed().as_secs_f64() * 1_000.0;
            diagnostics.source_sector_count = route_waypoints.len();
            for source_node in self.source_nodes.iter().flatten() {
                if route_waypoints
                    .get(source_node)
                    .copied()
                    .flatten()
                    .is_none()
                {
                    diagnostics.unresolved_source_zombies += 1;
                }
            }

            // Build/reuse one local flow field per distinct next portal so
            // distant zombies follow obstacle-aware gradients.
            let portal_started = Instant::now();
            for (&source_node, waypoint) in &route_waypoints {
                if let Some(waypoint) = waypoint {
                    let portal_cell = NavCell::from_world(*waypoint);
                    portal_targets.insert(source_node, portal_cell);
                    if self.ensure_portal_flow_field(source_node, portal_cell) {
                        diagnostics.portal_cache_hits += 1;
                    } else {
                        diagnostics.portal_cache_misses += 1;
                    }
                }
            }
            diagnostics.portal_flow_build_ms = portal_started.elapsed().as_secs_f64() * 1_000.0;
            diagnostics.distinct_portal_count = portal_targets.len();
        }

        // Optional congestion sleeping is deliberately benchmark-only by default.
        // Detection is a cheap bounded neighborhood check; sleeping zombies remain
        // in the spatial hash and are periodically reactivated with stable phase offsets.
        if self.behavior_config.stuck_sleep_enabled
            || self.behavior_config.stuck_detection_enabled
            || self.behavior_config.sleep_wake_enabled
        {
            let detection_started = Instant::now();
            let wake_interval = self.behavior_config.stuck_wake_interval_ticks as u64;
            let threshold = self.behavior_config.stuck_sleep_threshold_ticks as u8;
            let mut wakeups = 0usize;
            for index in 0..zombie_count {
                if self.alive[index] == 0 {
                    continue;
                }
                if self.behavior_config.sleep_wake_enabled && self.sleeping_until_tick[index] > tick
                {
                    continue;
                }
                if self.behavior_config.sleep_wake_enabled && self.sleeping_until_tick[index] != 0 {
                    self.sleeping_until_tick[index] = 0;
                    self.stuck_ticks[index] = 0;
                    wakeups += 1;
                }
                let blocked = self.velocities[index].length_squared()
                    < (ZOMBIE_SPEED * 0.1).powi(2)
                    && Self::has_crowd_blocking_neighbors(
                        &self.positions,
                        &self.alive,
                        &self.spatial_buckets,
                        index,
                        self.positions[index],
                        self.behavior_config.separation_radius,
                    );
                if blocked {
                    self.stuck_ticks[index] = self.stuck_ticks[index].saturating_add(1);
                    if self.stuck_ticks[index] >= threshold
                        && self.behavior_config.sleep_wake_enabled
                    {
                        let phase = if self.behavior_config.stuck_wake_staggered {
                            (index as u64) % wake_interval
                        } else {
                            0
                        };
                        self.sleeping_until_tick[index] = tick + wake_interval + phase;
                        self.stuck_ticks[index] = 0;
                    }
                } else {
                    self.stuck_ticks[index] = 0;
                }
            }
            diagnostics.wakeups_this_update = wakeups;
            diagnostics.sleeping_zombies = self
                .sleeping_until_tick
                .iter()
                .enumerate()
                .filter(|(index, until)| self.alive[*index] != 0 && **until > tick)
                .count();
            diagnostics.stuck_detection_ms = detection_started.elapsed().as_secs_f64() * 1_000.0;
        }

        // Steering decisions are staggered across ticks by stable zombie index.
        // Rayon reuses a persistent worker pool; workers write disjoint slices.
        let parallel = zombie_count >= self.parallel_min_zombies();
        diagnostics.parallel_execution = parallel;
        let behavior_config = self.behavior_config;
        let aggregate_uic_grid = &self.aggregate_uic_grid;
        let positions = &self.positions;
        let velocities = &self.velocities;
        let alive = &self.alive;
        let displacements = &self.displacements;
        let sleeping_until_tick = &self.sleeping_until_tick;
        let collision_freeze_sleeping = &self.collision_freeze_sleeping;
        // Build once per update after all LRU promotions/insertions. Steering
        // then resolves each zombie's portal field in O(1), not by scanning the LRU.
        fill_portal_flow_field_lookup(
            &mut self.portal_field_lookup,
            &portal_targets,
            &self.portal_flow_fields,
        );
        let structure_targets = &self.structure_targets;
        let spatial_buckets = &self.spatial_buckets;
        let source_nodes = &self.source_nodes;
        let portal_field_lookup = &self.portal_field_lookup;
        let flow_field = self.flow_fields.front();
        let portal_flow_fields = &self.portal_flow_fields;
        let navigation = &self.navigation;

        let steering_started = Instant::now();
        if parallel {
            let chunk_size = zombie_count.div_ceil(rayon::current_num_threads());
            self.next_velocities[..zombie_count]
                .par_chunks_mut(chunk_size)
                .zip(self.collision_due[..zombie_count].par_chunks_mut(chunk_size))
                .zip(self.separation_memory[..zombie_count].par_chunks_mut(chunk_size))
                .zip(self.event_steering_state[..zombie_count].par_chunks_mut(chunk_size))
                .enumerate()
                .for_each(
                    |(
                        chunk_index,
                        (((velocity_chunk, due_chunk), separation_chunk), event_state_chunk),
                    )| {
                        let start = chunk_index * chunk_size;
                        for (
                            offset,
                            (((next_velocity, due), separation_state), event_state_cache),
                        ) in velocity_chunk
                            .iter_mut()
                            .zip(due_chunk.iter_mut())
                            .zip(separation_chunk.iter_mut())
                            .zip(event_state_chunk.iter_mut())
                            .enumerate()
                        {
                            let index = start + offset;
                            if alive[index] == 0 {
                                *next_velocity = Vec2::ZERO;
                                *separation_state = Vec2::ZERO;
                                *due = 0;
                                continue;
                            }
                            if (behavior_config.stuck_sleep_enabled
                                || behavior_config.sleep_wake_enabled)
                                && sleeping_until_tick[index] > tick
                            {
                                *next_velocity = Vec2::ZERO;
                                *due = 0;
                                continue;
                            }
                            if behavior_config.collision_freeze_enabled
                                && collision_freeze_sleeping[index] != 0
                            {
                                *next_velocity = Vec2::ZERO;
                                *due = 0;
                                continue;
                            }
                            let position = positions[index];
                            let (zombie_target, special_target) =
                                Self::preferred_target(position, target, structure_targets);
                            let to_target = zombie_target - position;
                            let distance_squared = to_target.length_squared();
                            let interval = Self::update_interval(distance_squared);
                            if behavior_config.event_driven_movement {
                                let event_state = (
                                    NavCell::from_world(position),
                                    NavCell::from_world(zombie_target),
                                    navigation.revision,
                                );
                                if *event_state_cache == event_state {
                                    *next_velocity = velocities[index];
                                    *due = u8::from(behavior_config.collision_enabled);
                                    continue;
                                }
                                // When both features are enabled, stagger only the event-triggered
                                // recomputation; do not consume the event until it is processed.
                                if behavior_config.staggered_updates_enabled
                                    && !Self::should_update(index, tick, interval, true)
                                {
                                    *next_velocity = velocities[index];
                                    *due = u8::from(behavior_config.collision_enabled);
                                    continue;
                                }
                                *event_state_cache = event_state;
                            } else if !Self::should_update(
                                index,
                                tick,
                                interval,
                                behavior_config.staggered_updates_enabled,
                            ) {
                                *next_velocity = velocities[index];
                                *due = 0;
                                continue;
                            }

                            let mut desired = if special_target || !has_navigation_obstacles {
                                to_target.normalize_or_zero()
                            } else {
                                let field =
                                    flow_field.expect("obstacle navigation has a flow field");
                                if FlowField::index_in(field.origin, NavCell::from_world(position))
                                    .is_some()
                                {
                                    field.sample_direction(position)
                                } else {
                                    source_nodes[index]
                                        .and_then(|node| {
                                            portal_field_lookup
                                                .get(&node)
                                                .map(|(_, field_index)| {
                                                    portal_flow_fields[*field_index]
                                                        .sample_direction(position)
                                                })
                                                .or_else(|| {
                                                    portal_targets.get(&node).map(|portal| {
                                                        (SectorNavigator::cell_center(*portal)
                                                            - position)
                                                            .normalize_or_zero()
                                                    })
                                                })
                                        })
                                        .unwrap_or_else(|| to_target.normalize_or_zero())
                                }
                            };
                            if !special_target
                                && (NavCell::from_world(position) == target_cell
                                    || distance_squared < DIRECT_TARGET_STEERING_RADIUS.powi(2))
                                && navigation
                                    .has_clear_line(NavCell::from_world(position), target_cell)
                            {
                                desired = to_target.normalize_or_zero();
                            }
                            // Benchmark-only cell capacity: choose a less crowded adjacent
                            // spatial cell before applying the normal local crowd solver.
                            // The current cell is never blocked, so agents can always leave it.
                            if behavior_config.cell_capacity_enabled {
                                desired = Self::capacity_aware_direction_from(
                                    spatial_buckets,
                                    position,
                                    zombie_target,
                                    desired,
                                    behavior_config,
                                );
                            }
                            // Keep target attraction active in every solver. Experimental
                            // responses modify only local motion; pathfinding and target choice
                            // remain identical across benchmark variants.
                            let mut computed_velocity = desired * ZOMBIE_SPEED;
                            match behavior_config.solver {
                                CrowdSolver::Steering => {
                                    let raw_separation = Self::separation_direction_from(
                                        positions,
                                        spatial_buckets,
                                        index,
                                        position,
                                        behavior_config,
                                    );
                                    let separation = if behavior_config.soft_separation {
                                        let alpha = if behavior_config.separation_smoothing <= 0.0 {
                                            1.0
                                        } else {
                                            (delta_seconds
                                                / (behavior_config.separation_smoothing
                                                    + delta_seconds))
                                                .clamp(0.0, 1.0)
                                        };
                                        let smoothed = separation_state.lerp(raw_separation, alpha);
                                        *separation_state = smoothed;
                                        smoothed
                                    } else {
                                        *separation_state = Vec2::ZERO;
                                        raw_separation
                                    };
                                    computed_velocity = (desired
                                        + separation * behavior_config.separation_weight)
                                        .normalize_or_zero()
                                        * ZOMBIE_SPEED;
                                }
                                CrowdSolver::Pbd | CrowdSolver::HardBody => {}
                                CrowdSolver::Sph | CrowdSolver::PbdSph => {
                                    let (pressure, viscosity) = Self::sph_crowd_response_from(
                                        positions,
                                        velocities,
                                        spatial_buckets,
                                        index,
                                        position,
                                    );
                                    computed_velocity = (desired
                                        + pressure * behavior_config.sph_pressure
                                        + viscosity * behavior_config.sph_viscosity)
                                        .normalize_or_zero()
                                        * ZOMBIE_SPEED;
                                }
                                CrowdSolver::DensityPressure => {
                                    let (pressure, _) = Self::sph_crowd_response_from(
                                        positions,
                                        velocities,
                                        spatial_buckets,
                                        index,
                                        position,
                                    );
                                    computed_velocity = (desired
                                        + pressure * behavior_config.sph_pressure)
                                        .normalize_or_zero()
                                        * ZOMBIE_SPEED;
                                }
                                CrowdSolver::OrcaInspired => {
                                    computed_velocity = Self::orca_inspired_velocity_from(
                                        positions,
                                        velocities,
                                        spatial_buckets,
                                        index,
                                        position,
                                        computed_velocity,
                                        behavior_config,
                                    );
                                }
                                CrowdSolver::OrcaRvo2 => {
                                    computed_velocity = Self::orca_rvo2_velocity_from(
                                        positions,
                                        velocities,
                                        spatial_buckets,
                                        index,
                                        position,
                                        computed_velocity,
                                        delta_seconds,
                                        behavior_config,
                                    );
                                }
                                CrowdSolver::AggregateDynamics => {
                                    let (local_flow, pressure) =
                                        Self::aggregate_crowd_response_from(
                                            positions,
                                            velocities,
                                            spatial_buckets,
                                            index,
                                            position,
                                        );
                                    computed_velocity = (desired
                                        + local_flow * behavior_config.aggregate_alignment
                                        + pressure * behavior_config.aggregate_pressure)
                                        .normalize_or_zero()
                                        * ZOMBIE_SPEED;
                                }
                                CrowdSolver::AggregateUic => {
                                    computed_velocity = Self::aggregate_uic_velocity_from(
                                        aggregate_uic_grid,
                                        positions,
                                        spatial_buckets,
                                        index,
                                        position,
                                        desired,
                                        behavior_config,
                                    );
                                }
                                CrowdSolver::ContinuumCongestion => {
                                    let (_, density_gradient) = Self::aggregate_crowd_response_from(
                                        positions,
                                        velocities,
                                        spatial_buckets,
                                        index,
                                        position,
                                    );
                                    computed_velocity = (desired
                                        + density_gradient
                                            * behavior_config.continuum_density_weight)
                                        .normalize_or_zero()
                                        * ZOMBIE_SPEED;
                                }
                            }
                            let individual_speed =
                                displacements[index] as f32 * (NAV_CELL_WORLD_SIZE / 10.0);
                            computed_velocity *= individual_speed / ZOMBIE_SPEED;
                            *due = 1;
                            *next_velocity = computed_velocity;
                        }
                    },
                );
        } else {
            for index in 0..zombie_count {
                if self.alive[index] == 0 {
                    self.next_velocities[index] = Vec2::ZERO;
                    self.collision_due[index] = 0;
                    continue;
                }
                if (behavior_config.stuck_sleep_enabled || behavior_config.sleep_wake_enabled)
                    && self.sleeping_until_tick[index] > tick
                {
                    self.next_velocities[index] = Vec2::ZERO;
                    self.collision_due[index] = 0;
                    continue;
                }
                if behavior_config.collision_freeze_enabled
                    && self.collision_freeze_sleeping[index] != 0
                {
                    self.next_velocities[index] = Vec2::ZERO;
                    self.collision_due[index] = 0;
                    continue;
                }
                let position = self.positions[index];
                let (zombie_target, special_target) =
                    Self::preferred_target(position, target, &self.structure_targets);
                let to_target = zombie_target - position;
                let distance_squared = to_target.length_squared();
                let interval = Self::update_interval(distance_squared);
                if behavior_config.event_driven_movement {
                    let event_state = (
                        NavCell::from_world(position),
                        NavCell::from_world(zombie_target),
                        navigation.revision,
                    );
                    if self.event_steering_state[index] == event_state {
                        self.next_velocities[index] = self.velocities[index];
                        self.collision_due[index] = u8::from(behavior_config.collision_enabled);
                        continue;
                    }
                    // Combined mode staggers event-triggered steering recomputations.
                    // The cache is updated only after the scheduled recomputation runs.
                    if behavior_config.staggered_updates_enabled
                        && !Self::should_update(index, tick, interval, true)
                    {
                        self.next_velocities[index] = self.velocities[index];
                        self.collision_due[index] = u8::from(behavior_config.collision_enabled);
                        continue;
                    }
                    self.event_steering_state[index] = event_state;
                } else if !Self::should_update(
                    index,
                    tick,
                    interval,
                    behavior_config.staggered_updates_enabled,
                ) {
                    self.next_velocities[index] = self.velocities[index];
                    self.collision_due[index] = 0;
                    continue;
                }

                let mut desired = if special_target || !has_navigation_obstacles {
                    to_target.normalize_or_zero()
                } else {
                    let field = flow_field.expect("obstacle navigation has a flow field");
                    if FlowField::index_in(field.origin, NavCell::from_world(position)).is_some() {
                        field.sample_direction(position)
                    } else {
                        source_nodes[index]
                            .and_then(|node| {
                                portal_field_lookup
                                    .get(&node)
                                    .map(|(_, field_index)| {
                                        portal_flow_fields[*field_index].sample_direction(position)
                                    })
                                    .or_else(|| {
                                        portal_targets.get(&node).map(|portal| {
                                            (SectorNavigator::cell_center(*portal) - position)
                                                .normalize_or_zero()
                                        })
                                    })
                            })
                            .unwrap_or_else(|| to_target.normalize_or_zero())
                    }
                };
                if !special_target
                    && (NavCell::from_world(position) == target_cell
                        || distance_squared < DIRECT_TARGET_STEERING_RADIUS.powi(2))
                    && self
                        .navigation
                        .has_clear_line(NavCell::from_world(position), target_cell)
                {
                    desired = to_target.normalize_or_zero();
                }
                let mut computed_velocity = desired * ZOMBIE_SPEED;
                match behavior_config.solver {
                    CrowdSolver::Steering => {
                        let raw_separation = Self::separation_direction_from(
                            &self.positions,
                            &self.spatial_buckets,
                            index,
                            position,
                            behavior_config,
                        );
                        let separation = if behavior_config.soft_separation {
                            let alpha = if behavior_config.separation_smoothing <= 0.0 {
                                1.0
                            } else {
                                (delta_seconds
                                    / (behavior_config.separation_smoothing + delta_seconds))
                                    .clamp(0.0, 1.0)
                            };
                            let smoothed =
                                self.separation_memory[index].lerp(raw_separation, alpha);
                            self.separation_memory[index] = smoothed;
                            smoothed
                        } else {
                            self.separation_memory[index] = Vec2::ZERO;
                            raw_separation
                        };
                        computed_velocity = (desired
                            + separation * behavior_config.separation_weight)
                            .normalize_or_zero()
                            * ZOMBIE_SPEED;
                    }
                    CrowdSolver::Pbd | CrowdSolver::HardBody => {}
                    CrowdSolver::Sph | CrowdSolver::PbdSph => {
                        let (pressure, viscosity) = Self::sph_crowd_response_from(
                            &self.positions,
                            &self.velocities,
                            &self.spatial_buckets,
                            index,
                            position,
                        );
                        computed_velocity = (desired
                            + pressure * behavior_config.sph_pressure
                            + viscosity * behavior_config.sph_viscosity)
                            .normalize_or_zero()
                            * ZOMBIE_SPEED;
                    }
                    CrowdSolver::DensityPressure => {
                        let (pressure, _) = Self::sph_crowd_response_from(
                            &self.positions,
                            &self.velocities,
                            &self.spatial_buckets,
                            index,
                            position,
                        );
                        computed_velocity = (desired + pressure * behavior_config.sph_pressure)
                            .normalize_or_zero()
                            * ZOMBIE_SPEED;
                    }
                    CrowdSolver::OrcaInspired => {
                        computed_velocity = Self::orca_inspired_velocity_from(
                            &self.positions,
                            &self.velocities,
                            &self.spatial_buckets,
                            index,
                            position,
                            computed_velocity,
                            behavior_config,
                        );
                    }
                    CrowdSolver::OrcaRvo2 => {
                        computed_velocity = Self::orca_rvo2_velocity_from(
                            &self.positions,
                            &self.velocities,
                            &self.spatial_buckets,
                            index,
                            position,
                            computed_velocity,
                            delta_seconds,
                            behavior_config,
                        );
                    }
                    CrowdSolver::AggregateDynamics => {
                        let (local_flow, pressure) = Self::aggregate_crowd_response_from(
                            &self.positions,
                            &self.velocities,
                            &self.spatial_buckets,
                            index,
                            position,
                        );
                        computed_velocity = (desired
                            + local_flow * behavior_config.aggregate_alignment
                            + pressure * behavior_config.aggregate_pressure)
                            .normalize_or_zero()
                            * ZOMBIE_SPEED;
                    }
                    CrowdSolver::AggregateUic => {
                        computed_velocity = Self::aggregate_uic_velocity_from(
                            &self.aggregate_uic_grid,
                            &self.positions,
                            &self.spatial_buckets,
                            index,
                            position,
                            desired,
                            behavior_config,
                        );
                    }
                    CrowdSolver::ContinuumCongestion => {
                        let (_, density_gradient) = Self::aggregate_crowd_response_from(
                            &self.positions,
                            &self.velocities,
                            &self.spatial_buckets,
                            index,
                            position,
                        );
                        computed_velocity = (desired
                            + density_gradient * behavior_config.continuum_density_weight)
                            .normalize_or_zero()
                            * ZOMBIE_SPEED;
                    }
                }
                let individual_speed =
                    self.displacements[index] as f32 * (NAV_CELL_WORLD_SIZE / 10.0);
                computed_velocity *= individual_speed / ZOMBIE_SPEED;
                self.collision_due[index] = 1;
                self.next_velocities[index] = computed_velocity;
            }
        }

        diagnostics.steering_ms = steering_started.elapsed().as_secs_f64() * 1_000.0;
        if behavior_config.stuck_sleep_enabled {
            diagnostics.sleeping_zombies = self
                .sleeping_until_tick
                .iter()
                .enumerate()
                .filter(|(index, until)| self.alive[*index] != 0 && **until > tick)
                .count();
        }

        // Integrate from the completed steering buffer. No worker reads a
        // position while another worker is changing that same position.
        let integration_started = Instant::now();
        if parallel {
            let chunk_size = zombie_count.div_ceil(rayon::current_num_threads());
            self.positions[..zombie_count]
                .par_chunks_mut(chunk_size)
                .zip(self.previous_positions[..zombie_count].par_chunks_mut(chunk_size))
                .zip(self.velocities[..zombie_count].par_chunks_mut(chunk_size))
                .zip(self.next_velocities[..zombie_count].par_chunks(chunk_size))
                .enumerate()
                .for_each(
                    |(
                        chunk_index,
                        (((positions_chunk, previous_chunk), velocities_chunk), next_chunk),
                    )| {
                        for offset in 0..positions_chunk.len() {
                            let index = chunk_index * chunk_size + offset;
                            if alive[index] == 0
                                || (behavior_config.collision_freeze_enabled
                                    && collision_freeze_sleeping[index] != 0)
                            {
                                continue;
                            }
                            let current = positions_chunk[offset];
                            let candidate = current + next_chunk[offset] * delta_seconds;
                            previous_chunk[offset] = current;
                            if navigation.is_walkable(NavCell::from_world(candidate)) {
                                velocities_chunk[offset] = next_chunk[offset];
                                positions_chunk[offset] = candidate;
                            } else {
                                // A wall may have been placed after the previous
                                // steering pass. Do not let residual velocity cross it.
                                velocities_chunk[offset] = Vec2::ZERO;
                                positions_chunk[offset] = current;
                            }
                        }
                    },
                );
        } else {
            for index in 0..zombie_count {
                if self.alive[index] == 0
                    || (behavior_config.collision_freeze_enabled
                        && self.collision_freeze_sleeping[index] != 0)
                {
                    continue;
                }
                let current = self.positions[index];
                let candidate = current + self.next_velocities[index] * delta_seconds;
                self.previous_positions[index] = current;
                if self.navigation.is_walkable(NavCell::from_world(candidate)) {
                    self.velocities[index] = self.next_velocities[index];
                    self.positions[index] = candidate;
                } else {
                    self.velocities[index] = Vec2::ZERO;
                    self.positions[index] = current;
                }
            }
        }

        diagnostics.integration_ms = integration_started.elapsed().as_secs_f64() * 1_000.0;

        // Rebuild once after movement. Collision workers then read one stable
        // spatial snapshot and calculate corrections without modifying positions.
        let spatial_started = Instant::now();
        self.rebuild_spatial_hash();
        diagnostics.spatial_hash_ms += spatial_started.elapsed().as_secs_f64() * 1_000.0;
        // The pre-movement alive snapshot is no longer needed. Reborrow it
        // after rebuilding the spatial hash so collision workers see the
        // current alive flags without overlapping the mutable rebuild borrow.
        if behavior_config.collision_enabled {
            let collision_started = Instant::now();
            let pbd_solver = matches!(
                behavior_config.solver,
                CrowdSolver::Pbd | CrowdSolver::PbdSph | CrowdSolver::HardBody
            );
            let pbd_iterations = if behavior_config.solver == CrowdSolver::HardBody {
                8
            } else if pbd_solver {
                behavior_config.pbd_iterations
            } else {
                1
            };
            for iteration in 0..pbd_iterations {
                if iteration > 0 {
                    let spatial_started = Instant::now();
                    self.rebuild_spatial_hash();
                    diagnostics.spatial_hash_ms +=
                        spatial_started.elapsed().as_secs_f64() * 1_000.0;
                }
                let alive = &self.alive;
                let collision_sleeping_state = &self.collision_freeze_sleeping;
                let positions = &self.positions;
                let spatial_buckets = &self.spatial_buckets;
                let collision_due = &self.collision_due;
                // Reborrow navigation after rebuilding the spatial hash; the previous
                // borrow was used by movement integration above.
                let navigation = &self.navigation;
                if parallel {
                    let chunk_size = zombie_count.div_ceil(rayon::current_num_threads());
                    self.next_velocities[..zombie_count]
                        .par_chunks_mut(chunk_size)
                        .enumerate()
                        .for_each(|(chunk_index, corrections)| {
                            let start = chunk_index * chunk_size;
                            for (offset, correction) in corrections.iter_mut().enumerate() {
                                let index = start + offset;
                                *correction = if alive[index] != 0
                                    && !(behavior_config.collision_freeze_enabled
                                        && collision_sleeping_state[index] != 0)
                                    && (pbd_solver || collision_due[index] != 0)
                                {
                                    Self::collision_correction_from(
                                        positions,
                                        spatial_buckets,
                                        index,
                                        positions[index],
                                        behavior_config,
                                    )
                                } else {
                                    Vec2::ZERO
                                };
                            }
                        });
                    self.positions[..zombie_count]
                        .par_iter_mut()
                        .zip(self.next_velocities[..zombie_count].par_iter())
                        .zip(self.alive[..zombie_count].par_iter())
                        .zip(self.collision_freeze_sleeping[..zombie_count].par_iter())
                        .for_each(|(((position, correction), &is_alive), &is_sleeping)| {
                            if is_alive == 0
                                || (behavior_config.collision_freeze_enabled && is_sleeping != 0)
                            {
                                return;
                            }
                            let candidate = *position + *correction;
                            if navigation.is_walkable(NavCell::from_world(candidate)) {
                                *position = candidate;
                            }
                        });
                } else {
                    for index in 0..zombie_count {
                        self.next_velocities[index] = if self.alive[index] != 0
                            && (pbd_solver || self.collision_due[index] != 0)
                        {
                            Self::collision_correction_from(
                                &self.positions,
                                &self.spatial_buckets,
                                index,
                                self.positions[index],
                                behavior_config,
                            )
                        } else {
                            Vec2::ZERO
                        };
                    }
                    for index in 0..zombie_count {
                        if self.alive[index] == 0
                            || (behavior_config.collision_freeze_enabled
                                && self.collision_freeze_sleeping[index] != 0)
                        {
                            continue;
                        }
                        let candidate = self.positions[index] + self.next_velocities[index];
                        if self.navigation.is_walkable(NavCell::from_world(candidate)) {
                            self.positions[index] = candidate;
                        }
                    }
                }
            }
            if pbd_solver {
                if parallel {
                    self.positions[..zombie_count]
                        .par_iter()
                        .zip(self.previous_positions[..zombie_count].par_iter())
                        .zip(self.velocities[..zombie_count].par_iter_mut())
                        .zip(self.alive[..zombie_count].par_iter())
                        .for_each(|(((position, previous), velocity), &is_alive)| {
                            if is_alive != 0 {
                                *velocity = (*position - *previous) / delta_seconds;
                            }
                        });
                } else {
                    for index in 0..zombie_count {
                        if self.alive[index] != 0 {
                            self.velocities[index] = (self.positions[index]
                                - self.previous_positions[index])
                                / delta_seconds;
                        }
                    }
                }
            }
            diagnostics.collision_ms = collision_started.elapsed().as_secs_f64() * 1_000.0;
        }

        if behavior_config.collision_freeze_enabled {
            let freeze_started = Instant::now();
            if self.collision_freeze_sleeping_count > 0 {
                // A moving neighbor can release a local pocket. Check only the
                // old cell of movers and wake nearby sleepers that now have room.
                for index in 0..zombie_count {
                    if self.alive[index] == 0 || self.collision_freeze_sleeping[index] != 0 {
                        continue;
                    }
                    if self.positions[index].distance_squared(self.previous_positions[index])
                        > 0.0625
                    {
                        self.wake_sleepers_near(self.previous_positions[index], target);
                    }
                }
            }

            let progress_epsilon = behavior_config.collision_freeze_progress_epsilon;
            let attempted_speed_squared = (NAV_CELL_WORLD_SIZE * 0.1).powi(2);
            let sleep_after_seconds = behavior_config.collision_freeze_stuck_ticks as f32 * 0.05;
            for index in 0..zombie_count {
                if self.alive[index] == 0
                    || self.collision_freeze_sleeping[index] != 0
                    || self.collision_due[index] == 0
                {
                    continue;
                }

                let position = self.positions[index];
                let (selected_target, _) =
                    Self::preferred_target(position, target, &self.structure_targets);
                // `next_velocities` is reused as collision-correction scratch; velocities
                // still contains the steering intent for this integration step.
                let intended = self.velocities[index];
                let zombie_attempted_speed_squared =
                    (self.displacements[index] as f32 * (NAV_CELL_WORLD_SIZE / 10.0) * 0.1).powi(2);
                let attempted_direction = if intended.length_squared()
                    > zombie_attempted_speed_squared.max(attempted_speed_squared * 0.01)
                {
                    intended.normalize_or_zero()
                } else {
                    (selected_target - position).normalize_or_zero()
                };
                let elapsed_ticks = tick
                    .saturating_sub(self.collision_freeze_last_check_tick[index])
                    .max(1);
                let elapsed_seconds = delta_seconds * elapsed_ticks as f32;
                let displacement = position - self.collision_freeze_last_check_position[index];
                self.collision_freeze_last_check_position[index] = position;
                self.collision_freeze_last_check_tick[index] = tick;

                if attempted_direction == Vec2::ZERO {
                    self.collision_freeze_blocked_seconds[index] = 0.0;
                    continue;
                }

                let projected_progress = displacement.dot(attempted_direction);
                let forward = position + attempted_direction * behavior_config.collision_diameter;
                let blocked_by_wall = !self.navigation.is_walkable(NavCell::from_world(forward));

                let cell = Self::spatial_cell(position);
                let radius_squared = (behavior_config.collision_diameter * 1.5).powi(2);
                let mut close_neighbors = 0usize;
                let mut stationary_neighbors = 0usize;
                'neighbor_scan: for offset_y in -1..=1 {
                    for offset_x in -1..=1 {
                        let neighbor_cell = NavCell {
                            x: cell.x + offset_x,
                            y: cell.y + offset_y,
                        };
                        let Some(bucket) = self.spatial_buckets.get(&neighbor_cell) else {
                            continue;
                        };
                        let count = bucket.len().min(MAX_NEIGHBOR_CANDIDATES_PER_BUCKET);
                        let start = Self::neighbor_sample_start(
                            index,
                            cell,
                            offset_x,
                            offset_y,
                            bucket.len(),
                        );
                        for candidate in 0..count {
                            let bucket_offset =
                                (start + candidate * bucket.len() / count) % bucket.len();
                            let other = bucket[bucket_offset];
                            if other == index
                                || self.alive[other] == 0
                                || position.distance_squared(self.positions[other])
                                    >= radius_squared
                            {
                                continue;
                            }
                            close_neighbors += 1;
                            if self.positions[other]
                                .distance_squared(self.previous_positions[other])
                                <= 0.0625
                            {
                                stationary_neighbors += 1;
                            }
                            if close_neighbors >= 4 {
                                break 'neighbor_scan;
                            }
                        }
                    }
                }
                let blocked_by_crowd = close_neighbors >= 2 && stationary_neighbors >= 1;
                let made_forward_progress = projected_progress > progress_epsilon;
                let persistently_blocked =
                    !made_forward_progress && (blocked_by_wall || blocked_by_crowd);

                if persistently_blocked && tick >= self.collision_freeze_cooldown_until[index] {
                    self.collision_freeze_blocked_seconds[index] += elapsed_seconds;
                    if self.collision_freeze_blocked_seconds[index] >= sleep_after_seconds {
                        self.collision_freeze_sleeping[index] = 1;
                        self.collision_freeze_sleeping_count += 1;
                        self.collision_freeze_blocked_seconds[index] = 0.0;
                        self.velocities[index] = Vec2::ZERO;
                        self.next_velocities[index] = Vec2::ZERO;
                        self.collision_due[index] = 0;
                    }
                } else if made_forward_progress || !(blocked_by_wall || blocked_by_crowd) {
                    self.collision_freeze_blocked_seconds[index] = 0.0;
                }
            }
            diagnostics.collision_freeze_ms += freeze_started.elapsed().as_secs_f64() * 1_000.0;
        }

        diagnostics.awake_zombies = self
            .alive_count
            .saturating_sub(self.collision_freeze_sleeping_count);
        diagnostics.sleeping_zombies = self.collision_freeze_sleeping_count;
        diagnostics.collision_freeze_wakeups = self.collision_freeze_wakeups_pending;
        self.collision_freeze_wakeups_pending = 0;
        diagnostics.zombie_count = self.alive_count;
        diagnostics.horde_count = self.alive_count.div_ceil(HORDE_MAX_SIZE);
        diagnostics.spatial_bucket_count = self.spatial_buckets.len();
        diagnostics.sector_cache_entries = self.sector_navigator.sectors.len();
        diagnostics.sector_route_cache_entries = self.sector_route_cache.len();
        diagnostics.portal_flow_cache_entries = self.portal_flow_fields.len();
        diagnostics.navigation_revision = self.navigation.revision;
        diagnostics.total_update_ms = update_started.elapsed().as_secs_f64() * 1_000.0;
        self.last_diagnostics = diagnostics;
    }

    fn update_interval(distance_squared: f32) -> u64 {
        if distance_squared <= NEAR_SIMULATION_RADIUS * NEAR_SIMULATION_RADIUS {
            1
        } else if distance_squared <= MEDIUM_SIMULATION_RADIUS * MEDIUM_SIMULATION_RADIUS {
            MEDIUM_UPDATE_INTERVAL
        } else {
            FAR_UPDATE_INTERVAL
        }
    }

    fn should_update(index: usize, tick: u64, interval: u64, staggered: bool) -> bool {
        if interval <= 1 {
            return true;
        }
        if staggered {
            tick.wrapping_add(index as u64) % interval == 0
        } else {
            tick % interval == 0
        }
    }

    /// Fills a caller-owned render buffer with only zombies inside the camera bounds.
    ///
    /// The spatial hash is shared with local movement/collision queries, avoiding
    /// a full-population interpolation pass when most zombies are off-screen.
    pub fn fill_render_positions_in_bounds(
        &self,
        alpha: f32,
        min_world: Vec2,
        max_world: Vec2,
        output: &mut Vec<Vec2>,
    ) {
        output.clear();
        let alpha = alpha.clamp(0.0, 1.0);
        let min_cell = Self::spatial_cell(min_world);
        let max_cell = Self::spatial_cell(max_world);

        for cell_y in min_cell.y..=max_cell.y {
            for cell_x in min_cell.x..=max_cell.x {
                let cell = NavCell {
                    x: cell_x,
                    y: cell_y,
                };
                let Some(bucket) = self.spatial_buckets.get(&cell) else {
                    continue;
                };

                for &index in bucket {
                    if self.alive[index] == 0 {
                        continue;
                    }
                    let position = self.positions[index];
                    if position.x < min_world.x
                        || position.x > max_world.x
                        || position.y < min_world.y
                        || position.y > max_world.y
                    {
                        continue;
                    }

                    output.push(self.previous_positions[index].lerp(position, alpha));
                }
            }
        }
    }

    pub fn navigation_mut(&mut self) -> &mut NavigationGrid {
        &mut self.navigation
    }

    fn invalidate_navigation_caches(&mut self) {
        if self.sector_cache_revision != self.navigation.revision {
            self.sector_route_cache.clear();
            self.sector_navigator.sectors.clear();
            self.portal_flow_fields.clear();
            self.sector_cache_revision = self.navigation.revision;
        }
    }

    fn ensure_portal_flow_field(&mut self, source_node: SectorNode, portal_cell: NavCell) -> bool {
        if let Some(index) = self
            .portal_flow_fields
            .iter()
            .position(|field| !field.is_stale(source_node, portal_cell, &self.navigation))
        {
            if index != 0 {
                let cached = self
                    .portal_flow_fields
                    .remove(index)
                    .expect("cache index exists");
                self.portal_flow_fields.push_front(cached);
            }
            return true;
        }

        self.portal_flow_fields.push_front(PortalFlowField::build(
            source_node,
            portal_cell,
            &self.navigation,
        ));
        let capacity = self
            .portal_flow_cache_capacity_override
            .unwrap_or(PORTAL_FLOW_FIELD_CACHE_CAPACITY);
        while self.portal_flow_fields.len() > capacity {
            self.portal_flow_fields.pop_back();
        }
        false
    }

    fn rebuild_spatial_hash(&mut self) {
        for bucket in self.spatial_buckets.values_mut() {
            bucket.clear();
        }

        // Reuse recently active buckets, but periodically discard empty cells
        // left behind as the horde travels across the large world.
        let bucket_limit = self.positions.len().saturating_mul(4).max(256);
        if self.spatial_buckets.len() > bucket_limit {
            self.spatial_buckets.retain(|_, bucket| !bucket.is_empty());
        }

        if self.positions.len() >= self.parallel_min_zombies() {
            // Keep the parallel cell/index scratch vector between ticks. The
            // old implementation collected into a fresh Vec every update,
            // creating allocator traffic proportional to the zombie population.
            self.spatial_entries.clear();
            self.spatial_entries.par_extend(
                self.positions
                    .par_iter()
                    .zip(self.alive.par_iter())
                    .enumerate()
                    .filter_map(|(index, (position, &is_alive))| {
                        if is_alive == 0 {
                            return None;
                        }
                        Some((
                            NavCell {
                                x: (position.x / SPATIAL_CELL_SIZE).floor() as i32,
                                y: (position.y / SPATIAL_CELL_SIZE).floor() as i32,
                            },
                            index,
                        ))
                    }),
            );
            self.spatial_entries
                .par_sort_unstable_by_key(|(cell, index)| (cell.x, cell.y, *index));

            // Sorted entries for one cell are contiguous. Resolve the HashMap
            // bucket once per occupied cell instead of once per zombie.
            let mut group_start = 0;
            while group_start < self.spatial_entries.len() {
                let cell = self.spatial_entries[group_start].0;
                let mut group_end = group_start + 1;
                while group_end < self.spatial_entries.len()
                    && self.spatial_entries[group_end].0 == cell
                {
                    group_end += 1;
                }

                let bucket = self.spatial_buckets.entry(cell).or_default();
                bucket.extend(
                    self.spatial_entries[group_start..group_end]
                        .iter()
                        .map(|(_, index)| *index),
                );
                group_start = group_end;
            }
        } else {
            self.spatial_entries.clear();
            for (index, position) in self.positions.iter().enumerate() {
                if self.alive[index] == 0 {
                    continue;
                }
                let cell = NavCell {
                    x: (position.x / SPATIAL_CELL_SIZE).floor() as i32,
                    y: (position.y / SPATIAL_CELL_SIZE).floor() as i32,
                };
                self.spatial_buckets.entry(cell).or_default().push(index);
            }
        }
    }

    fn neighbor_sample_start(
        index: usize,
        cell: NavCell,
        offset_x: i32,
        offset_y: i32,
        bucket_len: usize,
    ) -> usize {
        // Empty buckets must never reach the sampling arithmetic. Keep this
        // defensive guard because benchmark configurations exercise unusual
        // population and bucket layouts.
        if bucket_len == 0 {
            return 0;
        }
        // Rotate the starting point per zombie and neighboring cell, then take
        // evenly spaced entries. This avoids systematically favoring the first
        // indices in a dense bucket while bounding each bucket scan.
        let mut hash = (index as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        hash ^= (cell.x as i64 as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        hash ^= (cell.y as i64 as u64).wrapping_mul(0x94D0_49BB_1331_11EB);
        hash ^= ((offset_x + 1 + (offset_y + 1) * 3) as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93);
        (hash as usize) % bucket_len
    }

    fn separation_direction_from(
        positions: &[Vec2],
        spatial_buckets: &HashMap<NavCell, Vec<usize>>,
        index: usize,
        position: Vec2,
        config: CrowdBehaviorConfig,
    ) -> Vec2 {
        if config.separation_mode == SeparationMode::Disabled {
            return Vec2::ZERO;
        }

        let cell = Self::spatial_cell(position);
        let radius = if config.separation_mode == SeparationMode::OverlapOnly {
            config.collision_diameter
        } else {
            config.separation_radius
        };
        let radius_squared = radius * radius;
        let neighbor_limit = config.max_separation_neighbors.min(MAX_BEHAVIOR_NEIGHBORS);
        let mut nearest = [(f32::MAX, usize::MAX); MAX_BEHAVIOR_NEIGHBORS];

        for offset_y in -1..=1 {
            for offset_x in -1..=1 {
                let neighbor_cell = NavCell {
                    x: cell.x + offset_x,
                    y: cell.y + offset_y,
                };
                let Some(bucket) = spatial_buckets.get(&neighbor_cell) else {
                    continue;
                };
                if bucket.is_empty() {
                    continue;
                }
                // Production uses bounded sampling. The benchmark-only exhaustive
                // mode scans the complete nearby buckets to measure whether sampling
                // misses useful neighbors, accepting potentially quadratic cost.
                let candidate_count = if config.exhaustive_separation_search {
                    bucket.len()
                } else {
                    bucket.len().min(MAX_NEIGHBOR_CANDIDATES_PER_BUCKET)
                };
                let start =
                    Self::neighbor_sample_start(index, cell, offset_x, offset_y, bucket.len());
                for candidate in 0..candidate_count {
                    let bucket_offset =
                        (start + candidate * bucket.len() / candidate_count) % bucket.len();
                    let other_index = bucket[bucket_offset];
                    if other_index == index {
                        continue;
                    }
                    let distance_squared = position.distance_squared(positions[other_index]);
                    if distance_squared >= radius_squared {
                        continue;
                    }
                    let mut insertion = neighbor_limit;
                    for slot in 0..neighbor_limit {
                        if distance_squared < nearest[slot].0 {
                            insertion = slot;
                            break;
                        }
                    }
                    if insertion < neighbor_limit {
                        for slot in (insertion + 1..neighbor_limit).rev() {
                            nearest[slot] = nearest[slot - 1];
                        }
                        nearest[insertion] = (distance_squared, other_index);
                    }
                }
            }
        }

        let mut separation = Vec2::ZERO;
        let mut contributing_neighbors = 0usize;
        for (distance_squared, other_index) in nearest.into_iter().take(neighbor_limit) {
            if other_index == usize::MAX {
                continue;
            }
            let delta = position - positions[other_index];
            if config.soft_separation {
                let distance = distance_squared.sqrt();
                let penetration = config.collision_diameter - distance;
                let effective_penetration = penetration - config.separation_dead_zone;
                if effective_penetration <= 0.0 {
                    continue;
                }
                let direction = if distance > 0.0001 {
                    delta / distance
                } else {
                    Self::overlap_direction(index, other_index)
                };
                separation += direction * (effective_penetration / config.collision_diameter);
                contributing_neighbors += 1;
            } else if distance_squared > 0.0001 {
                let distance = distance_squared.sqrt();
                separation += delta / distance * (1.0 - distance / radius);
            } else {
                separation += Self::overlap_direction(index, other_index);
            }
        }
        if config.soft_separation {
            if contributing_neighbors == 0 {
                Vec2::ZERO
            } else {
                (separation / contributing_neighbors as f32).clamp_length_max(1.0)
            }
        } else {
            separation.normalize_or_zero()
        }
    }

    fn orca_rvo2_velocity_from(
        positions: &[Vec2],
        velocities: &[Vec2],
        spatial_buckets: &HashMap<NavCell, Vec<usize>>,
        index: usize,
        position: Vec2,
        preferred_velocity: Vec2,
        delta_seconds: f32,
        config: CrowdBehaviorConfig,
    ) -> Vec2 {
        // Reciprocal Velocity Obstacles: construct one half-plane constraint per
        // nearby agent, then solve the closest feasible velocity inside max speed.
        const MAX_NEIGHBORS: usize = MAX_BEHAVIOR_NEIGHBORS;
        let horizon = config.orca_horizon_seconds.max(0.1);
        let radius = config.collision_diameter * 0.5;
        let combined_radius = radius * 2.0;
        let search_radius = ((ZOMBIE_SPEED * horizon + combined_radius) / SPATIAL_CELL_SIZE)
            .ceil()
            .clamp(1.0, 8.0) as i32;
        let cell = Self::spatial_cell(position);
        let mut nearest = [(f32::MAX, usize::MAX); MAX_NEIGHBORS];

        for offset_y in -search_radius..=search_radius {
            for offset_x in -search_radius..=search_radius {
                let neighbor_cell = NavCell {
                    x: cell.x + offset_x,
                    y: cell.y + offset_y,
                };
                let Some(bucket) = spatial_buckets.get(&neighbor_cell) else {
                    continue;
                };
                if bucket.is_empty() {
                    continue;
                }
                let count = bucket.len().min(MAX_NEIGHBOR_CANDIDATES_PER_BUCKET);
                let start =
                    Self::neighbor_sample_start(index, cell, offset_x, offset_y, bucket.len());
                for candidate in 0..count {
                    let other = bucket[(start + candidate * bucket.len() / count) % bucket.len()];
                    if other == index {
                        continue;
                    }
                    let distance_squared = position.distance_squared(positions[other]);
                    if distance_squared > (ZOMBIE_SPEED * horizon + combined_radius).powi(2) {
                        continue;
                    }
                    let mut insertion = MAX_NEIGHBORS;
                    for slot in 0..MAX_NEIGHBORS {
                        if distance_squared < nearest[slot].0 {
                            insertion = slot;
                            break;
                        }
                    }
                    if insertion < MAX_NEIGHBORS {
                        for slot in (insertion + 1..MAX_NEIGHBORS).rev() {
                            nearest[slot] = nearest[slot - 1];
                        }
                        nearest[insertion] = (distance_squared, other);
                    }
                }
            }
        }

        let inverse_horizon = 1.0 / horizon;
        let inverse_step = 1.0 / delta_seconds.max(0.001);
        let mut lines = Vec::with_capacity(MAX_NEIGHBORS);
        for &(_, other) in &nearest {
            if other == usize::MAX {
                continue;
            }
            let relative_position = positions[other] - position;
            let relative_velocity = velocities[index] - velocities[other];
            let distance_squared = relative_position.length_squared();
            let combined_radius_squared = combined_radius * combined_radius;
            let (direction, correction) = if distance_squared > combined_radius_squared {
                let w = relative_velocity - relative_position * inverse_horizon;
                let w_length_squared = w.length_squared();
                let dot_product = w.dot(relative_position);
                if dot_product < 0.0
                    && dot_product * dot_product > combined_radius_squared * w_length_squared
                {
                    let w_length = w_length_squared.sqrt().max(0.0001);
                    let unit_w = w / w_length;
                    let direction = Vec2::new(unit_w.y, -unit_w.x);
                    let correction = unit_w * (combined_radius * inverse_horizon - w_length);
                    (direction, correction)
                } else {
                    let distance = distance_squared.sqrt().max(0.0001);
                    let leg = (distance_squared - combined_radius_squared).max(0.0).sqrt();
                    let direction = if relative_position.perp_dot(w) > 0.0 {
                        Vec2::new(
                            relative_position.x * leg - relative_position.y * combined_radius,
                            relative_position.x * combined_radius + relative_position.y * leg,
                        ) / distance_squared
                    } else {
                        -Vec2::new(
                            relative_position.x * leg + relative_position.y * combined_radius,
                            -relative_position.x * combined_radius + relative_position.y * leg,
                        ) / distance_squared
                    };
                    let correction =
                        direction * relative_velocity.dot(direction) - relative_velocity;
                    let _ = distance;
                    (direction.normalize_or_zero(), correction)
                }
            } else {
                // Already overlapping: resolve over one simulation step rather
                // than the longer time horizon to avoid an arbitrarily weak push.
                let w = relative_velocity - relative_position * inverse_step;
                let w_length = w.length().max(0.0001);
                let unit_w = w / w_length;
                let direction = Vec2::new(unit_w.y, -unit_w.x);
                let correction = unit_w * (combined_radius * inverse_step - w_length);
                (direction, correction)
            };
            if direction.length_squared() > 0.5 {
                lines.push(OrcaLine {
                    point: velocities[index] + correction * 0.5,
                    direction,
                });
            }
        }

        let mut result = Vec2::ZERO;
        let failed = Self::orca_linear_program_2(
            &lines,
            ZOMBIE_SPEED,
            preferred_velocity,
            false,
            &mut result,
        );
        if failed < lines.len() {
            Self::orca_linear_program_3(&lines, failed, ZOMBIE_SPEED, &mut result);
        }
        result.clamp_length_max(ZOMBIE_SPEED)
    }

    fn orca_linear_program_1(
        lines: &[OrcaLine],
        line_number: usize,
        radius: f32,
        optimum: Vec2,
        direction_optimum: bool,
        result: &mut Vec2,
    ) -> bool {
        let line = lines[line_number];
        let dot = line.point.dot(line.direction);
        let discriminant = dot * dot + radius * radius - line.point.length_squared();
        if discriminant < 0.0 {
            return false;
        }
        let root = discriminant.sqrt();
        let mut left = -dot - root;
        let mut right = -dot + root;
        for other in lines.iter().take(line_number) {
            let denominator = line.direction.perp_dot(other.direction);
            let numerator = other.direction.perp_dot(line.point - other.point);
            if denominator.abs() <= 1.0e-6 {
                if numerator < 0.0 {
                    return false;
                }
                continue;
            }
            let t = numerator / denominator;
            if denominator >= 0.0 {
                right = right.min(t);
            } else {
                left = left.max(t);
            }
            if left > right {
                return false;
            }
        }
        let t = if direction_optimum {
            if optimum.dot(line.direction) > 0.0 {
                right
            } else {
                left
            }
        } else {
            (line.direction.dot(optimum - line.point)).clamp(left, right)
        };
        *result = line.point + line.direction * t;
        true
    }

    fn orca_linear_program_2(
        lines: &[OrcaLine],
        radius: f32,
        optimum: Vec2,
        direction_optimum: bool,
        result: &mut Vec2,
    ) -> usize {
        *result = if direction_optimum {
            optimum.normalize_or_zero() * radius
        } else {
            optimum.clamp_length_max(radius)
        };
        for (index, line) in lines.iter().enumerate() {
            if line.direction.perp_dot(line.point - *result) > 1.0e-5 {
                let previous = *result;
                if !Self::orca_linear_program_1(
                    lines,
                    index,
                    radius,
                    optimum,
                    direction_optimum,
                    result,
                ) {
                    *result = previous;
                    return index;
                }
            }
        }
        lines.len()
    }

    fn orca_linear_program_3(lines: &[OrcaLine], begin: usize, radius: f32, result: &mut Vec2) {
        let mut distance = 0.0_f32;
        for index in begin..lines.len() {
            let violation = lines[index]
                .direction
                .perp_dot(lines[index].point - *result);
            if violation <= distance {
                continue;
            }
            let mut projected = Vec::with_capacity(index + 1);
            projected.extend_from_slice(&lines[..index]);
            for previous in &lines[..index] {
                let determinant = lines[index].direction.perp_dot(previous.direction);
                let point = if determinant.abs() <= 1.0e-6 {
                    if lines[index].direction.dot(previous.direction) > 0.0 {
                        continue;
                    }
                    (lines[index].point + previous.point) * 0.5
                } else {
                    lines[index].point
                        + lines[index].direction
                            * (previous
                                .direction
                                .perp_dot(lines[index].point - previous.point)
                                / determinant)
                };
                let direction = (previous.direction - lines[index].direction).normalize_or_zero();
                projected.push(OrcaLine { point, direction });
            }
            let previous_result = *result;
            let perpendicular = Vec2::new(-lines[index].direction.y, lines[index].direction.x);
            let failed =
                Self::orca_linear_program_2(&projected, radius, perpendicular, true, result);
            if failed < projected.len() {
                *result = previous_result;
            }
            distance = lines[index]
                .direction
                .perp_dot(lines[index].point - *result);
        }
    }

    /// Rebuilds a sparse aggregate grid from the current Spatial Hash.
    /// Density and mean velocity are accumulated once per occupied 32x32 cell.
    /// A bounded Jacobi relaxation projects a non-negative pressure field from
    /// density excess; its gradient is then sampled by each individual zombie.
    fn rebuild_aggregate_uic_grid(&mut self) {
        self.aggregate_uic_grid.clear();
        self.aggregate_uic_grid.reserve(self.spatial_buckets.len());

        for (&cell, bucket) in &self.spatial_buckets {
            let mut count = 0usize;
            let mut velocity_sum = Vec2::ZERO;
            for &index in bucket {
                if self.alive[index] == 0 {
                    continue;
                }
                count += 1;
                velocity_sum += self.velocities[index];
            }
            if count == 0 {
                continue;
            }

            let density = count as f32;
            let pressure_source = ((density - self.behavior_config.uic_max_density)
                / self.behavior_config.uic_max_density)
                .max(0.0);
            self.aggregate_uic_grid.insert(
                cell,
                AggregateUicCell {
                    mean_velocity: velocity_sum / count as f32,
                    pressure_source,
                    pressure: pressure_source,
                    pressure_gradient: Vec2::ZERO,
                },
            );
        }

        // Missing cells are empty space (zero pressure). The unilateral clamp
        // prevents negative pressure; the 0.18 neighbor factor is contractive.
        for _ in 0..self.behavior_config.uic_pressure_iterations {
            self.aggregate_uic_scratch.clear();
            for (&cell, data) in &self.aggregate_uic_grid {
                let neighbor_pressure = [
                    NavCell {
                        x: cell.x - 1,
                        y: cell.y,
                    },
                    NavCell {
                        x: cell.x + 1,
                        y: cell.y,
                    },
                    NavCell {
                        x: cell.x,
                        y: cell.y - 1,
                    },
                    NavCell {
                        x: cell.x,
                        y: cell.y + 1,
                    },
                ]
                .iter()
                .map(|neighbor| {
                    self.aggregate_uic_grid
                        .get(neighbor)
                        .map_or(0.0, |neighbor| neighbor.pressure)
                })
                .sum::<f32>();
                let pressure = (data.pressure_source + neighbor_pressure * 0.18).clamp(0.0, 64.0);
                self.aggregate_uic_scratch.push((cell, pressure));
            }
            for &(cell, pressure) in &self.aggregate_uic_scratch {
                if let Some(data) = self.aggregate_uic_grid.get_mut(&cell) {
                    data.pressure = pressure;
                }
            }
        }

        // Compute gradients separately to avoid aliasing the sparse map.
        self.aggregate_uic_gradient_scratch.clear();
        for &cell in self.aggregate_uic_grid.keys() {
            let pressure_at = |x: i32, y: i32| {
                self.aggregate_uic_grid
                    .get(&NavCell { x, y })
                    .map_or(0.0, |neighbor| neighbor.pressure)
            };
            let left = pressure_at(cell.x - 1, cell.y);
            let right = pressure_at(cell.x + 1, cell.y);
            let down = pressure_at(cell.x, cell.y - 1);
            let up = pressure_at(cell.x, cell.y + 1);
            self.aggregate_uic_gradient_scratch
                .push((cell, Vec2::new(right - left, up - down) * 0.5));
        }
        for &(cell, gradient) in &self.aggregate_uic_gradient_scratch {
            if let Some(data) = self.aggregate_uic_grid.get_mut(&cell) {
                data.pressure_gradient = gradient;
            }
        }
    }

    fn aggregate_uic_velocity_from(
        aggregate_grid: &HashMap<NavCell, AggregateUicCell>,
        positions: &[Vec2],
        spatial_buckets: &HashMap<NavCell, Vec<usize>>,
        index: usize,
        position: Vec2,
        desired: Vec2,
        config: CrowdBehaviorConfig,
    ) -> Vec2 {
        let Some(cell) = aggregate_grid.get(&Self::spatial_cell(position)) else {
            return desired * ZOMBIE_SPEED;
        };
        let mean_flow = (cell.mean_velocity / ZOMBIE_SPEED).clamp_length_max(1.0);
        let pressure_response =
            -cell.pressure_gradient * (config.uic_pressure_strength * ZOMBIE_SPEED);
        let separation =
            Self::separation_direction_from(positions, spatial_buckets, index, position, config)
                * (config.separation_weight * ZOMBIE_SPEED);
        (desired * ZOMBIE_SPEED
            + mean_flow * (config.aggregate_alignment * ZOMBIE_SPEED)
            + pressure_response
            + separation)
            .clamp_length_max(ZOMBIE_SPEED)
    }

    fn aggregate_crowd_response_from(
        positions: &[Vec2],
        velocities: &[Vec2],
        spatial_buckets: &HashMap<NavCell, Vec<usize>>,
        index: usize,
        position: Vec2,
    ) -> (Vec2, Vec2) {
        // Local aggregate response: estimate neighborhood density, mean flow,
        // and the density gradient from the same bounded spatial neighborhood.
        const RADIUS: f32 = 64.0;
        const REST_DENSITY: f32 = 4.0;
        let cell = Self::spatial_cell(position);
        let mut density = 0.0_f32;
        let mut density_gradient = Vec2::ZERO;
        let mut mean_velocity = Vec2::ZERO;
        let mut velocity_weight = 0.0_f32;

        for offset_y in -2..=2 {
            for offset_x in -2..=2 {
                let neighbor_cell = NavCell {
                    x: cell.x + offset_x,
                    y: cell.y + offset_y,
                };
                let Some(bucket) = spatial_buckets.get(&neighbor_cell) else {
                    continue;
                };
                if bucket.is_empty() {
                    continue;
                }
                let count = bucket.len().min(MAX_NEIGHBOR_CANDIDATES_PER_BUCKET);
                let start =
                    Self::neighbor_sample_start(index, cell, offset_x, offset_y, bucket.len());
                for candidate in 0..count {
                    let other = bucket[(start + candidate * bucket.len() / count) % bucket.len()];
                    if other == index {
                        continue;
                    }
                    let delta = positions[other] - position;
                    let distance = delta.length();
                    if distance <= 0.001 || distance >= RADIUS {
                        continue;
                    }
                    let q = 1.0 - distance / RADIUS;
                    let weight = q * q;
                    density += weight;
                    density_gradient -= delta / distance * (2.0 * q / RADIUS);
                    mean_velocity += velocities[other] * weight;
                    velocity_weight += weight;
                }
            }
        }

        let compression = ((density - REST_DENSITY) / REST_DENSITY).clamp(0.0, 3.0);
        let pressure = density_gradient.normalize_or_zero() * compression;
        let flow = if velocity_weight > 0.0001 {
            (mean_velocity / velocity_weight / ZOMBIE_SPEED).clamp_length_max(1.0)
        } else {
            Vec2::ZERO
        };
        (flow, pressure)
    }

    fn sph_crowd_response_from(
        positions: &[Vec2],
        velocities: &[Vec2],
        spatial_buckets: &HashMap<NavCell, Vec<usize>>,
        index: usize,
        position: Vec2,
    ) -> (Vec2, Vec2) {
        // Compact SPH-inspired local density response. The compact-support
        // kernel keeps work local; the bounded bucket sampler caps worst-case cost.
        const SMOOTHING_RADIUS: f32 = 48.0;
        const REST_DENSITY: f32 = 3.0;
        let cell = Self::spatial_cell(position);
        let mut density = 0.0_f32;
        let mut pressure_gradient = Vec2::ZERO;
        let mut viscosity_sum = Vec2::ZERO;
        let mut viscosity_weight = 0.0_f32;

        for offset_y in -1..=1 {
            for offset_x in -1..=1 {
                let neighbor_cell = NavCell {
                    x: cell.x + offset_x,
                    y: cell.y + offset_y,
                };
                let Some(bucket) = spatial_buckets.get(&neighbor_cell) else {
                    continue;
                };
                if bucket.is_empty() {
                    continue;
                }
                let count = bucket.len().min(MAX_NEIGHBOR_CANDIDATES_PER_BUCKET);
                let start =
                    Self::neighbor_sample_start(index, cell, offset_x, offset_y, bucket.len());
                for candidate in 0..count {
                    let other = bucket[(start + candidate * bucket.len() / count) % bucket.len()];
                    if other == index {
                        continue;
                    }
                    let delta = positions[other] - position;
                    let distance = delta.length();
                    if distance <= 0.001 || distance >= SMOOTHING_RADIUS {
                        continue;
                    }
                    let q = 1.0 - distance / SMOOTHING_RADIUS;
                    let weight = q * q;
                    density += weight;
                    pressure_gradient -= delta / distance * weight;
                    viscosity_sum += (velocities[other] - velocities[index]) * weight;
                    viscosity_weight += weight;
                }
            }
        }

        let compression = ((density - REST_DENSITY) / REST_DENSITY).clamp(0.0, 4.0);
        let pressure = pressure_gradient.normalize_or_zero() * compression;
        let viscosity = if viscosity_weight > 0.0001 {
            (viscosity_sum / viscosity_weight / ZOMBIE_SPEED).clamp_length_max(1.0)
        } else {
            Vec2::ZERO
        };
        (pressure, viscosity)
    }

    fn orca_inspired_velocity_from(
        positions: &[Vec2],
        velocities: &[Vec2],
        spatial_buckets: &HashMap<NavCell, Vec<usize>>,
        index: usize,
        position: Vec2,
        preferred_velocity: Vec2,
        config: CrowdBehaviorConfig,
    ) -> Vec2 {
        // Reciprocal velocity-obstacle approximation: predict closest approach
        // over a finite horizon and share the avoidance correction equally.
        // This is deliberately labelled ORCA-inspired, not a full RVO2 LP solver.
        let cell = Self::spatial_cell(position);
        let horizon = config.orca_horizon_seconds;
        let radius = config.collision_diameter;
        let radius_squared = radius * radius;
        let mut avoidance = Vec2::ZERO;
        let mut used = 0usize;

        'buckets: for offset_y in -1..=1 {
            for offset_x in -1..=1 {
                let neighbor_cell = NavCell {
                    x: cell.x + offset_x,
                    y: cell.y + offset_y,
                };
                let Some(bucket) = spatial_buckets.get(&neighbor_cell) else {
                    continue;
                };
                if bucket.is_empty() {
                    continue;
                }
                let count = bucket.len().min(MAX_NEIGHBOR_CANDIDATES_PER_BUCKET);
                let start =
                    Self::neighbor_sample_start(index, cell, offset_x, offset_y, bucket.len());
                for candidate in 0..count {
                    let other = bucket[(start + candidate * bucket.len() / count) % bucket.len()];
                    if other == index {
                        continue;
                    }
                    let relative_position = positions[other] - position;
                    if relative_position.length_squared() > (radius * 3.0).powi(2) {
                        continue;
                    }
                    let relative_velocity = preferred_velocity - velocities[other];
                    let speed_squared = relative_velocity.length_squared();
                    let time = if speed_squared > 0.0001 {
                        (-relative_position.dot(relative_velocity) / speed_squared)
                            .clamp(0.0, horizon)
                    } else {
                        0.0
                    };
                    let closest = relative_position + relative_velocity * time;
                    let distance_squared = closest.length_squared();
                    if distance_squared < radius_squared {
                        let distance = distance_squared.sqrt();
                        let away = if distance > 0.001 {
                            -closest / distance
                        } else {
                            Self::overlap_direction(index, other)
                        };
                        let urgency = 1.0 - time / horizon;
                        avoidance +=
                            away * ((radius - distance) / radius).clamp(0.0, 1.0) * urgency * 0.5;
                        used += 1;
                        if used >= MAX_BEHAVIOR_NEIGHBORS {
                            break 'buckets;
                        }
                    }
                }
            }
        }

        (preferred_velocity + avoidance * ZOMBIE_SPEED).clamp_length_max(ZOMBIE_SPEED)
    }

    fn collision_correction_from(
        positions: &[Vec2],
        spatial_buckets: &HashMap<NavCell, Vec<usize>>,
        index: usize,
        position: Vec2,
        config: CrowdBehaviorConfig,
    ) -> Vec2 {
        let cell = Self::spatial_cell(position);
        let minimum_distance_squared = config.collision_diameter * config.collision_diameter;
        let neighbor_limit = if config.solver == CrowdSolver::HardBody {
            MAX_BEHAVIOR_NEIGHBORS
        } else {
            config.max_collision_neighbors.min(MAX_BEHAVIOR_NEIGHBORS)
        };
        let mut nearest = [(f32::MAX, usize::MAX); MAX_BEHAVIOR_NEIGHBORS];

        for offset_y in -1..=1 {
            for offset_x in -1..=1 {
                let neighbor_cell = NavCell {
                    x: cell.x + offset_x,
                    y: cell.y + offset_y,
                };
                let Some(bucket) = spatial_buckets.get(&neighbor_cell) else {
                    continue;
                };
                if bucket.is_empty() {
                    continue;
                }
                let candidate_count = bucket.len().min(MAX_NEIGHBOR_CANDIDATES_PER_BUCKET);
                let start =
                    Self::neighbor_sample_start(index, cell, offset_x, offset_y, bucket.len());
                for candidate in 0..candidate_count {
                    let bucket_offset =
                        (start + candidate * bucket.len() / candidate_count) % bucket.len();
                    let other_index = bucket[bucket_offset];
                    if other_index == index {
                        continue;
                    }
                    let distance_squared = position.distance_squared(positions[other_index]);
                    if distance_squared >= minimum_distance_squared {
                        continue;
                    }
                    let mut insertion = neighbor_limit;
                    for slot in 0..neighbor_limit {
                        if distance_squared < nearest[slot].0 {
                            insertion = slot;
                            break;
                        }
                    }
                    if insertion < neighbor_limit {
                        for slot in (insertion + 1..neighbor_limit).rev() {
                            nearest[slot] = nearest[slot - 1];
                        }
                        nearest[insertion] = (distance_squared, other_index);
                    }
                }
            }
        }

        let mut correction = Vec2::ZERO;
        for (distance_squared, other_index) in nearest.into_iter().take(neighbor_limit) {
            if other_index == usize::MAX {
                continue;
            }
            let delta = position - positions[other_index];
            if distance_squared > 0.0001 {
                let distance = distance_squared.sqrt();
                correction += delta / distance * ((config.collision_diameter - distance) * 0.5);
            } else {
                correction +=
                    Self::overlap_direction(index, other_index) * (config.collision_diameter * 0.5);
            }
        }
        let length = correction.length();
        if length > config.max_collision_correction && length > 0.0 {
            correction * (config.max_collision_correction / length)
        } else {
            correction
        }
    }

    fn spatial_cell(position: Vec2) -> NavCell {
        NavCell {
            x: (position.x / SPATIAL_CELL_SIZE).floor() as i32,
            y: (position.y / SPATIAL_CELL_SIZE).floor() as i32,
        }
    }

    /// Selects an adjacent spatial cell with a lower target cost. Occupancy is
    /// read directly from the already-built spatial hash; no extra neighbor scan
    /// or per-zombie allocation is required. A full destination is never selected.
    fn capacity_aware_direction_from(
        spatial_buckets: &HashMap<NavCell, Vec<usize>>,
        position: Vec2,
        target: Vec2,
        fallback_direction: Vec2,
        config: CrowdBehaviorConfig,
    ) -> Vec2 {
        let current_cell = Self::spatial_cell(position);
        let current_center = Vec2::new(
            (current_cell.x as f32 + 0.5) * SPATIAL_CELL_SIZE,
            (current_cell.y as f32 + 0.5) * SPATIAL_CELL_SIZE,
        );
        let current_distance = current_center.distance(target);

        // If the target is already inside this cell, retain normal continuous steering.
        if Self::spatial_cell(target) == current_cell {
            return fallback_direction;
        }

        let mut best_score = f32::INFINITY;
        let mut best_direction = Vec2::ZERO;
        for offset_y in -1..=1 {
            for offset_x in -1..=1 {
                if offset_x == 0 && offset_y == 0 {
                    continue;
                }
                let candidate = NavCell {
                    x: current_cell.x + offset_x,
                    y: current_cell.y + offset_y,
                };
                let center = Vec2::new(
                    (candidate.x as f32 + 0.5) * SPATIAL_CELL_SIZE,
                    (candidate.y as f32 + 0.5) * SPATIAL_CELL_SIZE,
                );
                let distance = center.distance(target);
                // Avoid lateral/backward detours that do not improve target progress.
                if distance >= current_distance {
                    continue;
                }
                let occupancy = spatial_buckets.get(&candidate).map_or(0, Vec::len);
                if occupancy >= config.cell_capacity_hard_limit {
                    continue;
                }
                let excess = occupancy
                    .saturating_add(1)
                    .saturating_sub(config.cell_capacity_soft_start);
                let occupancy_cost = excess as f32 * config.cell_capacity_penalty_per_zombie;
                let score = distance + occupancy_cost;
                if score < best_score {
                    best_score = score;
                    best_direction = (center - position).normalize_or_zero();
                }
            }
        }

        if best_direction == Vec2::ZERO {
            // No admissible forward cell: wait rather than enter a full cell.
            Vec2::ZERO
        } else {
            best_direction
        }
    }

    fn overlap_direction(index: usize, other_index: usize) -> Vec2 {
        let low = index.min(other_index) as u64;
        let high = index.max(other_index) as u64;
        let seed = low.wrapping_mul(1_103_515_245) ^ high.wrapping_mul(12_345);
        let angle = (seed % 6_283) as f32 / 1_000.0;
        let direction = Vec2::new(angle.cos(), angle.sin());
        if index < other_index {
            direction
        } else {
            -direction
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearby_player_cells_share_a_flow_field_anchor() {
        let a = NavCell { x: 0, y: 0 }.flow_anchor();
        let b = NavCell { x: 1, y: 1 }.flow_anchor();
        let c = NavCell { x: 8, y: 0 }.flow_anchor();
        assert_eq!(a, b);
        assert_ne!(a, c);

        let negative_a = NavCell { x: -1, y: -1 }.flow_anchor();
        let negative_b = NavCell { x: -2, y: -2 }.flow_anchor();
        assert_eq!(negative_a, negative_b);
    }

    #[test]
    fn flow_field_points_toward_an_open_destination() {
        let navigation = NavigationGrid::default();
        let field = FlowField::build(NavCell { x: 0, y: 0 }, &navigation);
        let direction = field.sample_direction(Vec2::new(NAV_CELL_SIZE * 4.5, NAV_CELL_SIZE * 0.5));

        assert!(direction.x < -0.5);
        assert!(direction.y.abs() < 0.5);
    }

    #[test]
    fn flow_field_routes_around_a_blocked_barrier() {
        let mut navigation = NavigationGrid::default();
        for y in -3..=3 {
            navigation.set_blocked(0, y, true);
        }

        let field = FlowField::build(NavCell { x: 4, y: 0 }, &navigation);
        let direction =
            field.sample_direction(Vec2::new(NAV_CELL_SIZE * -3.5, NAV_CELL_SIZE * 0.5));

        assert!(direction.y.abs() > 0.1);
        assert_ne!(
            field.distance_at_world_cell(NavCell { x: -4, y: 0 }),
            Some(u32::MAX)
        );
    }

    #[test]
    fn flow_field_outside_local_bounds_points_toward_destination() {
        let navigation = NavigationGrid::default();
        let field = FlowField::build(NavCell { x: 0, y: 0 }, &navigation);
        let direction = field.sample_direction(Vec2::new(20_000.0, 0.0));
        assert!(direction.x < -0.9);
        assert!(direction.y.abs() < 0.1);
    }

    #[test]
    fn zombie_stats_are_shared_by_each_consecutive_group_of_five_across_spawn_calls() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 2).unwrap();
        crowd.spawn_debug_zombies(Vec2::ZERO, 3).unwrap();
        crowd.spawn_debug_zombies(Vec2::ZERO, 5).unwrap();

        for start in [0usize, 5] {
            for index in (start + 1)..(start + 5) {
                assert_eq!(crowd.strengths[index], crowd.strengths[start]);
                assert_eq!(crowd.displacements[index], crowd.displacements[start]);
                assert_eq!(crowd.health[index], crowd.health[start]);
            }
        }
        assert!([10, 20, 30, 40, 50].contains(&crowd.strengths[0]));
        assert!([10, 15, 20, 25, 30].contains(&crowd.displacements[0]));
        assert!([20.0, 30.0, 40.0, 50.0, 60.0].contains(&crowd.health[0]));
    }

    #[test]
    fn displacement_ten_means_one_world_block_per_second() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();
        crowd.displacements[0] = 10;
        crowd.set_behavior_config(CrowdBehaviorConfig {
            separation_mode: SeparationMode::Disabled,
            collision_enabled: false,
            ..CrowdBehaviorConfig::default()
        });
        crowd.update(0.05, Vec2::new(10_000.0, 0.0));
        assert!((crowd.velocities[0].length() - NAV_CELL_WORLD_SIZE).abs() < 0.01);
    }

    #[test]
    fn debug_wave_creates_groups_without_automatic_spawning() {
        let mut crowd = ZombieCrowd::default();

        assert!(crowd.is_empty());
        assert_eq!(crowd.spawn_debug_wave(Vec2::ZERO).unwrap(), DEBUG_WAVE_SIZE);
        assert_eq!(crowd.len(), DEBUG_WAVE_SIZE);
        assert_eq!(crowd.horde_count(), DEBUG_WAVE_SIZE / HORDE_MAX_SIZE);
        assert!(crowd.hordes.iter().all(|horde| horde.len <= HORDE_MAX_SIZE));
    }

    #[test]
    fn spawning_limits_each_block_to_three_zombies_and_keeps_spacing() {
        let mut crowd = ZombieCrowd::default();
        assert_eq!(crowd.spawn_debug_zombies(Vec2::ZERO, 1_000).unwrap(), 1_000);

        for (&cell, bucket) in &crowd.spatial_buckets {
            let living: Vec<usize> = bucket
                .iter()
                .copied()
                .filter(|&index| crowd.alive[index] != 0)
                .collect();
            assert!(
                living.len() <= MAX_ZOMBIES_PER_SPAWN_CELL,
                "block {cell:?} contains {} living zombies",
                living.len()
            );

            for first in 0..living.len() {
                for second in first + 1..living.len() {
                    assert!(
                        crowd.positions[living[first]]
                            .distance_squared(crowd.positions[living[second]])
                            >= SPAWN_MIN_SEPARATION.powi(2),
                        "zombies in block {cell:?} spawned too close together"
                    );
                }
            }
        }

        // Validate spacing across block boundaries as well as within each block.
        let minimum_distance_squared = SPAWN_MIN_SEPARATION.powi(2);
        for (&cell, bucket) in &crowd.spatial_buckets {
            for &index in bucket {
                if crowd.alive[index] == 0 {
                    continue;
                }
                let position = crowd.positions[index];
                for offset_y in -1..=1 {
                    for offset_x in -1..=1 {
                        let neighbor = NavCell {
                            x: cell.x + offset_x,
                            y: cell.y + offset_y,
                        };
                        let Some(neighbor_bucket) = crowd.spatial_buckets.get(&neighbor) else {
                            continue;
                        };
                        for &other in neighbor_bucket {
                            if other <= index || crowd.alive[other] == 0 {
                                continue;
                            }
                            assert!(
                                position.distance_squared(crowd.positions[other])
                                    >= minimum_distance_squared,
                                "zombies {index} and {other} spawned less than 16 units apart"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn later_spawn_batches_respect_zombies_already_in_each_block() {
        let mut crowd = ZombieCrowd::default();
        assert_eq!(crowd.spawn_debug_zombies(Vec2::ZERO, 2).unwrap(), 2);
        assert_eq!(crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap(), 1);

        let full_blocks = crowd
            .spatial_buckets
            .values()
            .filter(|bucket| {
                bucket
                    .iter()
                    .filter(|&&index| crowd.alive[index] != 0)
                    .count()
                    == 3
            })
            .count();
        assert_eq!(
            full_blocks, 1,
            "the third zombie should use the remaining slot"
        );

        for bucket in crowd.spatial_buckets.values() {
            let living = bucket
                .iter()
                .filter(|&&index| crowd.alive[index] != 0)
                .count();
            assert!(living <= MAX_ZOMBIES_PER_SPAWN_CELL);
        }
    }

    #[test]
    fn custom_spawn_has_no_old_50000_zombie_cap() {
        let mut crowd = ZombieCrowd::default();

        let requested = 50_001;
        assert_eq!(
            crowd.spawn_debug_zombies(Vec2::ZERO, requested).unwrap(),
            requested
        );
        assert_eq!(crowd.len(), requested);
        assert_eq!(crowd.horde_count(), requested.div_ceil(HORDE_MAX_SIZE));
        assert!(crowd.hordes.iter().all(|horde| horde.len <= HORDE_MAX_SIZE));
    }

    #[test]
    fn allocation_failure_does_not_create_a_partial_wave() {
        let mut crowd = ZombieCrowd::default();
        assert!(crowd.spawn_debug_zombies(Vec2::ZERO, usize::MAX).is_err());
        assert!(crowd.is_empty());
        assert_eq!(crowd.horde_count(), 0);
    }

    #[test]
    fn parallel_override_forces_serial_and_rayon_paths() {
        let mut serial = ZombieCrowd::default();
        serial.spawn_debug_zombies(Vec2::ZERO, 128).unwrap();
        serial.set_parallel_min_zombies_override(Some(usize::MAX));
        serial.update(1.0 / 20.0, Vec2::new(100.0, 0.0));
        assert!(!serial.diagnostics().parallel_execution);

        let mut parallel = ZombieCrowd::default();
        parallel.spawn_debug_zombies(Vec2::ZERO, 128).unwrap();
        parallel.set_parallel_min_zombies_override(Some(0));
        parallel.update(1.0 / 20.0, Vec2::new(100.0, 0.0));
        assert!(parallel.diagnostics().parallel_execution);
    }

    #[test]
    fn simulation_lod_uses_three_distance_bands() {
        assert_eq!(ZombieCrowd::update_interval(0.0), 1);
        assert_eq!(
            ZombieCrowd::update_interval(NEAR_SIMULATION_RADIUS.powi(2)),
            1
        );
        assert_eq!(
            ZombieCrowd::update_interval((NEAR_SIMULATION_RADIUS + 1.0).powi(2)),
            MEDIUM_UPDATE_INTERVAL
        );
        assert_eq!(
            ZombieCrowd::update_interval(MEDIUM_SIMULATION_RADIUS.powi(2)),
            MEDIUM_UPDATE_INTERVAL
        );
        assert_eq!(
            ZombieCrowd::update_interval((MEDIUM_SIMULATION_RADIUS + 1.0).powi(2)),
            FAR_UPDATE_INTERVAL
        );
    }

    #[test]
    fn staggered_updates_can_be_disabled_without_disabling_lod() {
        // LOD still schedules one update every N ticks when phase staggering is off.
        let unstaggered = (0..FAR_UPDATE_INTERVAL)
            .filter(|tick| ZombieCrowd::should_update(3, *tick, FAR_UPDATE_INTERVAL, false))
            .count();
        assert_eq!(unstaggered, 1);
        assert!(ZombieCrowd::should_update(3, 0, FAR_UPDATE_INTERVAL, false));
        assert!(ZombieCrowd::should_update(0, 0, FAR_UPDATE_INTERVAL, false));

        // With staggering enabled, stable indices are distributed across ticks.
        assert_ne!(
            ZombieCrowd::should_update(0, 0, FAR_UPDATE_INTERVAL, true),
            ZombieCrowd::should_update(1, 0, FAR_UPDATE_INTERVAL, true)
        );
    }

    #[test]
    fn simulation_lod_staggers_medium_and_far_updates() {
        let medium_updates = (0..MEDIUM_UPDATE_INTERVAL)
            .filter(|tick| ZombieCrowd::should_update(0, *tick, MEDIUM_UPDATE_INTERVAL, true))
            .count();
        let far_updates = (0..FAR_UPDATE_INTERVAL)
            .filter(|tick| ZombieCrowd::should_update(0, *tick, FAR_UPDATE_INTERVAL, true))
            .count();

        assert_eq!(medium_updates, 1);
        assert_eq!(far_updates, 1);

        // Neighboring indices are distributed across different ticks.
        assert_ne!(
            ZombieCrowd::should_update(0, 0, FAR_UPDATE_INTERVAL, true),
            ZombieCrowd::should_update(1, 0, FAR_UPDATE_INTERVAL, true)
        );
    }

    #[test]
    fn stuck_detection_and_sleep_wake_are_independently_configurable() {
        let mut config = CrowdBehaviorConfig::default();
        assert!(!config.stuck_detection_enabled);
        assert!(!config.sleep_wake_enabled);

        config.stuck_detection_enabled = true;
        config.sleep_wake_enabled = false;
        let detection_only = config.sanitized();
        assert!(detection_only.stuck_detection_enabled);
        assert!(!detection_only.sleep_wake_enabled);

        config.stuck_detection_enabled = false;
        config.sleep_wake_enabled = true;
        let sleep_only = config.sanitized();
        assert!(!sleep_only.stuck_detection_enabled);
        assert!(sleep_only.sleep_wake_enabled);
    }

    #[test]
    fn event_driven_steering_is_cached_until_a_navigation_event() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();
        crowd.positions[0] = Vec2::new(100.0, 0.0);
        crowd.previous_positions[0] = crowd.positions[0];
        let mut config = CrowdBehaviorConfig::default();
        config.event_driven_movement = true;
        crowd.set_behavior_config(config);

        // Keep the zombie stationary so this checks cache reuse rather than
        // invalidation caused by normal movement across a navigation-cell edge.
        let initial_target = Vec2::new(100.0, 0.0);
        crowd.update(0.05, initial_target);
        let cached = crowd.event_steering_state[0];
        assert_eq!(cached.0, NavCell::from_world(crowd.positions[0]));

        // A second update with no relevant event must retain the cached state.
        crowd.update(0.05, initial_target);
        assert_eq!(crowd.event_steering_state[0], cached);

        // Crossing a navigation-cell boundary invalidates and refreshes the cache.
        crowd.positions[0].x += NAV_CELL_SIZE * 2.0;
        crowd.previous_positions[0] = crowd.positions[0];
        crowd.rebuild_spatial_hash();
        crowd.update(0.05, initial_target);
        assert_ne!(crowd.event_steering_state[0].0, cached.0);

        // A target-cell change is also an invalidation event.
        let before_target_change = crowd.event_steering_state[0];
        crowd.update(0.05, Vec2::new(NAV_CELL_SIZE * 4.0, 0.0));
        assert_ne!(crowd.event_steering_state[0].1, before_target_change.1);
    }

    #[test]
    fn event_driven_steering_tracks_the_selected_structure_target() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();
        crowd.positions[0] = Vec2::new(100.0, 0.0);
        crowd.previous_positions[0] = crowd.positions[0];
        crowd.set_structure_targets(vec![(Vec2::new(320.0, 0.0), 1_000.0, 1)]);

        let mut config = CrowdBehaviorConfig::default();
        config.event_driven_movement = true;
        crowd.set_behavior_config(config);
        crowd.update(0.05, Vec2::ZERO);

        assert_eq!(
            crowd.event_steering_state[0].1,
            NavCell::from_world(Vec2::new(320.0, 0.0))
        );
    }

    #[test]
    fn zombies_keep_moving_between_far_steering_updates() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();
        crowd.positions[0] = Vec2::new(2_000.0, 0.0);
        crowd.previous_positions[0] = crowd.positions[0];
        crowd.velocities[0] = Vec2::new(-ZOMBIE_SPEED, 0.0);
        crowd.simulation_tick = 1;

        // Index zero is not scheduled on this far-band tick.
        crowd.update(0.05, Vec2::ZERO);
        let after_first_tick = crowd.positions[0].x;
        crowd.update(0.05, Vec2::ZERO);

        assert!(after_first_tick < 2_000.0);
        assert!(crowd.positions[0].x < after_first_tick);
    }

    #[test]
    fn open_map_does_not_allocate_hierarchical_source_nodes() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();

        crowd.update(0.05, Vec2::ZERO);

        assert!(crowd.source_nodes.is_empty());
        assert_eq!(crowd.source_nodes.capacity(), 0);
    }

    #[test]
    fn open_navigation_steers_directly_to_the_actual_target() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();

        // This target shares an 8x8-cell cache sector with its anchor, but is
        // deliberately far from the anchor's center.
        let start = Vec2::new(700.0, 600.0);
        let target = Vec2::new(255.0, 10.0);
        crowd.positions[0] = start;
        crowd.previous_positions[0] = start;
        crowd.rebuild_spatial_hash();

        crowd.update(0.05, target);

        let expected = (target - start).normalize();
        let actual = crowd.velocities[0].normalize();
        assert!(
            actual.dot(expected) > 0.9999,
            "open-map steering should point at the actual target; expected {expected:?}, got {actual:?}"
        );
        assert!(crowd.flow_fields.is_empty());
        assert!(crowd.portal_flow_fields.is_empty());
    }

    #[test]
    fn zombies_move_toward_the_target() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_wave(Vec2::ZERO).unwrap();
        let initial = crowd.positions[0].length();

        crowd.update(0.05, Vec2::ZERO);

        assert!(crowd.positions[0].length() < initial);
    }

    #[test]
    fn zombies_inside_the_goal_cell_keep_moving_toward_the_player() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_wave(Vec2::ZERO).unwrap();
        let start = Vec2::new(80.0, 80.0);
        crowd.positions[0] = start;
        crowd.previous_positions[0] = start;

        crowd.update(0.05, Vec2::ZERO);

        assert!(crowd.positions[0].length() < start.length());
    }

    #[test]
    fn zombies_inside_the_old_arrival_radius_keep_moving_toward_the_player() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();

        // This was inside the old 26-unit arrival radius. With no neighbors,
        // separation is zero, so the previous implementation stopped here.
        let start = Vec2::new(20.0, 0.0);
        crowd.positions[0] = start;
        crowd.previous_positions[0] = start;
        crowd.velocities[0] = Vec2::ZERO;
        crowd.rebuild_spatial_hash();

        crowd.update(0.05, Vec2::ZERO);

        assert!(
            crowd.positions[0].x < start.x,
            "zombie stopped at the old invisible arrival boundary: {:?}",
            crowd.positions[0]
        );
    }
    #[test]
    fn overlapping_zombies_receive_separation_correction() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 2).unwrap();
        crowd.positions[0] = Vec2::ZERO;
        crowd.positions[1] = Vec2::ZERO;
        crowd.previous_positions[0] = Vec2::ZERO;
        crowd.previous_positions[1] = Vec2::ZERO;
        crowd.update(0.05, Vec2::new(500.0, 0.0));
        assert!(crowd.positions[0].distance(crowd.positions[1]) > 0.1);
    }

    #[test]
    fn visible_render_extraction_skips_offscreen_zombies() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 3).unwrap();
        crowd.positions[0] = Vec2::new(10.0, 10.0);
        crowd.positions[1] = Vec2::new(500.0, 500.0);
        crowd.positions[2] = Vec2::new(-500.0, -500.0);
        crowd.previous_positions.clone_from(&crowd.positions);
        crowd.rebuild_spatial_hash();

        let mut visible = Vec::new();
        crowd.fill_render_positions_in_bounds(1.0, Vec2::ZERO, Vec2::splat(100.0), &mut visible);

        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0], Vec2::new(10.0, 10.0));
    }

    #[test]
    fn sector_navigation_returns_a_real_portal_between_open_sectors() {
        let navigation = NavigationGrid::default();
        let mut navigator = SectorNavigator::default();
        let start = navigator
            .node_for_cell(NavCell { x: -20, y: 2 }, &navigation)
            .unwrap();
        let goal = navigator
            .node_for_cell(NavCell { x: 20, y: 2 }, &navigation)
            .unwrap();
        let waypoint = navigator
            .route_waypoint(start, goal, NavCell { x: 20, y: 2 }, &navigation)
            .unwrap();
        let portal = NavCell::from_world(waypoint);
        assert!(navigation.is_walkable(portal));
        assert_eq!(SectorNavigator::sector_of(portal), (0, 0));
    }

    #[test]
    fn sector_components_do_not_route_through_a_fully_sealed_component() {
        let mut navigation = NavigationGrid::default();
        for coordinate in 0..NAV_SECTOR_SIZE {
            navigation.set_blocked(0, coordinate, true);
            navigation.set_blocked(NAV_SECTOR_SIZE - 1, coordinate, true);
            navigation.set_blocked(coordinate, 0, true);
            navigation.set_blocked(coordinate, NAV_SECTOR_SIZE - 1, true);
        }
        let mut navigator = SectorNavigator::default();
        let start = navigator
            .node_for_cell(NavCell { x: 3, y: 3 }, &navigation)
            .unwrap();
        let goal_cell = NavCell {
            x: NAV_SECTOR_SIZE + 4,
            y: 3,
        };
        let goal = navigator.node_for_cell(goal_cell, &navigation).unwrap();
        assert!(navigator
            .route_waypoint(start, goal, goal_cell, &navigation)
            .is_none());
    }

    #[test]
    fn portal_flow_field_lookup_is_direct_and_matches_the_requested_portal() {
        let navigation = NavigationGrid::default();
        let source = SectorNode {
            x: 0,
            y: 0,
            component: 0,
        };
        let requested_portal = NavCell {
            x: NAV_SECTOR_SIZE,
            y: 3,
        };
        let stale_portal = NavCell {
            x: NAV_SECTOR_SIZE,
            y: 4,
        };
        let portal_targets = HashMap::from([(source, requested_portal)]);
        let fields = VecDeque::from([
            PortalFlowField::build(source, stale_portal, &navigation),
            PortalFlowField::build(source, requested_portal, &navigation),
        ]);

        let mut lookup = HashMap::new();
        fill_portal_flow_field_lookup(&mut lookup, &portal_targets, &fields);

        assert_eq!(lookup.get(&source), Some(&(requested_portal, 1)));
    }

    #[test]
    fn portal_cache_holds_all_106_active_portals_from_the_benchmark() {
        let mut crowd = ZombieCrowd::default();
        for sector_x in 0..106 {
            let source = SectorNode {
                x: sector_x,
                y: 0,
                component: 0,
            };
            let portal = NavCell {
                x: (sector_x + 1) * NAV_SECTOR_SIZE,
                y: 3,
            };
            crowd.ensure_portal_flow_field(source, portal);
        }

        assert!(PORTAL_FLOW_FIELD_CACHE_CAPACITY >= 106);
        assert_eq!(crowd.portal_flow_fields.len(), 106);
    }

    #[test]
    fn portal_flow_field_cache_is_reused_and_invalidated() {
        let mut crowd = ZombieCrowd::default();
        let source = SectorNode {
            x: 0,
            y: 0,
            component: 0,
        };
        let portal = NavCell {
            x: NAV_SECTOR_SIZE,
            y: 3,
        };

        crowd.ensure_portal_flow_field(source, portal);
        assert_eq!(crowd.portal_flow_fields.len(), 1);
        let cached_ptr = crowd.portal_flow_fields.front().unwrap() as *const PortalFlowField;

        crowd.ensure_portal_flow_field(source, portal);
        let cached_ptr_after = crowd.portal_flow_fields.front().unwrap() as *const PortalFlowField;
        assert_eq!(cached_ptr, cached_ptr_after);

        crowd.navigation.set_blocked(7, 3, true);
        crowd.invalidate_navigation_caches();
        assert!(crowd.portal_flow_fields.is_empty());

        crowd.ensure_portal_flow_field(source, portal);
        assert_eq!(crowd.portal_flow_fields.len(), 1);
        assert_eq!(
            crowd
                .portal_flow_fields
                .front()
                .unwrap()
                .navigation_revision,
            crowd.navigation.revision
        );
    }

    #[test]
    fn portal_flow_field_stays_inside_its_source_sector_and_routes_to_the_gap() {
        let mut navigation = NavigationGrid::default();
        for y in 0..NAV_SECTOR_SIZE {
            if y != 5 {
                navigation.set_blocked(NAV_SECTOR_SIZE - 1, y, true);
            }
        }
        let source = SectorNode {
            x: 0,
            y: 0,
            component: 0,
        };
        let portal = NavCell {
            x: NAV_SECTOR_SIZE,
            y: 5,
        };
        let field = PortalFlowField::build(source, portal, &navigation);
        assert_eq!(field.distances.len(), 32 * 32);

        let mut cursor = NavCell { x: 20, y: 0 };
        let opening = NavCell {
            x: NAV_SECTOR_SIZE - 1,
            y: 5,
        };
        for _ in 0..128 {
            if cursor == opening {
                break;
            }
            let index = PortalFlowField::index_in(field.origin, cursor).unwrap();
            let direction = field.directions[index];
            assert_ne!(
                direction,
                Vec2::ZERO,
                "portal gradient stopped at {cursor:?}"
            );
            let next = NavCell {
                x: cursor.x + direction.x.round() as i32,
                y: cursor.y + direction.y.round() as i32,
            };
            assert!(navigation.is_walkable(next));
            let next_index = PortalFlowField::index_in(field.origin, next).unwrap();
            assert!(
                field.distances[next_index] < field.distances[index],
                "portal gradient did not descend from {cursor:?}"
            );
            cursor = next;
        }
        assert_eq!(cursor, opening);
    }

    #[test]
    fn sector_cache_is_reused_and_invalidated_when_navigation_changes() {
        let mut crowd = ZombieCrowd::default();
        let cell = NavCell { x: 3, y: 3 };
        let first = crowd
            .sector_navigator
            .node_for_cell(cell, &crowd.navigation);
        assert!(first.is_some());
        assert_eq!(crowd.sector_navigator.sectors.len(), 1);

        // Repeated lookup must use the same persistent sector data.
        let cached_ptr = crowd.sector_navigator.sectors.get(&(0, 0)).unwrap() as *const SectorData;
        let second = crowd
            .sector_navigator
            .node_for_cell(cell, &crowd.navigation);
        let cached_ptr_after =
            crowd.sector_navigator.sectors.get(&(0, 0)).unwrap() as *const SectorData;
        assert_eq!(first, second);
        assert_eq!(cached_ptr, cached_ptr_after);

        crowd.navigation.set_blocked(3, 3, true);
        crowd.invalidate_navigation_caches();
        assert!(crowd
            .sector_navigator
            .node_for_cell(cell, &crowd.navigation)
            .is_none());
        // A blocked cell is rejected before sector data needs to be rebuilt.
        assert_eq!(crowd.sector_navigator.sectors.len(), 0);
    }

    #[test]
    fn sector_navigation_handles_negative_coordinates() {
        assert_eq!(
            SectorNavigator::sector_of(NavCell { x: -1, y: -8 }),
            (-1, -1)
        );
        assert_eq!(
            SectorNavigator::sector_of(NavCell { x: -33, y: 7 }),
            (-2, 0)
        );
    }

    #[test]
    fn flow_field_routes_through_the_only_open_gap_in_a_long_wall() {
        let mut navigation = NavigationGrid::default();
        for y in -FLOW_FIELD_RADIUS..=FLOW_FIELD_RADIUS {
            if y != 10 {
                navigation.set_blocked(0, y, true);
            }
        }

        let field = FlowField::build(NavCell { x: 5, y: 0 }, &navigation);
        let mut cursor = NavCell { x: -5, y: 0 };
        let goal = NavCell { x: 5, y: 0 };

        for _ in 0..128 {
            if cursor == goal {
                break;
            }
            let index = FlowField::index_in(field.origin, cursor).unwrap();
            let direction = field.directions[index];
            assert_ne!(direction, Vec2::ZERO, "gradient stopped at {cursor:?}");

            let next = NavCell {
                x: cursor.x + direction.x.round() as i32,
                y: cursor.y + direction.y.round() as i32,
            };
            assert!(navigation.is_walkable(next), "gradient entered {next:?}");
            let current_cost = field.distance_at_world_cell(cursor).unwrap();
            let next_cost = field.distance_at_world_cell(next).unwrap();
            assert!(
                next_cost < current_cost,
                "gradient did not descend at {cursor:?}"
            );
            cursor = next;
        }

        assert_eq!(
            cursor, goal,
            "path did not reach the destination through the gap"
        );
    }

    #[test]
    fn flow_field_marks_the_other_side_of_a_sealed_wall_unreachable() {
        let mut navigation = NavigationGrid::default();
        for y in -FLOW_FIELD_RADIUS..=FLOW_FIELD_RADIUS {
            navigation.set_blocked(0, y, true);
        }

        let field = FlowField::build(NavCell { x: 5, y: 0 }, &navigation);
        let isolated = NavCell { x: -5, y: 0 };
        assert_eq!(
            field.distance_at_world_cell(isolated),
            Some(u32::MAX),
            "a completely sealed wall must disconnect the source region"
        );
        let index = FlowField::index_in(field.origin, isolated).unwrap();
        assert_eq!(field.directions[index], Vec2::ZERO);
    }

    #[test]
    fn every_reachable_flow_gradient_descends_to_a_walkable_neighbor() {
        let mut navigation = NavigationGrid::default();
        for y in -12..=12 {
            if !(-2..=2).contains(&y) {
                navigation.set_blocked(0, y, true);
            }
        }
        for x in -12..=12 {
            if x != 5 {
                navigation.set_blocked(x, 8, true);
            }
        }

        let field = FlowField::build(NavCell { x: 12, y: 0 }, &navigation);
        for y in 1..(FLOW_FIELD_WIDTH as i32 - 1) {
            for x in 1..(FLOW_FIELD_WIDTH as i32 - 1) {
                let cell = NavCell {
                    x: field.origin.x + x,
                    y: field.origin.y + y,
                };
                let index = FlowField::index_in(field.origin, cell).unwrap();
                let current_cost = field.distances[index];
                let direction = field.directions[index];
                if current_cost == u32::MAX || current_cost == 0 || direction == Vec2::ZERO {
                    continue;
                }

                let dx = direction.x.round() as i32;
                let dy = direction.y.round() as i32;
                let next = NavCell {
                    x: cell.x + dx,
                    y: cell.y + dy,
                };
                assert!(
                    navigation.is_walkable(next),
                    "gradient from {cell:?} enters {next:?}"
                );
                let next_index = FlowField::index_in(field.origin, next).unwrap();
                assert!(
                    field.distances[next_index] < current_cost,
                    "gradient from {cell:?} does not reduce integration cost"
                );
                if dx != 0 && dy != 0 {
                    assert!(navigation.is_walkable(NavCell {
                        x: cell.x + dx,
                        y: cell.y
                    }));
                    assert!(navigation.is_walkable(NavCell {
                        x: cell.x,
                        y: cell.y + dy
                    }));
                }
            }
        }
    }

    #[test]
    fn sector_route_uses_the_only_walkable_portal_through_an_enclosed_wall() {
        let mut navigation = NavigationGrid::default();

        // Enclose the map region so the route cannot walk around the wall's
        // endpoints. The only crossing from sector 0 to sector 1 is y=5.
        for x in -8..=56 {
            navigation.set_blocked(x, -17, true);
            navigation.set_blocked(x, 17, true);
        }
        for y in -17..=17 {
            navigation.set_blocked(-8, y, true);
            navigation.set_blocked(56, y, true);
        }
        for y in -16..=16 {
            if y != 5 {
                navigation.set_blocked(32, y, true);
            }
        }

        let mut navigator = SectorNavigator::default();
        let start = navigator
            .node_for_cell(NavCell { x: 24, y: 3 }, &navigation)
            .unwrap();
        let goal = navigator
            .node_for_cell(NavCell { x: 40, y: 3 }, &navigation)
            .unwrap();
        let waypoint = navigator
            .route_waypoint(start, goal, NavCell { x: 40, y: 3 }, &navigation)
            .expect("the single portal should connect the sectors");
        let portal = NavCell::from_world(waypoint);

        assert_eq!(portal, NavCell { x: 32, y: 5 });
        assert!(navigation.is_walkable(portal));
    }

    #[test]
    fn zombie_crosses_the_only_opening_in_a_long_wall() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();

        let start = Vec2::new(-500.0, 0.0);
        crowd.positions[0] = start;
        crowd.previous_positions[0] = start;
        crowd.velocities[0] = Vec2::ZERO;
        for wall_y in -160..=160 {
            if !(-1..=1).contains(&wall_y) {
                crowd.set_navigation_cell_blocked(0, wall_y, true);
            }
        }
        crowd.rebuild_spatial_hash();

        for _ in 0..400 {
            crowd.update(0.05, Vec2::new(500.0, 0.0));
        }

        assert!(
            crowd.positions[0].x > 0.0,
            "zombie did not cross the only walkable opening: {:?}",
            crowd.positions[0]
        );
        let crossed_cell = NavCell::from_world(crowd.positions[0]);
        assert!(crowd.navigation.is_walkable(crossed_cell));
        assert!((-1..=1).contains(&crossed_cell.y));
    }

    #[test]
    fn distant_zombie_follows_hierarchical_route_toward_the_only_wall_opening() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();

        let start = Vec2::new(-6_000.0, 0.0);
        crowd.positions[0] = start;
        crowd.previous_positions[0] = start;
        crowd.velocities[0] = Vec2::ZERO;
        for wall_y in -160..=160 {
            if !(-1..=1).contains(&wall_y) {
                crowd.set_navigation_cell_blocked(0, wall_y, true);
            }
        }
        crowd.rebuild_spatial_hash();

        crowd.update(0.05, Vec2::new(6_000.0, 0.0));

        let diagnostics = crowd.diagnostics();
        assert!(diagnostics.source_sector_count > 0);
        assert_eq!(diagnostics.unresolved_source_zombies, 0);
        assert!(diagnostics.distinct_portal_count > 0);
        assert!(
            crowd.positions[0].x > start.x,
            "distant zombie did not advance toward the only opening: {:?}",
            crowd.positions[0]
        );
        assert!(
            crowd.positions[0].x < 0.0,
            "zombie crossed the wall outside the opening: {:?}",
            crowd.positions[0]
        );
    }

    #[test]
    fn crowd_update_uses_hierarchical_routes_and_portal_fields_for_distant_targets() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 256).unwrap();

        // The wall sits outside the main player field. One opening forces the
        // crowd to use sector connectivity and a local flow field toward a portal.
        for y in -32..=32 {
            if !(8..=12).contains(&y) {
                crowd.navigation_mut().set_blocked(8, y, true);
            }
        }

        crowd.update(0.05, Vec2::new(12_000.0, 0.0));

        let diagnostics = crowd.diagnostics();
        assert!(diagnostics.source_sector_count > 0);
        assert!(diagnostics.distinct_portal_count > 0);
        assert!(diagnostics.portal_cache_misses > 0);
        assert!(diagnostics.portal_flow_cache_entries > 0);
        assert_eq!(
            diagnostics.unresolved_source_zombies, 0,
            "all source sectors in this reachable layout should have a route"
        );
    }

    #[test]
    fn turret_query_kills_nearest_zombie_in_range_without_shifting_every_shot() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 3).unwrap();

        crowd.positions[0] = Vec2::new(80.0, 0.0);
        crowd.positions[1] = Vec2::new(150.0, 0.0);
        crowd.positions[2] = Vec2::new(500.0, 0.0);
        crowd.previous_positions.clone_from(&crowd.positions);
        crowd.rebuild_spatial_hash();

        assert_eq!(
            crowd.kill_nearest_zombie_in_range(Vec2::ZERO, 200.0),
            Some(Vec2::new(80.0, 0.0))
        );
        assert_eq!(crowd.len(), 2);
        assert_eq!(
            crowd.kill_nearest_zombie_in_range(Vec2::ZERO, 200.0),
            Some(Vec2::new(150.0, 0.0))
        );
        assert_eq!(crowd.len(), 1);
        assert_eq!(crowd.kill_nearest_zombie_in_range(Vec2::ZERO, 200.0), None);
        assert_eq!(crowd.len(), 1);
    }

    #[test]
    fn killing_last_zombie_defers_compaction_until_the_next_update() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();
        let target = crowd.positions[0];
        crowd.rebuild_spatial_hash();

        assert_eq!(
            crowd.kill_zombie_intersecting_segment(target, target, 1.0),
            Some(target)
        );

        // Turret projectile processing can safely continue: storage indices
        // and the spatial hash remain stable until the next update boundary.
        assert_eq!(crowd.len(), 0);
        assert_eq!(crowd.positions.len(), 1);
        assert_eq!(crowd.alive[0], 0);
        assert_eq!(
            crowd.kill_zombie_intersecting_segment(target, target, 1.0),
            None,
            "a projectile must not hit the already-dead zombie again"
        );

        crowd.update(0.05, Vec2::ZERO);

        assert!(crowd.positions.is_empty());
        assert!(crowd.alive.is_empty());
        assert!(crowd.spatial_buckets.values().all(Vec::is_empty));
    }

    #[test]
    fn projectile_segment_hits_a_zombie_between_its_endpoints() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();
        crowd.positions[0] = Vec2::new(50.0, 5.0);
        crowd.previous_positions[0] = crowd.positions[0];
        crowd.rebuild_spatial_hash();

        assert_eq!(
            crowd.kill_zombie_intersecting_segment(Vec2::ZERO, Vec2::new(100.0, 0.0), 10.0,),
            Some(Vec2::new(50.0, 5.0))
        );
        assert!(crowd.is_empty());
    }

    #[test]
    fn turret_damage_reduces_health_and_kills_only_after_three_hits_on_sixty_hp() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();
        crowd.health[0] = 60.0;
        let target = crowd.positions[0];
        crowd.rebuild_spatial_hash();

        assert_eq!(
            crowd.damage_zombie_intersecting_segment(target, target, 1.0, 20.0),
            Some(target)
        );
        assert_eq!(crowd.zombie_health(0), Some(40.0));
        crowd.damage_zombie_intersecting_segment(target, target, 1.0, 20.0);
        assert_eq!(crowd.zombie_health(0), Some(20.0));
        crowd.damage_zombie_intersecting_segment(target, target, 1.0, 20.0);
        assert!(crowd.is_empty());
    }

    #[test]
    fn projectile_segment_can_miss_a_zombie() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();
        crowd.positions[0] = Vec2::new(50.0, 30.0);
        crowd.previous_positions[0] = crowd.positions[0];
        crowd.rebuild_spatial_hash();

        assert_eq!(
            crowd.kill_zombie_intersecting_segment(Vec2::ZERO, Vec2::new(100.0, 0.0), 10.0,),
            None
        );
        assert_eq!(crowd.len(), 1);
    }

    #[test]
    fn nearest_zombie_turret_query_does_not_damage_the_target() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();
        let target = crowd.positions[0];

        assert_eq!(
            crowd.nearest_zombie_position_in_range(Vec2::ZERO, 512.0),
            Some(target)
        );
        assert_eq!(crowd.len(), 1);
    }

    #[test]
    fn diagnostics_report_workload_and_cache_state_after_update() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 128).unwrap();
        crowd.update(0.05, Vec2::ZERO);

        let diagnostics = crowd.diagnostics();
        assert_eq!(diagnostics.zombie_count, 128);
        assert!(diagnostics.horde_count > 0);
        assert!(diagnostics.spatial_bucket_count > 0);
        assert!(diagnostics.flow_field_ms >= 0.0);
        assert!(diagnostics.steering_ms >= 0.0);
        assert!(diagnostics.total_update_ms >= diagnostics.steering_ms);
    }

    #[test]
    fn navigation_line_of_sight_does_not_cross_a_wall() {
        let mut navigation = NavigationGrid::default();
        navigation.set_blocked(0, 0, true);

        assert!(!navigation.has_clear_line(NavCell { x: -1, y: 0 }, NavCell { x: 1, y: 0 },));
        assert!(navigation.has_clear_line(NavCell { x: -1, y: 1 }, NavCell { x: 1, y: 1 },));
    }

    #[test]
    fn wall_blocks_zombie_movement_and_occupied_cells_are_detected() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();

        let occupied = NavCell::from_world(crowd.positions[0]);
        assert!(crowd.is_navigation_cell_occupied(occupied.x, occupied.y));

        // A wall at (0, 0) blocks the shortest line to the target. The zombie
        // must follow the obstacle-aware field and never integrate into it.
        crowd.positions[0] = Vec2::new(-129.0, 64.0);
        crowd.previous_positions[0] = crowd.positions[0];
        crowd.velocities[0] = Vec2::new(ZOMBIE_SPEED, 0.0);
        crowd.rebuild_spatial_hash();
        assert!(crowd.set_navigation_cell_blocked(0, 2, true));

        crowd.update(0.05, Vec2::new(300.0, 64.0));

        assert_ne!(
            NavCell::from_world(crowd.positions[0]),
            NavCell { x: 0, y: 2 },
            "zombie movement must not enter a blocked wall cell"
        );
    }

    #[test]
    fn night_group_members_keep_their_independent_destination() {
        let mut crowd = ZombieCrowd::default();
        let destination = Vec2::new(900.0, -450.0);
        crowd
            .spawn_night_group(Vec2::ZERO, 20, destination)
            .unwrap();
        assert_eq!(crowd.custom_targets.len(), 20);
        assert!(crowd
            .custom_targets
            .iter()
            .all(|target| *target == Some(destination)));
    }

    #[test]
    fn alarm_splits_group_members_between_alarm_and_player_targets() {
        let alarm = Vec2::new(100.0, 0.0);
        let player_target = Vec2::new(-900.0, 0.0);
        let alarm_source = [(alarm, NAV_CELL_WORLD_SIZE * 64.0, 2)];

        let (inside, special) =
            ZombieCrowd::preferred_target(Vec2::ZERO, player_target, &alarm_source);
        assert_eq!(inside, alarm);
        assert!(special);

        let (outside, is_special) =
            ZombieCrowd::preferred_target(Vec2::new(3_000.0, 0.0), player_target, &alarm_source);
        assert_eq!(outside, player_target);
        assert!(!is_special);
    }

    #[test]
    fn mineradora_noise_attracts_zombies_inside_sixteen_blocks_only() {
        let mineradora = Vec2::ZERO;
        let player = Vec2::new(900.0, 0.0);
        let sources = [(mineradora, NAV_CELL_WORLD_SIZE * 16.0, 1)];

        let (inside, special) =
            ZombieCrowd::preferred_target(Vec2::new(500.0, 0.0), player, &sources);
        assert_eq!(inside, mineradora);
        assert!(special);

        let (outside, special) =
            ZombieCrowd::preferred_target(Vec2::new(600.0, 0.0), player, &sources);
        assert_eq!(outside, player);
        assert!(!special);
    }

    #[test]
    fn alarm_sound_has_priority_over_mineradora_noise() {
        let alarm = Vec2::ZERO;
        let mineradora = Vec2::new(100.0, 0.0);
        let player = Vec2::new(900.0, 0.0);
        let sources = [
            (alarm, NAV_CELL_WORLD_SIZE * 64.0, 2),
            (mineradora, NAV_CELL_WORLD_SIZE * 16.0, 1),
        ];
        let (target, special) =
            ZombieCrowd::preferred_target(Vec2::new(110.0, 0.0), player, &sources);
        assert_eq!(target, alarm);
        assert!(special);
    }

    #[test]
    fn each_block_face_accepts_at_most_two_attackers() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 3).unwrap();
        crowd.positions[0] = Vec2::new(-8.0, 10.0);
        crowd.positions[1] = Vec2::new(-8.0, 24.0);
        crowd.positions[2] = Vec2::new(-8.0, 18.0);
        crowd.rebuild_spatial_hash();
        assert_eq!(crowd.zombie_attackers_on_face(0, 0, 0), 2);
    }

    #[test]
    fn zombie_strength_controls_building_damage_with_two_attackers_per_face() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 3).unwrap();
        crowd.positions[0] = Vec2::new(-8.0, 10.0);
        crowd.positions[1] = Vec2::new(-8.0, 24.0);
        crowd.positions[2] = Vec2::new(-8.0, 18.0);
        crowd.strengths[0] = 10;
        crowd.strengths[1] = 20;
        crowd.strengths[2] = 50;
        crowd.rebuild_spatial_hash();

        assert_eq!(crowd.zombie_attack_damage_on_face(0, 0, 0), 30);
    }

    #[test]
    fn crowd_behavior_defaults_preserve_the_existing_movement_parameters() {
        let config = CrowdBehaviorConfig::default();
        assert_eq!(config.separation_mode, SeparationMode::Continuous);
        assert_eq!(config.separation_radius, SEPARATION_RADIUS);
        assert_eq!(config.separation_weight, SEPARATION_WEIGHT);
        assert_eq!(config.max_separation_neighbors, MAX_SEPARATION_NEIGHBORS);
        assert!(config.collision_enabled);
        assert_eq!(config.collision_diameter, COLLISION_DIAMETER);
        assert_eq!(config.max_collision_neighbors, MAX_COLLISION_NEIGHBORS);
        assert_eq!(config.max_collision_correction, MAX_COLLISION_CORRECTION);
    }

    #[test]
    fn aggregate_uic_generates_non_attractive_pressure_around_a_dense_cell() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 8).unwrap();
        for index in 0..crowd.positions.len() {
            crowd.positions[index] = if index < 6 {
                Vec2::new(100.0 + index as f32, 100.0)
            } else {
                Vec2::new(132.0 + index as f32, 100.0)
            };
        }
        crowd.rebuild_spatial_hash();
        crowd.set_behavior_config(CrowdBehaviorConfig {
            solver: CrowdSolver::AggregateUic,
            separation_mode: SeparationMode::Disabled,
            aggregate_alignment: 0.0,
            uic_max_density: 2.0,
            ..CrowdBehaviorConfig::default()
        });
        crowd.rebuild_aggregate_uic_grid();
        assert!(crowd
            .aggregate_uic_grid
            .values()
            .any(|cell| cell.pressure > 0.0));
        assert!(crowd
            .aggregate_uic_grid
            .values()
            .all(|cell| cell.pressure >= 0.0));
        assert!(crowd
            .aggregate_uic_grid
            .values()
            .all(|cell| cell.pressure_gradient.is_finite()));
        let dense_cell = crowd
            .aggregate_uic_grid
            .get(&NavCell { x: 3, y: 3 })
            .unwrap();
        assert!(dense_cell.pressure_gradient.x > 0.0);
        let corrected = ZombieCrowd::aggregate_uic_velocity_from(
            &crowd.aggregate_uic_grid,
            &crowd.positions,
            &crowd.spatial_buckets,
            0,
            crowd.positions[0],
            Vec2::X,
            crowd.behavior_config,
        );
        assert!(
            corrected.x < ZOMBIE_SPEED,
            "pressure should resist motion into the dense cell"
        );
    }

    #[test]
    fn behavior_metrics_cover_the_population_and_report_stationary_spawned_zombies() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 64).unwrap();

        let metrics = crowd.behavior_metrics(Vec2::ZERO);
        assert_eq!(metrics.zombie_count, 64);
        assert_eq!(metrics.sampled_zombies, 64);
        assert!(metrics.occupied_spatial_buckets > 0);
        assert!(metrics.max_zombies_in_bucket > 0);
        assert_eq!(metrics.average_speed, 0.0);
        assert_eq!(metrics.stopped_zombies_percent, 100.0);
        assert!(
            metrics.sampled_separation_candidates_examined_max_per_zombie
                <= 9 * MAX_NEIGHBOR_CANDIDATES_PER_BUCKET
        );
        assert!(
            metrics.sampled_collision_candidates_examined_max_per_zombie
                <= 9 * MAX_NEIGHBOR_CANDIDATES_PER_BUCKET
        );
        assert!(metrics.average_distance_to_target.is_finite());
        assert!(metrics
            .average_progress_toward_target_per_update
            .is_finite());
    }

    #[test]
    fn neighbor_queries_skip_retained_empty_spatial_buckets() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 2).unwrap();
        crowd.positions[0] = Vec2::new(1_000.0, 1_000.0);
        crowd.positions[1] = Vec2::new(1_030.0, 1_000.0);
        crowd.previous_positions.clone_from(&crowd.positions);
        crowd.rebuild_spatial_hash();
        // Move the second zombie into the first one's cell, leaving its former
        // neighboring bucket allocated but empty in the reusable hash.
        crowd.positions[1] = Vec2::new(1_000.0, 1_000.0);
        crowd.previous_positions.clone_from(&crowd.positions);
        crowd.rebuild_spatial_hash();

        // Neighbor queries must skip the retained empty bucket before sampling.
        crowd.update(0.05, Vec2::new(1_500.0, 1_000.0));
        assert_eq!(crowd.len(), 2);
    }

    #[test]
    fn behavior_config_sanitizes_benchmark_parameters() {
        let mut crowd = ZombieCrowd::default();
        let mut config = CrowdBehaviorConfig::default();
        config.separation_radius = f32::NAN;
        config.separation_weight = -10.0;
        config.max_separation_neighbors = 0;
        config.collision_diameter = f32::INFINITY;
        config.max_collision_neighbors = usize::MAX;
        config.max_collision_correction = -1.0;
        crowd.set_behavior_config(config);

        assert_eq!(crowd.behavior_config.separation_radius, SEPARATION_RADIUS);
        assert_eq!(crowd.behavior_config.separation_weight, 0.0);
        assert_eq!(crowd.behavior_config.max_separation_neighbors, 1);
        assert_eq!(crowd.behavior_config.collision_diameter, COLLISION_DIAMETER);
        assert_eq!(
            crowd.behavior_config.max_collision_neighbors,
            MAX_BEHAVIOR_NEIGHBORS
        );
        assert_eq!(crowd.behavior_config.max_collision_correction, 0.0);
    }

    #[test]
    fn cell_capacity_sanitization_preserves_exact_hard_limits() {
        let mut config = CrowdBehaviorConfig::default();
        config.cell_capacity_enabled = true;
        config.cell_capacity_soft_start = 5;
        config.cell_capacity_hard_limit = 5;
        let hard_five = config.sanitized();
        assert_eq!(hard_five.cell_capacity_soft_start, 5);
        assert_eq!(hard_five.cell_capacity_hard_limit, 5);

        config.cell_capacity_soft_start = 7;
        config.cell_capacity_hard_limit = 7;
        let hard_seven = config.sanitized();
        assert_eq!(hard_seven.cell_capacity_soft_start, 7);
        assert_eq!(hard_seven.cell_capacity_hard_limit, 7);

        config.cell_capacity_soft_start = 9;
        config.cell_capacity_hard_limit = 8;
        let normalized = config.sanitized();
        assert_eq!(normalized.cell_capacity_soft_start, 8);
        assert_eq!(normalized.cell_capacity_hard_limit, 8);
    }

    #[test]
    fn clear_keeps_the_crowd_ready_for_reuse() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_wave(Vec2::ZERO).unwrap();
        crowd.clear();

        assert!(crowd.is_empty());
        assert_eq!(crowd.horde_count(), 0);
    }
    #[test]
    fn collision_freeze_sleeps_a_zombie_blocked_by_a_wall_and_keeps_its_position() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();
        crowd.positions[0] = Vec2::new(-5.0, 0.0);
        crowd.previous_positions[0] = crowd.positions[0];
        crowd.navigation.set_blocked(0, 0, true);

        let mut config = CrowdBehaviorConfig::default();
        config.collision_freeze_enabled = true;
        config.collision_freeze_stuck_ticks = 2;
        crowd.set_behavior_config(config);

        for _ in 0..3 {
            crowd.update(0.05, Vec2::new(300.0, 0.0));
        }
        assert_eq!(crowd.collision_freeze_sleeping[0], 1);
        let frozen_position = crowd.positions[0];

        for _ in 0..10 {
            crowd.update(0.05, Vec2::new(300.0, 0.0));
        }
        assert_eq!(crowd.positions[0], frozen_position);
        assert_eq!(crowd.collision_freeze_sleeping_count, 1);
        assert_eq!(crowd.velocities[0], Vec2::ZERO);
    }

    #[test]
    fn collision_freeze_wakes_locally_when_an_obstacle_is_destroyed() {
        let mut crowd = ZombieCrowd::default();
        crowd.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();
        crowd.positions[0] = Vec2::new(-5.0, 0.0);
        crowd.previous_positions[0] = crowd.positions[0];
        crowd.navigation.set_blocked(0, 0, true);

        let mut config = CrowdBehaviorConfig::default();
        config.collision_freeze_enabled = true;
        config.collision_freeze_stuck_ticks = 2;
        crowd.set_behavior_config(config);
        for _ in 0..3 {
            crowd.update(0.05, Vec2::new(300.0, 0.0));
        }
        assert_eq!(crowd.collision_freeze_sleeping_count, 1);

        assert!(crowd.set_navigation_cell_blocked(0, 0, false));
        assert_eq!(crowd.collision_freeze_sleeping[0], 0);
        assert_eq!(crowd.collision_freeze_sleeping_count, 0);
        crowd.update(0.05, Vec2::new(300.0, 0.0));
        assert!(crowd.positions[0].x > -5.0);
    }
}
