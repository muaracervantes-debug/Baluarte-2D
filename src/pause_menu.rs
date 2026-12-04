//! Pause overlay and numeric zombie-spawn controls.

use glam::Vec2;
use winit::keyboard::KeyCode;

use crate::zombies::MAX_ZOMBIES;

const MAX_INPUT_DIGITS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseMenuAction {
    None,
    Resume,
    Spawn(usize),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiRect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

impl UiRect {
    pub fn contains(self, point: Vec2) -> bool {
        point.x >= self.left
            && point.x <= self.left + self.width
            && point.y >= self.top
            && point.y <= self.top + self.height
    }

    pub fn center_x(self) -> f32 {
        self.left + self.width * 0.5
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PauseMenuLayout {
    pub panel: UiRect,
    pub input_field: UiRect,
    pub spawn_button: UiRect,
    pub resume_button: UiRect,
    pub heading_y: f32,
    pub count_y: f32,
    pub input_label_y: f32,
    pub message_y: f32,
    pub scale: f32,
}

impl PauseMenuLayout {
    pub fn new(viewport: Vec2) -> Self {
        let viewport = viewport.max(Vec2::splat(1.0));
        let scale = (viewport.x / 1280.0)
            .min(viewport.y / 720.0)
            .clamp(0.65, 1.0);
        let panel_width = 540.0 * scale;
        let panel_height = 430.0 * scale;
        let left = (viewport.x - panel_width) * 0.5;
        let top = (viewport.y - panel_height) * 0.5;

        Self {
            panel: UiRect {
                left,
                top,
                width: panel_width,
                height: panel_height,
            },
            input_field: UiRect {
                left: left + 55.0 * scale,
                top: top + 165.0 * scale,
                width: 430.0 * scale,
                height: 54.0 * scale,
            },
            spawn_button: UiRect {
                left: left + 55.0 * scale,
                top: top + 238.0 * scale,
                width: 430.0 * scale,
                height: 52.0 * scale,
            },
            resume_button: UiRect {
                left: left + 55.0 * scale,
                top: top + 350.0 * scale,
                width: 430.0 * scale,
                height: 50.0 * scale,
            },
            heading_y: top + 38.0 * scale,
            count_y: top + 101.0 * scale,
            input_label_y: top + 139.0 * scale,
            message_y: top + 313.0 * scale,
            scale,
        }
    }
}

#[derive(Debug, Default)]
pub struct PauseMenu {
    paused: bool,
    quantity_input: String,
    input_focused: bool,
    input_overflowed: bool,
    cursor_position: Vec2,
    message: String,
}

impl PauseMenu {
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn quantity_input(&self) -> &str {
        &self.quantity_input
    }

    pub fn input_focused(&self) -> bool {
        self.input_focused
    }

    pub fn cursor_position(&self) -> Vec2 {
        self.cursor_position
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn set_cursor_position(&mut self, position: Vec2) {
        self.cursor_position = position;
    }

    pub fn toggle(&mut self) {
        self.paused = !self.paused;
        self.quantity_input.clear();
        self.input_focused = self.paused;
        self.input_overflowed = false;
        self.message.clear();
    }

    pub fn handle_key(
        &mut self,
        key: KeyCode,
        pressed: bool,
        current_zombie_count: usize,
    ) -> PauseMenuAction {
        if !self.paused || !pressed {
            return PauseMenuAction::None;
        }

        match key {
            KeyCode::Enter | KeyCode::NumpadEnter => {
                return self.request_spawn(current_zombie_count);
            }
            KeyCode::Backspace => {
                if self.input_focused {
                    if self.input_overflowed {
                        self.input_overflowed = false;
                    } else {
                        self.quantity_input.pop();
                    }
                    self.message.clear();
                }
                return PauseMenuAction::None;
            }
            KeyCode::Delete => {
                if self.input_focused {
                    self.quantity_input.clear();
                    self.input_overflowed = false;
                    self.message.clear();
                }
                return PauseMenuAction::None;
            }
            _ => {}
        }

        if !self.input_focused {
            return PauseMenuAction::None;
        }

        if let Some(digit) = key_to_digit(key) {
            if self.quantity_input.len() >= MAX_INPUT_DIGITS {
                self.input_overflowed = true;
                self.message = "VALOR EXCEDE O TAMANHO PERMITIDO".to_owned();
            } else if !self.input_overflowed {
                self.quantity_input.push(digit);
                self.message.clear();
            }
        }

        PauseMenuAction::None
    }

    pub fn handle_mouse_click(
        &mut self,
        viewport: Vec2,
        current_zombie_count: usize,
    ) -> PauseMenuAction {
        if !self.paused {
            return PauseMenuAction::None;
        }

        let layout = PauseMenuLayout::new(viewport);
        if layout.spawn_button.contains(self.cursor_position) {
            return self.request_spawn(current_zombie_count);
        }

        if layout.resume_button.contains(self.cursor_position) {
            self.paused = false;
            self.input_focused = false;
            self.message.clear();
            return PauseMenuAction::Resume;
        }

        self.input_focused = layout.input_field.contains(self.cursor_position);
        PauseMenuAction::None
    }

    pub fn set_message(&mut self, message: impl Into<String>) {
        self.message = message.into();
    }

    pub fn layout(&self, viewport: Vec2) -> PauseMenuLayout {
        PauseMenuLayout::new(viewport)
    }

    fn request_spawn(&mut self, current_zombie_count: usize) -> PauseMenuAction {
        if self.input_overflowed {
            self.message = "VALOR EXCEDE O TAMANHO PERMITIDO".to_owned();
            return PauseMenuAction::None;
        }

        let amount = match self.quantity_input.parse::<usize>() {
            Ok(amount) if amount > 0 => amount,
            _ => {
                self.message = "DIGITE UM VALOR MAIOR QUE ZERO".to_owned();
                return PauseMenuAction::None;
            }
        };

        let available = MAX_ZOMBIES.saturating_sub(current_zombie_count);
        if amount > available {
            self.message = format!("LIMITE DISPONIVEL: {available}");
            return PauseMenuAction::None;
        }

        self.quantity_input.clear();
        self.input_focused = true;
        self.input_overflowed = false;
        self.message.clear();
        PauseMenuAction::Spawn(amount)
    }
}

fn key_to_digit(key: KeyCode) -> Option<char> {
    match key {
        KeyCode::Digit0 | KeyCode::Numpad0 => Some('0'),
        KeyCode::Digit1 | KeyCode::Numpad1 => Some('1'),
        KeyCode::Digit2 | KeyCode::Numpad2 => Some('2'),
        KeyCode::Digit3 | KeyCode::Numpad3 => Some('3'),
        KeyCode::Digit4 | KeyCode::Numpad4 => Some('4'),
        KeyCode::Digit5 | KeyCode::Numpad5 => Some('5'),
        KeyCode::Digit6 | KeyCode::Numpad6 => Some('6'),
        KeyCode::Digit7 | KeyCode::Numpad7 => Some('7'),
        KeyCode::Digit8 | KeyCode::Numpad8 => Some('8'),
        KeyCode::Digit9 | KeyCode::Numpad9 => Some('9'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_starts_closed_and_escape_toggle_state_is_consistent() {
        let mut menu = PauseMenu::default();
        assert!(!menu.is_paused());

        menu.toggle();
        assert!(menu.is_paused());
        assert!(menu.input_focused());

        menu.toggle();
        assert!(!menu.is_paused());
    }

    #[test]
    fn numeric_keys_build_a_custom_spawn_quantity() {
        let mut menu = PauseMenu::default();
        menu.toggle();

        for key in [KeyCode::Digit2, KeyCode::Digit5, KeyCode::Digit0] {
            assert_eq!(menu.handle_key(key, true, 0), PauseMenuAction::None);
        }

        assert_eq!(menu.quantity_input(), "250");
        assert_eq!(
            menu.handle_key(KeyCode::Enter, true, 0),
            PauseMenuAction::Spawn(250)
        );
        assert!(menu.quantity_input().is_empty());
    }

    #[test]
    fn invalid_and_over_limit_quantities_are_rejected() {
        let mut menu = PauseMenu::default();
        menu.toggle();

        assert_eq!(
            menu.handle_key(KeyCode::Enter, true, 0),
            PauseMenuAction::None
        );
        assert!(!menu.message().is_empty());

        for _ in 0..5 {
            menu.handle_key(KeyCode::Digit9, true, 0);
        }
        assert_eq!(
            menu.handle_key(KeyCode::Enter, true, 0),
            PauseMenuAction::None
        );
        assert!(menu.message().starts_with("LIMITE DISPONIVEL"));
    }

    #[test]
    fn input_overflow_is_reported_and_cannot_spawn_a_truncated_quantity() {
        let mut menu = PauseMenu::default();
        menu.toggle();

        for _ in 0..=MAX_INPUT_DIGITS {
            menu.handle_key(KeyCode::Digit1, true, 0);
        }

        assert!(menu.message().starts_with("VALOR EXCEDE"));
        assert_eq!(
            menu.handle_key(KeyCode::Enter, true, 0),
            PauseMenuAction::None
        );
        assert_eq!(menu.quantity_input().len(), MAX_INPUT_DIGITS);

        menu.handle_key(KeyCode::Delete, true, 0);
        for key in [KeyCode::Digit2, KeyCode::Digit5, KeyCode::Digit0] {
            menu.handle_key(key, true, 0);
        }
        assert_eq!(
            menu.handle_key(KeyCode::Enter, true, 0),
            PauseMenuAction::Spawn(250)
        );
    }

    #[test]
    fn mouse_buttons_resume_and_spawn_from_the_expected_rectangles() {
        let mut menu = PauseMenu::default();
        menu.toggle();
        let viewport = Vec2::new(1280.0, 720.0);
        let layout = menu.layout(viewport);

        menu.set_cursor_position(Vec2::new(
            layout.input_field.center_x(),
            layout.input_field.top + layout.input_field.height * 0.5,
        ));
        assert_eq!(menu.handle_mouse_click(viewport, 0), PauseMenuAction::None);
        assert!(menu.input_focused());

        for key in [KeyCode::Digit1, KeyCode::Digit0] {
            menu.handle_key(key, true, 0);
        }
        menu.set_cursor_position(Vec2::new(
            layout.spawn_button.center_x(),
            layout.spawn_button.top + layout.spawn_button.height * 0.5,
        ));
        assert_eq!(
            menu.handle_mouse_click(viewport, 0),
            PauseMenuAction::Spawn(10)
        );

        menu.set_cursor_position(Vec2::new(
            layout.resume_button.center_x(),
            layout.resume_button.top + layout.resume_button.height * 0.5,
        ));
        assert_eq!(
            menu.handle_mouse_click(viewport, 0),
            PauseMenuAction::Resume
        );
    }
}
