//! Pause overlay and numeric zombie-spawn controls.

use crate::{
    build_menu::BuildingKind,
    zombies::{CrowdSolver, SeparationMode},
};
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
enum NumericField {
    PlayerHealth,
    PlayerSpeed,
    WallHealth,
    TurretHealth,
    AlarmHealth,
    MineradoraHealth,
    TurretDamage,
    TurretRate,
}

impl NumericField {
    fn for_tab(tab: PauseTab) -> &'static [Self] {
        match tab {
            PauseTab::Player => &[Self::PlayerHealth, Self::PlayerSpeed],
            PauseTab::Structures => &[
                Self::WallHealth,
                Self::TurretHealth,
                Self::AlarmHealth,
                Self::MineradoraHealth,
                Self::TurretDamage,
                Self::TurretRate,
            ],
            _ => &[],
        }
    }
}

// PauseMenuAction carries f32 values, so it can implement PartialEq but not Eq.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PauseMenuAction {
    None,
    Resume,
    Spawn(usize),
    RemoveAllStructures,
    ToggleFreeBuild,
    PlayerSpeedUp,
    PlayerSpeedDown,
    SetPlayerHealth(u16),
    SetPlayerSpeed(f32),
    SetStructureHealth(BuildingKind, u16),
    SetTurretDamage(u16),
    SetTurretRate(f32),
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
            resume_button: UiRect {
                left: left + 270.0 * scale,
                top: top + 480.0 * scale,
                width: 560.0 * scale,
                height: 50.0 * scale,
            },
            heading_y: top + 24.0 * scale,
            count_y: top + 130.0 * scale,
            input_label_y: top + 188.0 * scale,
            message_y: top + 365.0 * scale,
            scale,
        }
    }
}
