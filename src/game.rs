//! Player movement and camera state for the first playable Baluarte 2D window.

use glam::Vec2;
use winit::keyboard::KeyCode;

/// Movement speed in world units per second.
const PLAYER_SPEED: f32 = 180.0;
/// Player placeholder size in world units.
const PLAYER_SIZE: f32 = 22.0;

/// Input state is tracked by physical key position, so WASD behaves consistently
/// regardless of the active keyboard layout.
#[derive(Debug, Default, Clone, Copy)]
pub struct PlayerInput {
    up: bool,
    down: bool,
    left: bool,
    right: bool,
}

impl PlayerInput {
    pub fn set_key(&mut self, key: KeyCode, pressed: bool) {
        match key {
            KeyCode::KeyW => self.up = pressed,
            KeyCode::KeyS => self.down = pressed,
            KeyCode::KeyA => self.left = pressed,
            KeyCode::KeyD => self.right = pressed,
            _ => {}
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Returns a normalized direction so diagonal movement is not faster.
    pub fn direction(self) -> Vec2 {
        let x = (if self.right { 1.0 } else { 0.0 }) - (if self.left { 1.0 } else { 0.0 });
        let y = (if self.up { 1.0 } else { 0.0 }) - (if self.down { 1.0 } else { 0.0 });
        Vec2::new(x, y).normalize_or_zero()
    }
}

/// Temporary player representation. Its position is stored in world units.
#[derive(Debug, Clone, Copy)]
pub struct Player {
    position: Vec2,
    speed: f32,
    health: u16,
    size: f32,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            position: Vec2::ZERO,
            speed: PLAYER_SPEED,
            health: 100,
            size: PLAYER_SIZE,
        }
    }
}

impl Player {
    pub fn position(&self) -> Vec2 {
        self.position
    }

    /// Sets the world position for deterministic scripted movement (benchmark setup).
    pub fn set_position(&mut self, position: Vec2) {
        self.position = position;
    }

    pub fn size(&self) -> f32 {
        self.size
    }

    pub fn speed(&self) -> f32 {
        self.speed
    }

    pub fn health(&self) -> u16 {
        self.health
    }

    pub fn set_health(&mut self, health: u16) {
        self.health = health.max(1);
    }

    pub fn set_speed(&mut self, speed: f32) {
        if speed.is_finite() {
            self.speed = speed.clamp(1.0, 2_000.0);
        }
    }

    pub fn update(&mut self, direction: Vec2, delta_seconds: f32) {
        let direction = direction.normalize_or_zero();
        self.position += direction * self.speed * delta_seconds.max(0.0);
    }
}

/// Orthographic 2D camera. The camera follows the player and keeps a
/// configurable pixels-per-world-unit zoom.
#[derive(Debug, Clone, Copy)]
pub struct Camera {
    position: Vec2,
    zoom: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            position: Vec2::ZERO,
            zoom: 1.0,
        }
    }
}

impl Camera {
    pub fn position(&self) -> Vec2 {
        self.position
    }

    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    pub fn follow(&mut self, target: Vec2) {
        self.position = target;
    }

    /// Positive values zoom in; negative values zoom out.
    pub fn zoom_by(&mut self, amount: f32) {
        self.zoom = (self.zoom * 1.1_f32.powf(amount)).clamp(0.35, 4.0);
    }

    /// Converts a world-space point to normalized device coordinates.
    pub fn world_to_ndc(&self, world_position: Vec2, viewport_size: Vec2) -> Vec2 {
        let viewport = viewport_size.max(Vec2::ONE);
        let relative = world_position - self.position;
        Vec2::new(
            relative.x * self.zoom * 2.0 / viewport.x,
            relative.y * self.zoom * 2.0 / viewport.y,
        )
    }

    /// Half of the visible world-space viewport, useful for view culling.
    pub fn half_view_size(&self, viewport_size: Vec2) -> Vec2 {
        let viewport = viewport_size.max(Vec2::ONE);
        viewport * (0.5 / self.zoom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagonal_movement_is_normalized() {
        let mut input = PlayerInput::default();
        input.set_key(KeyCode::KeyW, true);
        input.set_key(KeyCode::KeyD, true);

        let direction = input.direction();

        assert!((direction.length() - 1.0).abs() < 0.0001);
        assert!(direction.x > 0.0);
        assert!(direction.y > 0.0);
    }

    #[test]
    fn opposite_keys_cancel_each_other() {
        let mut input = PlayerInput::default();
        input.set_key(KeyCode::KeyA, true);
        input.set_key(KeyCode::KeyD, true);

        assert_eq!(input.direction(), Vec2::ZERO);
    }

    #[test]
    fn player_position_changes_by_speed_times_delta() {
        let mut player = Player::default();
        player.update(Vec2::X, 0.5);

        assert!((player.position().x - PLAYER_SPEED * 0.5).abs() < 0.0001);
        assert_eq!(player.position().y, 0.0);
    }

    #[test]
    fn camera_follow_centers_the_target() {
        let mut camera = Camera::default();
        let target = Vec2::new(120.0, -64.0);
        camera.follow(target);

        assert_eq!(camera.position(), target);
        assert_eq!(
            camera.world_to_ndc(target, Vec2::new(1280.0, 720.0)),
            Vec2::ZERO
        );
    }

    #[test]
    fn camera_zoom_is_clamped() {
        let mut camera = Camera::default();
        camera.zoom_by(100.0);
        assert_eq!(camera.zoom(), 4.0);

        camera.zoom_by(-100.0);
        assert_eq!(camera.zoom(), 0.35);
    }

    #[test]
    fn reset_clears_all_movement_keys() {
        let mut input = PlayerInput::default();
        input.set_key(KeyCode::KeyW, true);
        input.set_key(KeyCode::KeyA, true);
        input.reset();

        assert_eq!(input.direction(), Vec2::ZERO);
    }
}
