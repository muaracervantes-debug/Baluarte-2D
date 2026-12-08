//! Pause overlay and numeric zombie-spawn controls.

use crate::zombies::{CrowdSolver, SeparationMode};
use glam::Vec2;
use winit::keyboard::KeyCode;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SystemCategory {
    #[default]
    Hitbox,
    Movement,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum HitboxMode {
    Solid,
    #[default]
    Push,
    OverlapOnly,
    Soft,
    Disabled,
}

impl HitboxMode {
    pub const ALL: [Self; 5] = [
        Self::Solid,
        Self::Push,
        Self::OverlapOnly,
        Self::Soft,
        Self::Disabled,
    ];
    pub const fn label(self) -> &'static str {
        match self {
            Self::Solid => "SOLIDO (HARD BODY)",
            Self::Push => "EMPURRAO / SEPARACAO CONTINUA",
            Self::OverlapOnly => "SOMENTE SOBREPOSICAO",
            Self::Soft => "SEPARACAO SUAVE",
            Self::Disabled => "DESLIGADO",
        }
    }
    pub fn apply(self, config: &mut crate::zombies::CrowdBehaviorConfig) {
        config.soft_separation = false;
        match self {
            Self::Solid => {
                config.solver = CrowdSolver::HardBody;
                config.separation_mode = SeparationMode::Disabled;
                config.collision_enabled = true;
            }
            Self::Push => {
                config.solver = CrowdSolver::Steering;
                config.separation_mode = SeparationMode::Continuous;
                config.collision_enabled = true;
            }
            Self::OverlapOnly => {
                config.solver = CrowdSolver::Steering;
                config.separation_mode = SeparationMode::OverlapOnly;
                config.collision_enabled = true;
            }
            Self::Soft => {
                config.solver = CrowdSolver::Steering;
                config.separation_mode = SeparationMode::Continuous;
                config.soft_separation = true;
                config.collision_enabled = true;
            }
            Self::Disabled => {
                config.solver = CrowdSolver::Steering;
                config.separation_mode = SeparationMode::Disabled;
                config.collision_enabled = false;
            }
        }
    }
}

pub const MOVEMENT_SOLVERS: [CrowdSolver; 10] = [
    CrowdSolver::Steering,
    CrowdSolver::Pbd,
    CrowdSolver::Sph,
    CrowdSolver::PbdSph,
    CrowdSolver::OrcaInspired,
    CrowdSolver::OrcaRvo2,
    CrowdSolver::DensityPressure,
    CrowdSolver::AggregateDynamics,
    CrowdSolver::ContinuumCongestion,
    CrowdSolver::AggregateUic,
];
pub fn movement_solver_label(solver: CrowdSolver) -> &'static str {
    match solver {
        CrowdSolver::Steering => "PADRAO (STEERING)",
        CrowdSolver::Pbd => "PBD",
        CrowdSolver::Sph => "SPH",
        CrowdSolver::PbdSph => "PBD + SPH",
        CrowdSolver::OrcaInspired => "ORCA (INSPIRADO)",
        CrowdSolver::OrcaRvo2 => "RVO2",
        CrowdSolver::DensityPressure => "PRESSAO DE DENSIDADE",
        CrowdSolver::AggregateDynamics => "DINAMICA AGREGADA",
        CrowdSolver::ContinuumCongestion => "CONGESTIONAMENTO CONTINUO",
        CrowdSolver::AggregateUic => "UIC AGREGADO",
        CrowdSolver::HardBody => "HARD BODY",
    }
}

const MAX_INPUT_DIGITS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseMenuAction {
    None,
    Resume,
    Spawn(usize),
    SetZombieForce(u16),
    SetZombieDisplacement(u16),
    SetZombieLife(u16),
    RemoveAllStructures,
    ToggleFreeBuild,
    PlayerSpeedUp,
    PlayerSpeedDown,
    TimeSpeedUp,
    TimeSpeedDown,
    ResourcesAdd,
    ResourcesSubtract,
    SetHitbox(HitboxMode),
    SetMovement(CrowdSolver),
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum PauseTab {
    #[default]
    Zombies,
    Player,
    Structures,
    Time,
    Resources,
    System,
}

impl PauseTab {
    pub const ALL: [Self; 6] = [
        Self::Zombies,
        Self::Player,
        Self::Structures,
        Self::Time,
        Self::Resources,
        Self::System,
    ];
    pub const fn label(self) -> &'static str {
        match self {
            Self::Zombies => "ZUMBIS",
            Self::Player => "PLAYER",
            Self::Structures => "ESTRUTURAS",
            Self::Time => "TEMPO",
            Self::Resources => "RECURSOS",
            Self::System => "SISTEMA",
        }
    }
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
    pub sidebar: UiRect,
    pub tab_buttons: [UiRect; 6],
    pub content: UiRect,
    pub input_field: UiRect,
    pub spawn_button: UiRect,
    pub zombie_stat_fields: [UiRect; 3],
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
        let panel_width = 900.0 * scale;
        let panel_height = 560.0 * scale;
        let left = (viewport.x - panel_width) * 0.5;
        let top = (viewport.y - panel_height) * 0.5;

        Self {
            panel: UiRect {
                left,
                top,
                width: panel_width,
                height: panel_height,
            },
            sidebar: UiRect {
                left: left + 12.0 * scale,
                top: top + 54.0 * scale,
                width: 190.0 * scale,
                height: 490.0 * scale,
            },
            tab_buttons: std::array::from_fn(|i| UiRect {
                left: left + 20.0 * scale,
                top: top + (66.0 + i as f32 * 72.0) * scale,
                width: 174.0 * scale,
                height: 58.0 * scale,
            }),
            content: UiRect {
                left: left + 220.0 * scale,
                top: top + 54.0 * scale,
                width: 668.0 * scale,
                height: 490.0 * scale,
            },
            input_field: UiRect {
                left: left + 270.0 * scale,
                top: top + 210.0 * scale,
                width: 560.0 * scale,
                height: 54.0 * scale,
            },
            spawn_button: UiRect {
                left: left + 270.0 * scale,
                top: top + 286.0 * scale,
                width: 560.0 * scale,
                height: 52.0 * scale,
            },
            zombie_stat_fields: std::array::from_fn(|index| UiRect {
                left: left + (235.0 + index as f32 * 215.0) * scale,
                top: top + 382.0 * scale,
                width: 185.0 * scale,
                height: 44.0 * scale,
            }),
            resume_button: UiRect {
                left: left + 270.0 * scale,
                top: top + 480.0 * scale,
                width: 560.0 * scale,
                height: 50.0 * scale,
            },
            heading_y: top + 24.0 * scale,
            count_y: top + 130.0 * scale,
            input_label_y: top + 178.0 * scale,
            message_y: top + 370.0 * scale,
            scale,
        }
    }
}

#[derive(Debug, Default)]
pub struct PauseMenu {
    paused: bool,
    quantity_input: String,
    zombie_stat_inputs: [String; 3],
    numeric_field_focused: Option<usize>,
    input_focused: bool,
    input_overflowed: bool,
    cursor_position: Vec2,
    message: String,
    selected_tab: PauseTab,
    system_category: SystemCategory,
    selected_hitbox: HitboxMode,
    selected_movement: Option<CrowdSolver>,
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

    pub fn zombie_stat_input(&self, index: usize) -> &str {
        self.zombie_stat_inputs
            .get(index)
            .map(String::as_str)
            .unwrap_or("")
    }

    pub fn numeric_field_focused(&self, index: usize) -> bool {
        self.numeric_field_focused == Some(index)
    }

    pub fn cursor_position(&self) -> Vec2 {
        self.cursor_position
    }

    pub fn selected_tab(&self) -> PauseTab {
        self.selected_tab
    }

    pub fn system_category(&self) -> SystemCategory {
        self.system_category
    }

    pub fn selected_hitbox(&self) -> HitboxMode {
        self.selected_hitbox
    }

    pub fn selected_movement(&self) -> CrowdSolver {
        self.selected_movement.unwrap_or(CrowdSolver::Steering)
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
        self.zombie_stat_inputs = std::array::from_fn(|_| String::new());
        self.numeric_field_focused = None;
        self.input_focused = self.paused;
        self.input_overflowed = false;
        self.message.clear();
    }

    pub fn handle_key(&mut self, key: KeyCode, pressed: bool) -> PauseMenuAction {
        if !self.paused || !pressed {
            return PauseMenuAction::None;
        }

        match key {
            KeyCode::Enter | KeyCode::NumpadEnter => {
                return if self.numeric_field_focused.is_some() {
                    self.request_zombie_stat_update()
                } else {
                    self.request_spawn()
                };
            }
            KeyCode::Backspace => {
                if let Some(index) = self.numeric_field_focused {
                    self.zombie_stat_inputs[index].pop();
                } else if self.input_focused {
                    if self.input_overflowed {
                        self.input_overflowed = false;
                    } else {
                        self.quantity_input.pop();
                    }
                }
                self.message.clear();
                return PauseMenuAction::None;
            }
            KeyCode::Delete => {
                if let Some(index) = self.numeric_field_focused {
                    self.zombie_stat_inputs[index].clear();
                } else if self.input_focused {
                    self.quantity_input.clear();
                    self.input_overflowed = false;
                }
                self.message.clear();
                return PauseMenuAction::None;
            }
            _ => {}
        }

        if !self.input_focused {
            match (self.selected_tab, key) {
                (PauseTab::Structures, KeyCode::KeyR) => {
                    return PauseMenuAction::RemoveAllStructures
                }
                (PauseTab::Structures, KeyCode::KeyF) => return PauseMenuAction::ToggleFreeBuild,
                (PauseTab::Player, KeyCode::ArrowRight | KeyCode::Equal | KeyCode::NumpadAdd) => {
                    return PauseMenuAction::PlayerSpeedUp
                }
                (
                    PauseTab::Player,
                    KeyCode::ArrowLeft | KeyCode::Minus | KeyCode::NumpadSubtract,
                ) => return PauseMenuAction::PlayerSpeedDown,
                (PauseTab::Time, KeyCode::ArrowRight | KeyCode::Equal | KeyCode::NumpadAdd) => {
                    return PauseMenuAction::TimeSpeedUp
                }
                (PauseTab::Time, KeyCode::ArrowLeft | KeyCode::Minus | KeyCode::NumpadSubtract) => {
                    return PauseMenuAction::TimeSpeedDown
                }
                (PauseTab::Resources, KeyCode::KeyU) => return PauseMenuAction::ResourcesAdd,
                (PauseTab::Resources, KeyCode::KeyJ) => return PauseMenuAction::ResourcesSubtract,
                (PauseTab::System, KeyCode::KeyH) => {
                    self.system_category = SystemCategory::Hitbox;
                    return PauseMenuAction::None;
                }
                (PauseTab::System, KeyCode::KeyM) => {
                    self.system_category = SystemCategory::Movement;
                    return PauseMenuAction::None;
                }
                (PauseTab::System, KeyCode::Digit1 | KeyCode::Numpad1)
                    if self.system_category == SystemCategory::Hitbox =>
                {
                    return self.choose_hitbox(0)
                }
                (PauseTab::System, KeyCode::Digit2 | KeyCode::Numpad2)
                    if self.system_category == SystemCategory::Hitbox =>
                {
                    return self.choose_hitbox(1)
                }
                (PauseTab::System, KeyCode::Digit3 | KeyCode::Numpad3)
                    if self.system_category == SystemCategory::Hitbox =>
                {
                    return self.choose_hitbox(2)
                }
                (PauseTab::System, KeyCode::Digit4 | KeyCode::Numpad4)
                    if self.system_category == SystemCategory::Hitbox =>
                {
                    return self.choose_hitbox(3)
                }
                (PauseTab::System, KeyCode::Digit5 | KeyCode::Numpad5)
                    if self.system_category == SystemCategory::Hitbox =>
                {
                    return self.choose_hitbox(4)
                }
                (PauseTab::System, KeyCode::Digit1 | KeyCode::Numpad1)
                    if self.system_category == SystemCategory::Movement =>
                {
                    return self.choose_movement(0)
                }
                (PauseTab::System, KeyCode::Digit2 | KeyCode::Numpad2)
                    if self.system_category == SystemCategory::Movement =>
                {
                    return self.choose_movement(1)
                }
                (PauseTab::System, KeyCode::Digit3 | KeyCode::Numpad3)
                    if self.system_category == SystemCategory::Movement =>
                {
                    return self.choose_movement(2)
                }
                (PauseTab::System, KeyCode::Digit4 | KeyCode::Numpad4)
                    if self.system_category == SystemCategory::Movement =>
                {
                    return self.choose_movement(3)
                }
                (PauseTab::System, KeyCode::Digit5 | KeyCode::Numpad5)
                    if self.system_category == SystemCategory::Movement =>
                {
                    return self.choose_movement(4)
                }
                (PauseTab::System, KeyCode::Digit6 | KeyCode::Numpad6)
                    if self.system_category == SystemCategory::Movement =>
                {
                    return self.choose_movement(5)
                }
                (PauseTab::System, KeyCode::Digit7 | KeyCode::Numpad7)
                    if self.system_category == SystemCategory::Movement =>
                {
                    return self.choose_movement(6)
                }
                (PauseTab::System, KeyCode::Digit8 | KeyCode::Numpad8)
                    if self.system_category == SystemCategory::Movement =>
                {
                    return self.choose_movement(7)
                }
                (PauseTab::System, KeyCode::Digit9 | KeyCode::Numpad9)
                    if self.system_category == SystemCategory::Movement =>
                {
                    return self.choose_movement(8)
                }
                (PauseTab::System, KeyCode::Digit0 | KeyCode::Numpad0)
                    if self.system_category == SystemCategory::Movement =>
                {
                    return self.choose_movement(9)
                }
                _ => {}
            }
            return PauseMenuAction::None;
        }

        if let Some(digit) = key_to_digit(key) {
            if let Some(index) = self.numeric_field_focused {
                if self.zombie_stat_inputs[index].len() < 5 {
                    self.zombie_stat_inputs[index].push(digit);
                    self.message.clear();
                }
            } else if self.input_focused {
                if self.quantity_input.len() >= MAX_INPUT_DIGITS {
                    self.input_overflowed = true;
                    self.message = "VALOR EXCEDE O TAMANHO PERMITIDO".to_owned();
                } else if !self.input_overflowed {
                    self.quantity_input.push(digit);
                    self.message.clear();
                }
            }
        }

        PauseMenuAction::None
    }

    pub fn handle_mouse_click(&mut self, viewport: Vec2) -> PauseMenuAction {
        if !self.paused {
            return PauseMenuAction::None;
        }

        let layout = PauseMenuLayout::new(viewport);
        for (index, rect) in layout.tab_buttons.iter().enumerate() {
            if rect.contains(self.cursor_position) {
                self.selected_tab = PauseTab::ALL[index];
                self.input_focused = false;
                self.numeric_field_focused = None;
                return PauseMenuAction::None;
            }
        }

        if self.selected_tab == PauseTab::System && layout.content.contains(self.cursor_position) {
            let center_x = viewport.x * 0.5;
            let scale = layout.scale;
            if self.system_category == SystemCategory::Hitbox {
                for (index, _) in HitboxMode::ALL.iter().enumerate() {
                    let row_y = layout.input_label_y + (48.0 + index as f32 * 48.0) * scale;
                    if (self.cursor_position.y - row_y).abs() <= 22.0 * scale {
                        self.input_focused = false;
                        return self.choose_hitbox(index);
                    }
                }
            } else {
                for (index, _) in MOVEMENT_SOLVERS.iter().enumerate() {
                    let column_x = center_x
                        + if index < 5 {
                            -155.0 * scale
                        } else {
                            155.0 * scale
                        };
                    let row_y = layout.input_label_y + (55.0 + (index % 5) as f32 * 58.0) * scale;
                    if (self.cursor_position.x - column_x).abs() <= 145.0 * scale
                        && (self.cursor_position.y - row_y).abs() <= 26.0 * scale
                    {
                        self.input_focused = false;
                        return self.choose_movement(index);
                    }
                }
            }
        }

        if self.selected_tab == PauseTab::Zombies {
            for (index, field) in layout.zombie_stat_fields.iter().enumerate() {
                if field.contains(self.cursor_position) {
                    self.input_focused = false;
                    self.zombie_stat_inputs[index].clear();
                    self.numeric_field_focused = Some(index);
                    return PauseMenuAction::None;
                }
            }
        }

        if layout.spawn_button.contains(self.cursor_position) {
            self.numeric_field_focused = None;
            self.input_focused = true;
            return self.request_spawn();
        }

        if layout.resume_button.contains(self.cursor_position) {
            self.paused = false;
            self.input_focused = false;
            self.message.clear();
            return PauseMenuAction::Resume;
        }

        self.input_focused = layout.input_field.contains(self.cursor_position);
        self.numeric_field_focused = None;
        PauseMenuAction::None
    }

    pub fn set_message(&mut self, message: impl Into<String>) {
        self.message = message.into();
    }

    pub fn layout(&self, viewport: Vec2) -> PauseMenuLayout {
        PauseMenuLayout::new(viewport)
    }

    fn choose_hitbox(&mut self, index: usize) -> PauseMenuAction {
        let mode = HitboxMode::ALL[index];
        self.selected_hitbox = mode;
        PauseMenuAction::SetHitbox(mode)
    }
    fn choose_movement(&mut self, index: usize) -> PauseMenuAction {
        let solver = MOVEMENT_SOLVERS[index];
        self.selected_movement = Some(solver);
        PauseMenuAction::SetMovement(solver)
    }

    fn request_zombie_stat_update(&mut self) -> PauseMenuAction {
        let Some(index) = self.numeric_field_focused else {
            return PauseMenuAction::None;
        };
        let value = match self.zombie_stat_inputs[index].parse::<u16>() {
            Ok(value) if value > 0 => value,
            _ => {
                self.message = "INFORME UM NUMERO INTEIRO MAIOR QUE ZERO".to_owned();
                return PauseMenuAction::None;
            }
        };
        self.numeric_field_focused = None;
        self.message.clear();
        match index {
            0 => PauseMenuAction::SetZombieForce(value),
            1 => PauseMenuAction::SetZombieDisplacement(value),
            2 => PauseMenuAction::SetZombieLife(value),
            _ => PauseMenuAction::None,
        }
    }

    fn request_spawn(&mut self) -> PauseMenuAction {
        if self.input_overflowed {
            self.message = "VALOR EXCEDE O TAMANHO PERMITIDO".to_owned();
            return PauseMenuAction::None;
        }

        let amount = match self.quantity_input.parse::<usize>() {
            Ok(amount) => amount,
            _ => {
                self.message = "VALOR INVALIDO OU MUITO GRANDE".to_owned();
                return PauseMenuAction::None;
            }
        };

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
    fn zombie_stat_fields_accept_numeric_values_and_emit_the_matching_actions() {
        let viewport = Vec2::new(1280.0, 720.0);
        let mut menu = PauseMenu::default();
        menu.toggle();
        let layout = menu.layout(viewport);
        let cases = [
            (
                0,
                [KeyCode::Digit1, KeyCode::Digit5],
                PauseMenuAction::SetZombieForce(15),
            ),
            (
                1,
                [KeyCode::Digit1, KeyCode::Digit0],
                PauseMenuAction::SetZombieDisplacement(10),
            ),
            (
                2,
                [KeyCode::Digit8, KeyCode::Digit0],
                PauseMenuAction::SetZombieLife(80),
            ),
        ];
        for (index, keys, expected) in cases {
            menu.set_cursor_position(Vec2::new(
                layout.zombie_stat_fields[index].center_x(),
                layout.zombie_stat_fields[index].top + 10.0,
            ));
            assert_eq!(menu.handle_mouse_click(viewport), PauseMenuAction::None);
            for key in keys {
                menu.handle_key(key, true);
            }
            assert_eq!(menu.handle_key(KeyCode::Enter, true), expected);
        }
    }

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
            assert_eq!(menu.handle_key(key, true), PauseMenuAction::None);
        }

        assert_eq!(menu.quantity_input(), "250");
        assert_eq!(
            menu.handle_key(KeyCode::Enter, true),
            PauseMenuAction::Spawn(250)
        );
        assert!(menu.quantity_input().is_empty());
    }

    #[test]
    fn zero_is_a_valid_exact_population_and_unrepresentable_quantities_are_rejected() {
        let mut menu = PauseMenu::default();
        menu.toggle();

        menu.handle_key(KeyCode::Digit0, true);
        assert_eq!(
            menu.handle_key(KeyCode::Enter, true),
            PauseMenuAction::Spawn(0)
        );

        for _ in 0..5 {
            menu.handle_key(KeyCode::Digit9, true);
        }
        assert_eq!(
            menu.handle_key(KeyCode::Enter, true),
            PauseMenuAction::Spawn(99_999)
        );

        for _ in 0..20 {
            menu.handle_key(KeyCode::Digit9, true);
        }
        assert_eq!(menu.handle_key(KeyCode::Enter, true), PauseMenuAction::None);
        assert!(menu.message().starts_with("VALOR INVALIDO"));
    }

    #[test]
    fn input_overflow_is_reported_and_cannot_spawn_a_truncated_quantity() {
        let mut menu = PauseMenu::default();
        menu.toggle();

        for _ in 0..=MAX_INPUT_DIGITS {
            menu.handle_key(KeyCode::Digit1, true);
        }

        assert!(menu.message().starts_with("VALOR EXCEDE"));
        assert_eq!(menu.handle_key(KeyCode::Enter, true), PauseMenuAction::None);
        assert_eq!(menu.quantity_input().len(), MAX_INPUT_DIGITS);

        menu.handle_key(KeyCode::Delete, true);
        for key in [KeyCode::Digit2, KeyCode::Digit5, KeyCode::Digit0] {
            menu.handle_key(key, true);
        }
        assert_eq!(
            menu.handle_key(KeyCode::Enter, true),
            PauseMenuAction::Spawn(250)
        );
    }

    #[test]
    fn system_options_can_be_selected_with_the_mouse() {
        let mut menu = PauseMenu::default();
        menu.toggle();
        let viewport = Vec2::new(1280.0, 720.0);
        let layout = menu.layout(viewport);

        let system_tab = layout.tab_buttons[PauseTab::System as usize];
        menu.set_cursor_position(Vec2::new(
            system_tab.center_x(),
            system_tab.top + system_tab.height * 0.5,
        ));
        assert_eq!(menu.handle_mouse_click(viewport), PauseMenuAction::None);
        assert_eq!(menu.selected_tab(), PauseTab::System);

        menu.set_cursor_position(Vec2::new(
            viewport.x * 0.5,
            layout.input_label_y + 48.0 * layout.scale,
        ));
        assert_eq!(
            menu.handle_mouse_click(viewport),
            PauseMenuAction::SetHitbox(HitboxMode::Solid)
        );

        menu.handle_key(KeyCode::KeyM, true);
        menu.set_cursor_position(Vec2::new(
            viewport.x * 0.5 - 155.0 * layout.scale,
            layout.input_label_y + 55.0 * layout.scale,
        ));
        assert_eq!(
            menu.handle_mouse_click(viewport),
            PauseMenuAction::SetMovement(CrowdSolver::Steering)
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
        assert_eq!(menu.handle_mouse_click(viewport), PauseMenuAction::None);
        assert!(menu.input_focused());

        for key in [KeyCode::Digit1, KeyCode::Digit0] {
            menu.handle_key(key, true);
        }
        menu.set_cursor_position(Vec2::new(
            layout.spawn_button.center_x(),
            layout.spawn_button.top + layout.spawn_button.height * 0.5,
        ));
        assert_eq!(
            menu.handle_mouse_click(viewport),
            PauseMenuAction::Spawn(10)
        );

        menu.set_cursor_position(Vec2::new(
            layout.resume_button.center_x(),
            layout.resume_button.top + layout.resume_button.height * 0.5,
        ));
        assert_eq!(menu.handle_mouse_click(viewport), PauseMenuAction::Resume);
    }
}
