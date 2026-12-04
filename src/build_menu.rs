//! Build-menu state and the first placeable structure.

use std::collections::HashSet;

use glam::Vec2;

use crate::{game::Camera, pause_menu::UiRect, zombies::NAV_CELL_WORLD_SIZE};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WallCell {
    pub x: i32,
    pub y: i32,
}

impl WallCell {
    pub fn world_center(self) -> Vec2 {
        Vec2::new(
            (self.x as f32 + 0.5) * NAV_CELL_WORLD_SIZE,
            (self.y as f32 + 0.5) * NAV_CELL_WORLD_SIZE,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildMenuAction {
    None,
    WallSelected,
    MenuClosed,
    PlaceWall(WallCell),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BuildMenuLayout {
    pub panel: UiRect,
    pub wall_button: UiRect,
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
                width: 176.0 * scale,
                height: 154.0 * scale,
            },
            wall_button: UiRect {
                left: 28.0 * scale,
                top: 170.0 * scale,
                width: 152.0 * scale,
                height: 82.0 * scale,
            },
            scale,
        }
    }
}

/// Owns placed wall cells and the small construction-menu interaction state.
///
/// Walls use the same 128-world-unit cell size as zombie navigation. This keeps
/// the visual footprint and walkability grid aligned, so a wall cannot leave a
/// smaller passable navigation gap beneath it.
#[derive(Debug, Default)]
pub struct BuildMenu {
    open: bool,
    placing_wall: bool,
    cursor_position: Vec2,
    walls: Vec<WallCell>,
    wall_lookup: HashSet<WallCell>,
}

impl BuildMenu {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn is_placing_wall(&self) -> bool {
        self.placing_wall
    }

    pub fn cursor_position(&self) -> Vec2 {
        self.cursor_position
    }

    pub fn walls(&self) -> &[WallCell] {
        &self.walls
    }

    pub fn set_cursor_position(&mut self, position: Vec2) {
        self.cursor_position = position;
    }

    /// E opens/closes the catalogue. Opening it exits the current placement
    /// mode, making the next selection explicit.
    pub fn toggle(&mut self) -> bool {
        if self.open {
            self.open = false;
        } else {
            self.open = true;
            self.placing_wall = false;
        }
        self.open
    }

    pub fn cancel(&mut self) -> bool {
        let was_active = self.open || self.placing_wall;
        self.open = false;
        self.placing_wall = false;
        was_active
    }

    pub fn left_click(&mut self, viewport: Vec2, camera: &Camera) -> BuildMenuAction {
        if self.open {
            self.open = false;
            if BuildMenuLayout::new(viewport)
                .wall_button
                .contains(self.cursor_position)
            {
                self.placing_wall = true;
                return BuildMenuAction::WallSelected;
            }
            return BuildMenuAction::MenuClosed;
        }

        if self.placing_wall {
            return BuildMenuAction::PlaceWall(self.wall_cell_under_cursor(viewport, camera));
        }

        BuildMenuAction::None
    }

    pub fn right_click(&mut self) -> bool {
        self.cancel()
    }

    /// Adds a wall after the caller has validated the navigation cell.
    /// Returns false when the same cell already contains a wall.
    pub fn add_wall(&mut self, cell: WallCell) -> bool {
        if !self.wall_lookup.insert(cell) {
            return false;
        }
        self.walls.push(cell);
        true
    }

    pub fn preview_wall(&self, viewport: Vec2, camera: &Camera) -> Option<WallCell> {
        self.placing_wall
            .then(|| self.wall_cell_under_cursor(viewport, camera))
    }

    fn wall_cell_under_cursor(&self, viewport: Vec2, camera: &Camera) -> WallCell {
        let viewport = viewport.max(Vec2::ONE);
        let offset = self.cursor_position - viewport * 0.5;
        // Screen Y grows downwards while world Y grows upwards.
        let world = camera.position() + Vec2::new(offset.x, -offset.y) / camera.zoom().max(0.001);
        WallCell {
            x: (world.x / NAV_CELL_WORLD_SIZE).floor() as i32,
            y: (world.y / NAV_CELL_WORLD_SIZE).floor() as i32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selecting_wall_enters_placement_mode_and_snaps_to_navigation_cells() {
        let mut menu = BuildMenu::default();
        let camera = Camera::default();
        let viewport = Vec2::new(1280.0, 720.0);
        let layout = BuildMenuLayout::new(viewport);

        menu.toggle();
        menu.set_cursor_position(Vec2::new(
            layout.wall_button.left + layout.wall_button.width * 0.5,
            layout.wall_button.top + layout.wall_button.height * 0.5,
        ));
        assert_eq!(
            menu.left_click(viewport, &camera),
            BuildMenuAction::WallSelected
        );
        assert!(menu.is_placing_wall());
        assert!(!menu.is_open());

        menu.set_cursor_position(Vec2::new(640.0, 360.0));
        assert_eq!(
            menu.left_click(viewport, &camera),
            BuildMenuAction::PlaceWall(WallCell { x: 0, y: 0 })
        );

        assert!(menu.add_wall(WallCell { x: 0, y: 0 }));
        assert!(!menu.add_wall(WallCell { x: 0, y: 0 }));
        assert_eq!(menu.walls().len(), 1);
    }

    #[test]
    fn opening_the_menu_exits_placement_mode_and_right_click_cancels() {
        let mut menu = BuildMenu::default();
        let viewport = Vec2::new(1280.0, 720.0);
        let layout = BuildMenuLayout::new(viewport);
        menu.toggle();
        menu.set_cursor_position(Vec2::new(
            layout.wall_button.left + layout.wall_button.width * 0.5,
            layout.wall_button.top + layout.wall_button.height * 0.5,
        ));
        menu.left_click(viewport, &Camera::default());
        assert!(menu.is_placing_wall());

        assert!(menu.toggle());
        assert!(menu.is_open());
        assert!(!menu.is_placing_wall());

        assert!(menu.right_click());
        assert!(!menu.is_open());
    }
}
