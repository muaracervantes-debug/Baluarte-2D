//! Construction catalogue, placed structures and turret behavior.

use std::collections::HashMap;

use baluarte_2d::{Terrain, Tile, TileCoord};
use glam::Vec2;

use crate::{
    game::Camera,
    pause_menu::UiRect,
    resources::ResourceInventory,
    zombies::{ZombieCrowd, NAV_CELL_WORLD_SIZE},
};

/// A cell on the 32-unit construction grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GridCell {
    pub x: i32,
    pub y: i32,
}

impl GridCell {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    pub fn world_center(self) -> Vec2 {
        Vec2::new(
            (self.x as f32 + 0.5) * NAV_CELL_WORLD_SIZE,
            (self.y as f32 + 0.5) * NAV_CELL_WORLD_SIZE,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuildingKind {
    Wall,
    Turret,
    Alarm,
    Mineradora,
}

impl BuildingKind {
    pub const fn footprint_size(self) -> i32 {
        match self {
            Self::Wall | Self::Mineradora => 2,
            Self::Turret | Self::Alarm => 1,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Wall => "MURO",
            Self::Turret => "TORRETA",
            Self::Alarm => "ALARME",
            Self::Mineradora => "MINERADORA",
        }
    }

    /// Returns all navigation cells occupied by this structure.
    pub fn footprint_cells(self, anchor: GridCell) -> Vec<GridCell> {
        let size = self.footprint_size();
        let mut cells = Vec::with_capacity((size * size) as usize);
        for y in 0..size {
            for x in 0..size {
                cells.push(GridCell::new(anchor.x + x, anchor.y + y));
            }
        }
        cells
    }

    pub fn world_center(self, anchor: GridCell) -> Vec2 {
        let offset = self.footprint_size() as f32 * 0.5;
        Vec2::new(
            (anchor.x as f32 + offset) * NAV_CELL_WORLD_SIZE,
            (anchor.y as f32 + offset) * NAV_CELL_WORLD_SIZE,
        )
    }

    pub fn world_size(self) -> f32 {
        self.footprint_size() as f32 * NAV_CELL_WORLD_SIZE
    }

    pub const fn max_health(self) -> u16 {
        match self {
            Self::Wall => 1000,
            Self::Turret => 500,
            Self::Alarm => 10,
            Self::Mineradora => 100,
        }
    }

    /// Resource recipe required to construct one instance of this structure.
    pub const fn crafting_cost(self) -> ResourceInventory {
        match self {
            Self::Wall => ResourceInventory {
                stone: 8,
                ..ResourceInventory::EMPTY
            },
            Self::Turret => ResourceInventory {
                iron: 10,
                stone: 5,
                ..ResourceInventory::EMPTY
            },
            Self::Mineradora => ResourceInventory {
                iron: 30,
                stone: 15,
                coal: 10,
                ..ResourceInventory::EMPTY
            },
            Self::Alarm => ResourceInventory {
                iron: 10,
                ..ResourceInventory::EMPTY
            },
        }
    }
}

pub const TURRET_RANGE_BLOCKS: f32 = 16.0;
pub const TURRET_FIRE_INTERVAL_SECONDS: f32 = 0.5;
pub const TURRET_PROJECTILE_SPEED: f32 = 720.0;
pub const TURRET_PROJECTILE_HIT_RADIUS: f32 = 10.0;
pub const TURRET_PROJECTILE_DAMAGE: f32 = 20.0;
pub const TURRET_PROJECTILE_SIZE: f32 = 7.0;
const TURRET_PROJECTILE_MAX_AGE_SECONDS: f32 = 0.85;
const TURRET_AIM_SPREAD_RADIANS: f32 = 0.045;
pub const MINERADORA_SOUND_RADIUS_BLOCKS: f32 = 16.0;
const MINERADORA_PRODUCTION_INTERVAL_SECONDS: f32 = 1.0;

#[derive(Debug, Clone, Copy)]
pub struct PlacedStructure {
    pub kind: BuildingKind,
    pub health: u16,
    fire_cooldown: f32,
    shot_sequence: u32,
    attack_cooldown: f32,
    mining_timer: f32,
}

fn turret_spread_angle(anchor: GridCell, shot_sequence: u32) -> f32 {
    // Stable integer mixing gives each shot a repeatable but varied small angle
    // without adding an RNG dependency or touching global simulation state.
    let mut value = (anchor.x as u32).wrapping_mul(0x9E37_79B9)
        ^ (anchor.y as u32).wrapping_mul(0x85EB_CA6B)
        ^ shot_sequence.wrapping_mul(0xC2B2_AE35);
    value ^= value >> 16;
    value = value.wrapping_mul(0x7FEB_352D);
    value ^= value >> 15;
    value = value.wrapping_mul(0x846C_A68B);
    value ^= value >> 16;
    let unit = value as f32 / u32::MAX as f32;
    (unit * 2.0 - 1.0) * TURRET_AIM_SPREAD_RADIANS
}

impl PlacedStructure {
    fn new(kind: BuildingKind) -> Self {
        Self {
            kind,
            health: kind.max_health(),
            fire_cooldown: 0.0,
            shot_sequence: 0,
            attack_cooldown: 0.0,
            mining_timer: 0.0,
        }
    }
}

/// A visible turret bullet. Position is world-space; velocity is units per second.
#[derive(Debug, Clone, Copy)]
pub struct TurretProjectile {
    pub position: Vec2,
    velocity: Vec2,
    lifetime_remaining: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildMenuAction {
    None,
    WallSelected,
    TurretSelected,
    AlarmSelected,
    MineradoraSelected,
    MenuClosed,
    PlaceStructure(BuildingKind, GridCell),
    RemoveStructure(BuildingKind, GridCell),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BuildMenuLayout {
    pub panel: UiRect,
    pub wall_button: UiRect,
    pub turret_button: UiRect,
    pub alarm_button: UiRect,
    pub mineradora_button: UiRect,
    pub scale: f32,
}

impl BuildMenuLayout {
    pub fn new(viewport: Vec2) -> Self {
        let viewport = viewport.max(Vec2::splat(1.0));
        let scale = (viewport.x / 1280.0)
            .min(viewport.y / 720.0)
            .clamp(0.65, 1.25);

        Self {
            panel: UiRect {
                left: 16.0 * scale,
                top: 128.0 * scale,
                width: 304.0 * scale,
                height: 188.0 * scale,
            },
            wall_button: UiRect {
                left: 28.0 * scale,
                top: 180.0 * scale,
                width: 64.0 * scale,
                height: 64.0 * scale,
            },
            turret_button: UiRect {
                left: 100.0 * scale,
                top: 180.0 * scale,
                width: 64.0 * scale,
                height: 64.0 * scale,
            },
            alarm_button: UiRect {
                left: 172.0 * scale,
                top: 180.0 * scale,
                width: 64.0 * scale,
                height: 64.0 * scale,
            },
            mineradora_button: UiRect {
                left: 244.0 * scale,
                top: 180.0 * scale,
                width: 64.0 * scale,
                height: 64.0 * scale,
            },
            scale,
        }
    }
}

/// Keeps structure data separate from navigation storage. The occupancy map
/// provides O(1) lookup for overlap checks and left-click removal.
#[derive(Debug, Default)]
pub struct BuildMenu {
    open: bool,
    selected: Option<BuildingKind>,
    cursor_position: Vec2,
    structures: HashMap<GridCell, PlacedStructure>,
    /// Turrets mounted on top of wall cells; they do not reserve or unblock navigation cells.
    mounted_turrets: HashMap<GridCell, PlacedStructure>,
    occupied_cells: HashMap<GridCell, GridCell>,
    projectiles: Vec<TurretProjectile>,
}

impl BuildMenu {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn selected(&self) -> Option<BuildingKind> {
        self.selected
    }

    pub fn is_placing_structure(&self) -> bool {
        self.selected.is_some()
    }

    pub fn cursor_position(&self) -> Vec2 {
        self.cursor_position
    }

    pub fn structures(&self) -> impl Iterator<Item = (GridCell, PlacedStructure)> + '_ {
        self.structures
            .iter()
            .chain(self.mounted_turrets.iter())
            .map(|(&cell, &structure)| (cell, structure))
    }

    pub fn projectiles(&self) -> &[TurretProjectile] {
        &self.projectiles
    }

    pub fn set_cursor_position(&mut self, position: Vec2) {
        self.cursor_position = position;
    }

    /// E opens/closes the catalogue and clears the previous selection.
    pub fn toggle(&mut self) -> bool {
        if self.open {
            self.open = false;
        } else {
            self.open = true;
            self.selected = None;
        }
        self.open
    }

    pub fn cancel(&mut self) -> bool {
        let was_active = self.open || self.selected.is_some();
        self.open = false;
        self.selected = None;
        was_active
    }

    /// Left-click selects an item while the catalogue is open. In the world,
    /// left-click removes the complete structure under the cursor.
    pub fn left_click(&mut self, viewport: Vec2, camera: &Camera) -> BuildMenuAction {
        if self.open {
            let layout = BuildMenuLayout::new(viewport);
            let selected = if layout.wall_button.contains(self.cursor_position) {
                Some(BuildingKind::Wall)
            } else if layout.turret_button.contains(self.cursor_position) {
                Some(BuildingKind::Turret)
            } else if layout.alarm_button.contains(self.cursor_position) {
                Some(BuildingKind::Alarm)
            } else if layout.mineradora_button.contains(self.cursor_position) {
                Some(BuildingKind::Mineradora)
            } else {
                None
            };

            self.open = false;
            self.selected = selected;
            return match selected {
                Some(BuildingKind::Wall) => BuildMenuAction::WallSelected,
                Some(BuildingKind::Turret) => BuildMenuAction::TurretSelected,
                Some(BuildingKind::Alarm) => BuildMenuAction::AlarmSelected,
                Some(BuildingKind::Mineradora) => BuildMenuAction::MineradoraSelected,
                None => BuildMenuAction::MenuClosed,
            };
        }

        let cell = self.cell_under_cursor(viewport, camera);

        // A turret mounted on a wall is a separate layer. Remove it first so a
        // click on the same tile does not accidentally dismantle the wall below.
        if self.mounted_turrets.remove(&cell).is_some() {
            return BuildMenuAction::RemoveStructure(BuildingKind::Turret, cell);
        }

        let Some(anchor) = self.occupied_cells.get(&cell).copied() else {
            return BuildMenuAction::None;
        };
        let Some(structure) = self.structures.remove(&anchor) else {
            return BuildMenuAction::None;
        };

        for occupied in structure.kind.footprint_cells(anchor) {
            self.occupied_cells.remove(&occupied);
            self.mounted_turrets.remove(&occupied);
        }
        BuildMenuAction::RemoveStructure(structure.kind, anchor)
    }

    /// Right-click places the currently selected item. Selection remains active
    /// so consecutive right-clicks can construct a row or group of structures.
    pub fn right_click(&self, viewport: Vec2, camera: &Camera) -> BuildMenuAction {
        self.selected
            .map(|kind| {
                BuildMenuAction::PlaceStructure(kind, self.cell_under_cursor(viewport, camera))
            })
            .unwrap_or(BuildMenuAction::None)
    }

    pub fn can_place(&self, kind: BuildingKind, anchor: GridCell) -> bool {
        if kind == BuildingKind::Turret {
            if self.mounted_turrets.contains_key(&anchor) {
                return false;
            }
            return match self.occupied_cells.get(&anchor) {
                // A turret may be mounted on any one of the four cells of a wall.
                Some(wall_anchor) => self
                    .structures
                    .get(wall_anchor)
                    .is_some_and(|structure| structure.kind == BuildingKind::Wall),
                None => true,
            };
        }

        kind.footprint_cells(anchor)
            .iter()
            .all(|cell| !self.occupied_cells.contains_key(cell))
    }

    /// True when the cell has a wall beneath a mounted turret.
    pub fn is_turret_mounted(&self, cell: GridCell) -> bool {
        self.mounted_turrets.contains_key(&cell)
    }

    pub fn is_cell_occupied(&self, cell: GridCell) -> bool {
        self.occupied_cells.contains_key(&cell)
    }

    /// Inserts a structure and reserves every cell in its footprint. A turret
    /// placed on a wall is stored as an overlay and leaves wall navigation intact.
    pub fn add_structure(&mut self, kind: BuildingKind, anchor: GridCell) -> bool {
        if !self.can_place(kind, anchor) {
            return false;
        }

        if kind == BuildingKind::Turret && self.occupied_cells.contains_key(&anchor) {
            self.mounted_turrets
                .insert(anchor, PlacedStructure::new(kind));
            return true;
        }

        for cell in kind.footprint_cells(anchor) {
            self.occupied_cells.insert(cell, anchor);
        }
        self.structures.insert(anchor, PlacedStructure::new(kind));
        true
    }

    pub fn preview(&self, viewport: Vec2, camera: &Camera) -> Option<(BuildingKind, GridCell)> {
        self.selected
            .map(|kind| (kind, self.cell_under_cursor(viewport, camera)))
    }

    /// Returns (position, attraction radius in world units, priority).
    /// Alarms have priority 2 and a 64-block radius; mineradoras have
    /// priority 1 and attract zombies within their 16-block noise radius.
    /// Walls and turrets remain local attack targets with zero sound radius.
    pub fn zombie_attraction_targets(&self) -> Vec<(Vec2, f32, u8)> {
        self.structures
            .iter()
            .chain(self.mounted_turrets.iter())
            .map(|(&anchor, structure)| {
                let (radius, priority) = match structure.kind {
                    BuildingKind::Alarm => (NAV_CELL_WORLD_SIZE * 64.0, 2),
                    BuildingKind::Mineradora => {
                        (NAV_CELL_WORLD_SIZE * MINERADORA_SOUND_RADIUS_BLOCKS, 1)
                    }
                    BuildingKind::Wall | BuildingKind::Turret => (0.0, 0),
                };
                (structure.kind.world_center(anchor), radius, priority)
            })
            .collect()
    }

    /// Each mineradora produces once per second from resource deposits under
    /// its 2x2 footprint: exposed stone, coal and iron. Grass is not a resource
    /// node and does not produce materials.
    pub fn update_mineradoras(
        &mut self,
        delta_seconds: f32,
        terrain: &Terrain,
    ) -> ResourceInventory {
        let mut produced = ResourceInventory::default();
        for (&anchor, structure) in &mut self.structures {
            if structure.kind != BuildingKind::Mineradora {
                continue;
            }

            structure.mining_timer += delta_seconds.max(0.0);
            while structure.mining_timer >= MINERADORA_PRODUCTION_INTERVAL_SECONDS {
                structure.mining_timer -= MINERADORA_PRODUCTION_INTERVAL_SECONDS;
                for y in 0..BuildingKind::Mineradora.footprint_size() {
                    for x in 0..BuildingKind::Mineradora.footprint_size() {
                        let tile = terrain.get_tile(TileCoord::new(anchor.x + x, anchor.y + y));
                        match tile {
                            Tile::Stone => produced.stone = produced.stone.saturating_add(1),
                            Tile::Coal => produced.coal = produced.coal.saturating_add(1),
                            Tile::Iron => produced.iron = produced.iron.saturating_add(1),
                            Tile::Grass | Tile::Water | Tile::Empty => {}
                        }
                    }
                }
            }
        }
        produced
    }

    /// Each zombie contributes its rolled strength once per second while attacking
    /// an exposed block face. Each individual face is limited to two attackers.
    pub fn update_zombie_attacks(
        &mut self,
        delta_seconds: f32,
        zombies: &ZombieCrowd,
    ) -> Vec<(BuildingKind, GridCell)> {
        let mut destroyed = Vec::new();
        for (&anchor, structure) in &mut self.structures {
            structure.attack_cooldown =
                (structure.attack_cooldown - delta_seconds.max(0.0)).max(0.0);
            if structure.attack_cooldown > 0.0 {
                continue;
            }

            let mut damage = 0u16;
            for cell in structure.kind.footprint_cells(anchor) {
                for face in 0..4 {
                    damage = damage
                        .saturating_add(zombies.zombie_attack_damage_on_face(cell.x, cell.y, face));
                }
            }
            if damage > 0 {
                structure.health = structure.health.saturating_sub(damage);
                structure.attack_cooldown = 1.0;
            }
            if structure.health == 0 {
                destroyed.push((structure.kind, anchor));
            }
        }

        for &(kind, anchor) in &destroyed {
            self.structures.remove(&anchor);
            for cell in kind.footprint_cells(anchor) {
                self.occupied_cells.remove(&cell);
                // Mounted turrets are attached to the wall and are destroyed with it.
                self.mounted_turrets.remove(&cell);
            }
        }
        destroyed
    }

    /// Turrets acquire the nearest zombie within range, fire a slightly
    /// inaccurate projectile, and damage a zombie only when the projectile
    /// physically intersects it. The swept-segment test prevents tunnelling.
    pub fn update_turrets(&mut self, delta_seconds: f32, zombies: &mut ZombieCrowd) {
        let delta = delta_seconds.max(0.0);
        let range = TURRET_RANGE_BLOCKS * NAV_CELL_WORLD_SIZE;
        let mut spawned = Vec::new();

        for (&anchor, structure) in self
            .structures
            .iter_mut()
            .chain(self.mounted_turrets.iter_mut())
        {
            if structure.kind != BuildingKind::Turret {
                continue;
            }

            structure.fire_cooldown = (structure.fire_cooldown - delta).max(0.0);
            if structure.fire_cooldown > 0.0 {
                continue;
            }

            let center = BuildingKind::Turret.world_center(anchor);
            if let Some(target) = zombies.nearest_zombie_position_in_range(center, range) {
                let base_direction = (target - center).normalize_or_zero();
                if base_direction != Vec2::ZERO {
                    let spread = turret_spread_angle(anchor, structure.shot_sequence);
                    structure.shot_sequence = structure.shot_sequence.wrapping_add(1);
                    let (sin, cos) = spread.sin_cos();
                    let direction = Vec2::new(
                        base_direction.x * cos - base_direction.y * sin,
                        base_direction.x * sin + base_direction.y * cos,
                    );
                    spawned.push(TurretProjectile {
                        position: center + direction * 12.0,
                        velocity: direction * TURRET_PROJECTILE_SPEED,
                        lifetime_remaining: TURRET_PROJECTILE_MAX_AGE_SECONDS,
                    });
                }
            }
            // Idle turrets also scan at this cadence instead of searching every tick.
            structure.fire_cooldown = TURRET_FIRE_INTERVAL_SECONDS;
        }

        self.projectiles.extend(spawned);

        // Compact projectiles in-place. A hit consumes the bullet; a miss keeps
        // travelling until its short lifetime expires.
        let mut write = 0usize;
        for read in 0..self.projectiles.len() {
            let mut projectile = self.projectiles[read];
            let next_position = projectile.position + projectile.velocity * delta;
            let hit = zombies.damage_zombie_intersecting_segment(
                projectile.position,
                next_position,
                TURRET_PROJECTILE_HIT_RADIUS,
                TURRET_PROJECTILE_DAMAGE,
            );
            if hit.is_some() {
                continue;
            }

            projectile.position = next_position;
            projectile.lifetime_remaining -= delta;
            if projectile.lifetime_remaining > 0.0 {
                self.projectiles[write] = projectile;
                write += 1;
            }
        }
        self.projectiles.truncate(write);
    }

    pub fn cell_under_cursor(&self, viewport: Vec2, camera: &Camera) -> GridCell {
        let viewport = viewport.max(Vec2::ONE);
        let offset = self.cursor_position - viewport * 0.5;
        // Screen Y grows downwards while world Y grows upwards.
        let world = camera.position() + Vec2::new(offset.x, -offset.y) / camera.zoom().max(0.001);
        GridCell {
            x: (world.x / NAV_CELL_WORLD_SIZE).floor() as i32,
            y: (world.y / NAV_CELL_WORLD_SIZE).floor() as i32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wall_uses_a_two_by_two_footprint_and_turret_uses_one_cell() {
        let anchor = GridCell::new(-2, 3);
        assert_eq!(BuildingKind::Wall.footprint_cells(anchor).len(), 4);
        assert_eq!(BuildingKind::Wall.world_size(), 64.0);
        assert_eq!(BuildingKind::Turret.footprint_cells(anchor).len(), 1);
        assert_eq!(BuildingKind::Turret.world_size(), 32.0);
    }

    #[test]
    fn selecting_wall_and_turret_uses_separate_square_slots() {
        let viewport = Vec2::new(1280.0, 720.0);
        let layout = BuildMenuLayout::new(viewport);
        let camera = Camera::default();
        let mut menu = BuildMenu::default();
        menu.toggle();

        menu.set_cursor_position(Vec2::new(
            layout.wall_button.center_x(),
            layout.wall_button.top + layout.wall_button.height * 0.5,
        ));
        assert_eq!(
            menu.left_click(viewport, &camera),
            BuildMenuAction::WallSelected
        );
        assert_eq!(menu.selected(), Some(BuildingKind::Wall));

        menu.toggle();
        menu.set_cursor_position(Vec2::new(
            layout.turret_button.center_x(),
            layout.turret_button.top + layout.turret_button.height * 0.5,
        ));
        assert_eq!(
            menu.left_click(viewport, &camera),
            BuildMenuAction::TurretSelected
        );
        assert_eq!(menu.selected(), Some(BuildingKind::Turret));

        menu.toggle();
        menu.set_cursor_position(Vec2::new(
            layout.alarm_button.center_x(),
            layout.alarm_button.top + layout.alarm_button.height * 0.5,
        ));
        assert_eq!(
            menu.left_click(viewport, &camera),
            BuildMenuAction::AlarmSelected
        );
        assert_eq!(menu.selected(), Some(BuildingKind::Alarm));

        menu.toggle();
        menu.set_cursor_position(Vec2::new(
            layout.mineradora_button.center_x(),
            layout.mineradora_button.top + layout.mineradora_button.height * 0.5,
        ));
        assert_eq!(
            menu.left_click(viewport, &camera),
            BuildMenuAction::MineradoraSelected
        );
        assert_eq!(menu.selected(), Some(BuildingKind::Mineradora));
    }

    #[test]
    fn mineradora_uses_a_two_by_two_footprint() {
        let anchor = GridCell::new(4, -3);
        assert_eq!(BuildingKind::Mineradora.footprint_cells(anchor).len(), 4);
        assert_eq!(BuildingKind::Mineradora.world_size(), 64.0);
        assert_eq!(BuildingKind::Mineradora.max_health(), 100);
    }

    #[test]
    fn mineradora_produces_output_for_each_underlying_tile_once_per_second() {
        let mut menu = BuildMenu::default();
        let mut terrain = Terrain::with_seed(0);
        let anchor = GridCell::new(0, 0);
        terrain.set_tile(TileCoord::new(0, 0), Tile::Coal);
        terrain.set_tile(TileCoord::new(1, 0), Tile::Iron);
        terrain.set_tile(TileCoord::new(0, 1), Tile::Stone);
        terrain.set_tile(TileCoord::new(1, 1), Tile::Coal);
        assert!(menu.add_structure(BuildingKind::Mineradora, anchor));

        assert_eq!(
            menu.update_mineradoras(0.5, &terrain),
            ResourceInventory::default()
        );
        let produced = menu.update_mineradoras(0.5, &terrain);
        assert_eq!(produced.coal, 2);
        assert_eq!(produced.iron, 1);
        assert_eq!(produced.stone, 1);
        assert_eq!(produced.wood, 0);
        assert_eq!(menu.update_mineradoras(1.0, &terrain), produced);
    }

    #[test]
    fn mineradora_does_not_produce_from_grass() {
        let mut menu = BuildMenu::default();
        let mut terrain = Terrain::with_seed(0);
        terrain.set_tile(TileCoord::new(0, 0), Tile::Grass);
        terrain.set_tile(TileCoord::new(1, 0), Tile::Grass);
        terrain.set_tile(TileCoord::new(0, 1), Tile::Grass);
        terrain.set_tile(TileCoord::new(1, 1), Tile::Grass);
        assert!(menu.add_structure(BuildingKind::Mineradora, GridCell::new(0, 0)));

        assert_eq!(
            menu.update_mineradoras(1.0, &terrain),
            ResourceInventory::EMPTY
        );
    }

    #[test]
    fn mineradora_noise_has_a_sixteen_block_radius() {
        let mut menu = BuildMenu::default();
        let anchor = GridCell::new(0, 0);
        assert!(menu.add_structure(BuildingKind::Mineradora, anchor));
        let targets = menu.zombie_attraction_targets();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].0, BuildingKind::Mineradora.world_center(anchor));
        assert_eq!(targets[0].1, 16.0 * NAV_CELL_WORLD_SIZE);
        assert_eq!(targets[0].2, 1);
    }

    #[test]
    fn building_recipes_match_the_requested_costs() {
        assert_eq!(
            BuildingKind::Wall.crafting_cost(),
            ResourceInventory {
                stone: 8,
                ..ResourceInventory::EMPTY
            }
        );
        assert_eq!(
            BuildingKind::Turret.crafting_cost(),
            ResourceInventory {
                iron: 10,
                stone: 5,
                ..ResourceInventory::EMPTY
            }
        );
        assert_eq!(
            BuildingKind::Mineradora.crafting_cost(),
            ResourceInventory {
                iron: 30,
                stone: 15,
                coal: 10,
                ..ResourceInventory::EMPTY
            }
        );
        assert_eq!(
            BuildingKind::Alarm.crafting_cost(),
            ResourceInventory {
                iron: 10,
                ..ResourceInventory::EMPTY
            }
        );
    }

    #[test]
    fn structure_health_values_match_their_types() {
        assert_eq!(BuildingKind::Wall.max_health(), 1000);
        assert_eq!(BuildingKind::Turret.max_health(), 500);
        assert_eq!(BuildingKind::Alarm.max_health(), 10);
    }
    #[test]
    fn turret_can_be_mounted_on_any_wall_cell_without_changing_wall_occupancy() {
        let mut menu = BuildMenu::default();
        let wall = GridCell::new(4, 7);
        assert!(menu.add_structure(BuildingKind::Wall, wall));

        let mount = GridCell::new(5, 8);
        assert!(menu.can_place(BuildingKind::Turret, mount));
        assert!(menu.add_structure(BuildingKind::Turret, mount));
        assert!(menu.is_cell_occupied(mount));
        assert!(menu.is_turret_mounted(mount));
        assert_eq!(menu.structures().count(), 2);
        assert!(!menu.can_place(BuildingKind::Turret, mount));
        assert!(!menu.can_place(BuildingKind::Wall, GridCell::new(5, 7)));
    }

    #[test]
    fn removing_mounted_turret_keeps_wall_and_wall_removal_cleans_overlays() {
        let viewport = Vec2::new(1280.0, 720.0);
        let camera = Camera::default();
        let mut menu = BuildMenu::default();
        let wall = GridCell::new(0, 0);
        let mount = GridCell::new(1, 1);
        assert!(menu.add_structure(BuildingKind::Wall, wall));
        assert!(menu.add_structure(BuildingKind::Turret, mount));

        // Use a world-to-screen cursor at the mounted tile center.
        let world = mount.world_center();
        menu.set_cursor_position(viewport * 0.5 + Vec2::new(world.x, -world.y));
        assert_eq!(
            menu.left_click(viewport, &camera),
            BuildMenuAction::RemoveStructure(BuildingKind::Turret, mount)
        );
        assert!(menu.is_cell_occupied(mount));
        assert_eq!(menu.structures().count(), 1);

        // Removing the wall footprint also clears any remaining mounted turrets.
        assert!(menu.add_structure(BuildingKind::Turret, mount));
        let world = wall.world_center();
        menu.set_cursor_position(viewport * 0.5 + Vec2::new(world.x, -world.y));
        assert_eq!(
            menu.left_click(viewport, &camera),
            BuildMenuAction::RemoveStructure(BuildingKind::Wall, wall)
        );
        assert_eq!(menu.structures().count(), 0);
        assert!(!menu.is_cell_occupied(mount));
    }

    #[test]
    fn alarm_is_one_cell_and_has_ten_health() {
        assert_eq!(BuildingKind::Alarm.footprint_size(), 1);
        assert_eq!(BuildingKind::Alarm.max_health(), 10);
    }
    #[test]
    fn right_click_places_and_left_click_removes_a_structure() {
        let viewport = Vec2::new(1280.0, 720.0);
        let camera = Camera::default();
        let layout = BuildMenuLayout::new(viewport);
        let mut menu = BuildMenu::default();

        menu.toggle();
        menu.set_cursor_position(Vec2::new(
            layout.wall_button.center_x(),
            layout.wall_button.top + layout.wall_button.height * 0.5,
        ));
        menu.left_click(viewport, &camera);
        menu.set_cursor_position(Vec2::new(640.0, 360.0));

        assert_eq!(
            menu.right_click(viewport, &camera),
            BuildMenuAction::PlaceStructure(BuildingKind::Wall, GridCell::new(0, 0))
        );
        assert!(menu.add_structure(BuildingKind::Wall, GridCell::new(0, 0)));
        assert!(!menu.can_place(BuildingKind::Turret, GridCell::new(1, 1)));

        assert_eq!(
            menu.left_click(viewport, &camera),
            BuildMenuAction::RemoveStructure(BuildingKind::Wall, GridCell::new(0, 0))
        );
        assert!(menu.can_place(BuildingKind::Turret, GridCell::new(1, 1)));
    }

    #[test]
    fn turret_fires_a_projectile_instead_of_killing_instantly() {
        let mut menu = BuildMenu::default();
        let mut zombies = ZombieCrowd::default();
        zombies.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();
        assert!(menu.add_structure(BuildingKind::Turret, GridCell::new(0, 0)));

        menu.update_turrets(0.05, &mut zombies);

        assert_eq!(
            zombies.len(),
            1,
            "the target must survive until the bullet reaches it"
        );
        assert_eq!(menu.projectiles().len(), 1);
    }

    #[test]
    fn turret_projectile_deals_twenty_damage_per_hit() {
        let mut menu = BuildMenu::default();
        let mut zombies = ZombieCrowd::default();
        zombies.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();
        let initial_health = zombies.zombie_health(0).unwrap();
        assert!(menu.add_structure(BuildingKind::Turret, GridCell::new(0, 0)));

        for _ in 0..9 {
            menu.update_turrets(0.05, &mut zombies);
            if zombies.zombie_health(0) != Some(initial_health) {
                break;
            }
        }

        let expected_health = (initial_health - TURRET_PROJECTILE_DAMAGE).max(0.0);
        if expected_health == 0.0 {
            assert!(
                zombies.is_empty(),
                "20 damage should kill a zombie with 20 health"
            );
        } else {
            assert_eq!(zombies.zombie_health(0), Some(expected_health));
        }
    }

    #[test]
    fn turret_projectile_advances_between_simulation_steps() {
        let mut menu = BuildMenu::default();
        let mut zombies = ZombieCrowd::default();
        zombies.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();
        assert!(menu.add_structure(BuildingKind::Turret, GridCell::new(0, 0)));

        menu.update_turrets(0.05, &mut zombies);
        let first_position = menu.projectiles()[0].position;
        menu.update_turrets(0.05, &mut zombies);

        assert_eq!(zombies.len(), 1);
        assert!(
            menu.projectiles()[0]
                .position
                .distance_squared(first_position)
                > 0.0
        );
    }

    #[test]
    fn turret_spread_is_small_and_varies_between_shots() {
        let first = turret_spread_angle(GridCell::new(2, -3), 0);
        let second = turret_spread_angle(GridCell::new(2, -3), 1);
        assert!(first.abs() <= TURRET_AIM_SPREAD_RADIANS);
        assert!(second.abs() <= TURRET_AIM_SPREAD_RADIANS);
        assert_ne!(first, second);
    }

    #[test]
    fn turret_does_not_kill_zombies_outside_its_range() {
        let mut menu = BuildMenu::default();
        let mut zombies = ZombieCrowd::default();
        zombies.spawn_debug_zombies(Vec2::ZERO, 1).unwrap();
        assert!(menu.add_structure(BuildingKind::Turret, GridCell::new(100, 100)));

        menu.update_turrets(0.05, &mut zombies);

        assert_eq!(zombies.len(), 1);
    }

    #[test]
    fn turret_range_is_sixteen_construction_blocks() {
        assert_eq!(TURRET_RANGE_BLOCKS * NAV_CELL_WORLD_SIZE, 512.0);
    }
}
