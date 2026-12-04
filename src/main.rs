mod build_menu;
mod day_night;
mod game;
mod logging;
mod metrics;
mod pause_menu;
mod renderer;
mod resources;
mod zombies;

use std::{sync::Arc, time::Instant};

use baluarte_2d::{Terrain, TileCoord};
use glam::Vec2;

use build_menu::{BuildMenu, BuildMenuAction};
use day_night::{DayNightCycle, NightGroupSpawn, NightWaveDirector};
use game::{Camera, Player, PlayerInput};
use metrics::PerformanceMonitor;
use pause_menu::{PauseMenu, PauseMenuAction};
use renderer::Renderer;
use resources::ResourceInventory;
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{Window, WindowId},
};
use zombies::ZombieCrowd;

const WINDOW_WIDTH: u32 = 1280;
const WINDOW_HEIGHT: u32 = 720;
const ZOMBIE_FIXED_STEP: f32 = 1.0 / 20.0;

struct App {
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    player: Player,
    camera: Camera,
    input: PlayerInput,
    pause_menu: PauseMenu,
    build_menu: BuildMenu,
    resources: ResourceInventory,
    terrain: Terrain,
    mouse_left_held: bool,
    manual_mining_active: bool,
    manual_mining_timer: f32,
    manual_mining_target: Option<build_menu::GridCell>,
    performance: PerformanceMonitor,
    day_night: DayNightCycle,
    night_wave_director: NightWaveDirector,
    zombies: ZombieCrowd,
    render_positions: Vec<glam::Vec2>,
    simulation_accumulator: f32,
    last_title_minute: Option<u32>,
    last_title_zombie_count: Option<usize>,
    last_frame: Instant,
}

impl Default for App {
    fn default() -> Self {
        Self {
            window: None,
            renderer: None,
            player: Player::default(),
            camera: Camera::default(),
            input: PlayerInput::default(),
            pause_menu: PauseMenu::default(),
            build_menu: BuildMenu::default(),
            resources: ResourceInventory::default(),
            terrain: Terrain::new(),
            mouse_left_held: false,
            manual_mining_active: false,
            manual_mining_timer: 0.0,
            manual_mining_target: None,
            performance: PerformanceMonitor::new(),
            day_night: DayNightCycle::default(),
            night_wave_director: NightWaveDirector::default(),
            zombies: ZombieCrowd::default(),
            render_positions: Vec::new(),
            simulation_accumulator: 0.0,
            last_title_minute: None,
            last_title_zombie_count: None,
            last_frame: Instant::now(),
        }
    }
}

impl App {
    fn spawn_zombies(&mut self, requested: usize) -> Result<usize, String> {
        let required_render_capacity =
            self.zombies.len().checked_add(requested).ok_or_else(|| {
                "A quantidade informada excede a capacidade endereçável.".to_owned()
            })?;

        self.render_positions
            .try_reserve(required_render_capacity.saturating_sub(self.render_positions.capacity()))
            .map_err(|error| format!("Falha ao reservar memória para a renderização: {error}"))?;

        let added = self
            .zombies
            .spawn_debug_zombies(self.player.position(), requested)
            .map_err(|error| format!("Memória insuficiente para criar os zumbis: {error}"))?;
        self.render_positions.clear();
        Ok(added)
    }

    fn spawn_night_group(&mut self, group: NightGroupSpawn) {
        let required = match self.zombies.len().checked_add(group.zombie_count) {
            Some(value) => value,
            None => {
                log::error!("Night horde size overflow; the group was skipped.");
                return;
            }
        };
        if let Err(error) = self
            .render_positions
            .try_reserve(required.saturating_sub(self.render_positions.capacity()))
        {
            log::error!("Could not reserve render memory for a night group: {error}");
            return;
        }

        match self.zombies.spawn_night_group(
            group.spawn_center,
            group.zombie_count,
            group.destination,
        ) {
            Ok(added) => {
                log::info!(
                    "Night horde spawned: {} zombies at ({:.0}, {:.0}), destination ({:.0}, {:.0}). Total population: {}.",
                    added,
                    group.spawn_center.x,
                    group.spawn_center.y,
                    group.destination.x,
                    group.destination.y,
                    self.zombies.len()
                );
            }
            Err(error) => log::error!("Could not spawn night horde: {error}"),
        }
    }

    /// Sets the population to the exact requested amount, replacing the old one.
    fn set_zombie_count(&mut self, requested: usize) -> Result<usize, String> {
        self.render_positions.clear();
        self.zombies.clear();

        self.render_positions
            .try_reserve(requested.saturating_sub(self.render_positions.capacity()))
            .map_err(|error| format!("Falha ao reservar memória para a renderização: {error}"))?;

        self.zombies
            .spawn_debug_zombies(self.player.position(), requested)
            .map_err(|error| format!("Memória insuficiente para criar os zumbis: {error}"))?;

        Ok(self.zombies.len())
    }

    fn handle_pause_action(&mut self, action: PauseMenuAction) {
        match action {
            PauseMenuAction::None => {}
            PauseMenuAction::Resume => {
                self.input.reset();
                self.simulation_accumulator = 0.0;
                log::info!("Resumed the game from the pause menu.");
            }
            PauseMenuAction::Spawn(requested) => match self.set_zombie_count(requested) {
                Ok(added) => {
                    self.pause_menu
                        .set_message(format!("POPULACAO DEFINIDA: {added} ZUMBIS"));
                    log::info!(
                        "Pause menu set population to {} zombies across {} hordes.",
                        self.zombies.len(),
                        self.zombies.horde_count()
                    );
                }
                Err(error) => {
                    self.pause_menu.set_message("MEMORIA INSUFICIENTE");
                    log::error!("Could not spawn the requested zombie population: {error}");
                }
            },
        }
    }

    fn stop_manual_mining(&mut self) {
        self.mouse_left_held = false;
        self.manual_mining_active = false;
        self.manual_mining_timer = 0.0;
        self.manual_mining_target = None;
    }

    /// Holding the left mouse button on a terrain cell yields one resource per
    /// second. Changing the hovered cell restarts the one-second mining timer.
    fn update_manual_mining(&mut self, delta_seconds: f32, viewport: Vec2) {
        if !self.mouse_left_held
            || !self.manual_mining_active
            || self.pause_menu.is_paused()
            || self.build_menu.is_open()
            || self.build_menu.is_placing_structure()
        {
            self.manual_mining_timer = 0.0;
            self.manual_mining_target = None;
            return;
        }

        let cell = self.build_menu.cell_under_cursor(viewport, &self.camera);
        if self.manual_mining_target != Some(cell) {
            self.manual_mining_target = Some(cell);
            self.manual_mining_timer = 0.0;
        }

        if self.build_menu.is_cell_occupied(cell) {
            self.manual_mining_timer = 0.0;
            return;
        }

        self.manual_mining_timer += delta_seconds.max(0.0);
        while self.manual_mining_timer >= 1.0 {
            self.manual_mining_timer -= 1.0;
            let tile = self.terrain.get_tile(TileCoord::new(cell.x, cell.y));
            self.resources.add(ResourceInventory::mined_from(tile));
        }
    }

    fn handle_build_menu_action(&mut self, action: BuildMenuAction) {
        match action {
            BuildMenuAction::None => {}
            BuildMenuAction::WallSelected => {
                log::info!("Wall selected. Right-click on the ground to place it.");
            }
            BuildMenuAction::TurretSelected => {
                log::info!("Turret selected. Right-click on the ground to place it.");
            }
            BuildMenuAction::AlarmSelected => {
                log::info!("Alarm selected. Right-click on the ground to place it.");
            }
            BuildMenuAction::MineradoraSelected => {
                log::info!("Mineradora selected. Right-click on the ground to place it.");
            }
            BuildMenuAction::MenuClosed => {
                log::debug!("Construction menu closed.");
            }
            BuildMenuAction::PlaceStructure(kind, anchor) => {
                let cost = kind.crafting_cost();
                if !self.resources.can_afford(cost) {
                    log::warn!(
                        "Cannot craft {:?}: insufficient resources. Required iron={}, stone={}, coal={}; available iron={}, stone={}, coal={}",
                        kind,
                        cost.iron,
                        cost.stone,
                        cost.coal,
                        self.resources.iron,
                        self.resources.stone,
                        self.resources.coal
                    );
                    return;
                }

                if !self.build_menu.can_place(kind, anchor) {
                    log::warn!(
                        "Cannot place {:?} at ({}, {}): the footprint overlaps another structure.",
                        kind,
                        anchor.x,
                        anchor.y
                    );
                    return;
                }

                let footprint = kind.footprint_cells(anchor);
                if footprint
                    .iter()
                    .any(|cell| self.zombies.is_navigation_cell_occupied(cell.x, cell.y))
                {
                    log::warn!(
                        "Cannot place {:?} at ({}, {}): a zombie occupies its footprint.",
                        kind,
                        anchor.x,
                        anchor.y
                    );
                    return;
                }

                if self.build_menu.add_structure(kind, anchor) {
                    // The resource check above and this deduction run on the
                    // same event thread, so the recipe cannot become stale here.
                    let spent = self.resources.try_spend(cost);
                    debug_assert!(
                        spent,
                        "resources changed between recipe check and deduction"
                    );
                    for cell in footprint {
                        self.zombies
                            .set_navigation_cell_blocked(cell.x, cell.y, true);
                    }
                    log::info!(
                        "{:?} placed at ({}, {}) with {}x{} footprint.",
                        kind,
                        anchor.x,
                        anchor.y,
                        kind.footprint_size(),
                        kind.footprint_size()
                    );
                }
            }
            BuildMenuAction::RemoveStructure(kind, anchor) => {
                for cell in kind.footprint_cells(anchor) {
                    self.zombies
                        .set_navigation_cell_blocked(cell.x, cell.y, false);
                }
                log::info!("{:?} removed from ({}, {}).", kind, anchor.x, anchor.y);
            }
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        log::info!("Creating the game window.");
        let window = match event_loop.create_window(
            Window::default_attributes()
                .with_title("Baluarte 2D | WASD mover | Esc: pausar")
                .with_inner_size(PhysicalSize::new(WINDOW_WIDTH, WINDOW_HEIGHT)),
        ) {
            Ok(window) => Arc::new(window),
            Err(error) => {
                log::error!("Could not create the application window: {error}");
                event_loop.exit();
                return;
            }
        };

        log::info!("Window created. Initializing the graphics renderer.");
        match pollster::block_on(Renderer::new(Arc::clone(&window))) {
            Ok(renderer) => {
                log::info!("Renderer initialized successfully.");
                self.window = Some(window);
                self.renderer = Some(renderer);
                self.last_frame = Instant::now();
            }
            Err(error) => {
                log::error!("Could not initialize the renderer: {error}");
                event_loop.exit();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(window) = self.window.clone() else {
            return;
        };

        if window.id() != window_id {
            return;
        }

        match event {
            WindowEvent::CloseRequested => {
                log::info!("Window close requested.");
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                log::debug!("Window resized to {}x{}.", size.width, size.height);
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.resize(size);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(key) = event.physical_key {
                    let pressed = event.state == ElementState::Pressed;

                    if key == KeyCode::Escape && pressed && !event.repeat {
                        self.stop_manual_mining();
                        self.build_menu.cancel();
                        self.pause_menu.toggle();
                        self.input.reset();
                        self.simulation_accumulator = 0.0;
                        log::info!(
                            "Pause menu {}.",
                            if self.pause_menu.is_paused() {
                                "opened"
                            } else {
                                "closed"
                            }
                        );
                        return;
                    }

                    if self.pause_menu.is_paused() {
                        // Prevent holding Enter from repeatedly spawning waves, but allow
                        // normal key repeat for numeric entry and backspace.
                        if !event.repeat || !matches!(key, KeyCode::Enter | KeyCode::NumpadEnter) {
                            let action = self.pause_menu.handle_key(key, pressed);
                            self.handle_pause_action(action);
                        }
                        return;
                    }

                    if pressed && !event.repeat {
                        match key {
                            KeyCode::KeyE => {
                                self.stop_manual_mining();
                                let open = self.build_menu.toggle();
                                log::info!(
                                    "Construction menu {}.",
                                    if open { "opened" } else { "closed" }
                                );
                            }
                            KeyCode::KeyZ => match self.spawn_zombies(1_000) {
                                Ok(added) => log::info!(
                                    "Manual debug spawn: {added} zombies added; total: {} in {} hordes.",
                                    self.zombies.len(),
                                    self.zombies.horde_count()
                                ),
                                Err(error) => log::error!("Could not spawn debug wave: {error}"),
                            },
                            KeyCode::KeyX => {
                                self.zombies.clear();
                                self.render_positions.clear();
                                log::info!("Manual debug clear: all test zombies removed.");
                            }
                            _ => self.input.set_key(key, pressed),
                        }
                    } else {
                        self.input.set_key(key, pressed);
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let cursor = Vec2::new(position.x as f32, position.y as f32);
                self.pause_menu.set_cursor_position(cursor);
                self.build_menu.set_cursor_position(cursor);
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let size = window.inner_size();
                let viewport = Vec2::new(size.width as f32, size.height as f32);
                self.mouse_left_held = true;
                self.manual_mining_timer = 0.0;
                self.manual_mining_target = None;
                if self.pause_menu.is_paused() {
                    self.manual_mining_active = false;
                    let action = self.pause_menu.handle_mouse_click(viewport);
                    self.handle_pause_action(action);
                } else {
                    let was_menu_open = self.build_menu.is_open();
                    let was_placing = self.build_menu.is_placing_structure();
                    let action = self.build_menu.left_click(viewport, &self.camera);
                    self.manual_mining_active =
                        !was_menu_open && !was_placing && action == BuildMenuAction::None;
                    self.handle_build_menu_action(action);
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => self.stop_manual_mining(),
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => {
                if !self.pause_menu.is_paused() {
                    let size = window.inner_size();
                    let viewport = Vec2::new(size.width as f32, size.height as f32);
                    let action = self.build_menu.right_click(viewport, &self.camera);
                    self.handle_build_menu_action(action);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if !self.pause_menu.is_paused() {
                    let amount = match delta {
                        MouseScrollDelta::LineDelta(_, vertical) => vertical,
                        MouseScrollDelta::PixelDelta(position) => position.y as f32 / 100.0,
                    };
                    self.camera.zoom_by(amount);
                }
            }
            WindowEvent::Focused(false) => {
                self.input.reset();
                self.stop_manual_mining();
            }
            WindowEvent::Occluded(false) => window.request_redraw(),
            WindowEvent::RedrawRequested => {
                let now = Instant::now();
                // Avoid a large movement jump after a window drag, pause or debugger stop.
                let elapsed_seconds = now.duration_since(self.last_frame).as_secs_f32();
                self.last_frame = now;
                self.performance.record_frame(now);

                // A pause freezes the player, world clock and crowd simulation.
                // last_frame is still refreshed every redraw, preventing a resume jump.
                let frame_delta = elapsed_seconds.min(0.05);
                if !self.pause_menu.is_paused() {
                    self.player.update(self.input.direction(), frame_delta);
                    self.camera.follow(self.player.position());
                    self.day_night.update(elapsed_seconds);
                    let night_groups = self.night_wave_director.update(
                        frame_delta,
                        self.day_night.period(),
                        self.player.position(),
                    );
                    for group in night_groups {
                        self.spawn_night_group(group);
                    }

                    // Zombie AI runs at a fixed 20 Hz, independently of rendering.
                    // A small step cap prevents a spiral of death after a long stall.
                    self.simulation_accumulator =
                        (self.simulation_accumulator + frame_delta).min(ZOMBIE_FIXED_STEP * 4.0);
                    let mining_viewport = Vec2::new(
                        window.inner_size().width as f32,
                        window.inner_size().height as f32,
                    );
                    while self.simulation_accumulator >= ZOMBIE_FIXED_STEP {
                        self.update_manual_mining(ZOMBIE_FIXED_STEP, mining_viewport);
                        self.zombies
                            .set_structure_targets(self.build_menu.zombie_attraction_targets());
                        self.zombies
                            .update(ZOMBIE_FIXED_STEP, self.player.position());

                        let mined = self
                            .build_menu
                            .update_mineradoras(ZOMBIE_FIXED_STEP, &self.terrain);
                        self.resources.add(mined);

                        let destroyed = self
                            .build_menu
                            .update_zombie_attacks(ZOMBIE_FIXED_STEP, &self.zombies);
                        for (kind, anchor) in destroyed {
                            for cell in kind.footprint_cells(anchor) {
                                self.zombies
                                    .set_navigation_cell_blocked(cell.x, cell.y, false);
                            }
                            log::info!(
                                "{:?} at ({}, {}) was destroyed by zombies.",
                                kind,
                                anchor.x,
                                anchor.y
                            );
                        }

                        self.build_menu
                            .update_turrets(ZOMBIE_FIXED_STEP, &mut self.zombies);
                        self.simulation_accumulator -= ZOMBIE_FIXED_STEP;
                    }
                    let viewport = Vec2::new(
                        window.inner_size().width as f32,
                        window.inner_size().height as f32,
                    );
                    let half_view = self.camera.half_view_size(viewport);
                    // Add a small margin so zombies entering the screen are
                    // already in the render list on the next frame.
                    let render_margin = Vec2::splat(13.0);
                    let min_world = self.camera.position() - half_view - render_margin;
                    let max_world = self.camera.position() + half_view + render_margin;
                    let interpolation = self.simulation_accumulator / ZOMBIE_FIXED_STEP;
                    self.zombies.fill_render_positions_in_bounds(
                        interpolation,
                        min_world,
                        max_world,
                        &mut self.render_positions,
                    );
                } else {
                    self.simulation_accumulator = 0.0;
                }

                let current_minute = self.day_night.time_of_day_minutes();
                let zombie_count = self.zombies.len();
                if self.last_title_minute != Some(current_minute)
                    || self.last_title_zombie_count != Some(zombie_count)
                {
                    window.set_title(&format!(
                        "Baluarte 2D | {} | {} | Zumbis: {} | E: construir | Z: +1000 | X: limpar | Esc: pausar",
                        self.day_night.time_string(),
                        self.day_night.period().label(),
                        zombie_count
                    ));
                    self.last_title_minute = Some(current_minute);
                    self.last_title_zombie_count = Some(zombie_count);
                }

                let performance_snapshot = self.performance.snapshot();
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.render(
                        &self.camera,
                        &self.player,
                        &self.render_positions,
                        self.zombies.len(),
                        self.day_night.daylight_factor(),
                        &performance_snapshot,
                        self.pause_menu.is_paused().then_some(&self.pause_menu),
                        &self.build_menu,
                        &self.resources,
                        &self.terrain,
                    );
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(window) = self.window.as_ref() {
            window.request_redraw();
        }
    }
}

fn main() {
    let log_path = match logging::init() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("{error}");
            return;
        }
    };

    log::info!("Diagnostics are being written to '{}'.", log_path.display());

    let event_loop = match EventLoop::new() {
        Ok(event_loop) => event_loop,
        Err(error) => {
            log::error!("Could not create the event loop: {error}");
            return;
        }
    };

    event_loop.set_control_flow(ControlFlow::Poll);
    log::info!("Event loop created. Starting application.");

    if let Err(error) = event_loop.run_app(&mut App::default()) {
        log::error!("Application event loop failed: {error}");
    }

    log::info!("Application exited.");
}

#[cfg(test)]
mod tests {
    use super::*;
    use baluarte_2d::Tile;

    #[test]
    fn holding_left_mouse_mines_exposed_stone_once_per_second_until_released() {
        let mut app = App::default();
        let viewport = Vec2::new(1280.0, 720.0);
        app.terrain.set_tile(TileCoord::new(0, 0), Tile::Stone);
        app.build_menu.set_cursor_position(viewport * 0.5);
        app.mouse_left_held = true;
        app.manual_mining_active = true;

        app.update_manual_mining(0.75, viewport);
        assert_eq!(app.resources.stone, 0);
        app.update_manual_mining(0.25, viewport);
        assert_eq!(app.resources.stone, 1);
        app.update_manual_mining(1.0, viewport);
        assert_eq!(app.resources.stone, 2);

        app.stop_manual_mining();
        app.update_manual_mining(2.0, viewport);
        assert_eq!(app.resources.stone, 2);
    }

    #[test]
    fn holding_left_mouse_on_grass_does_not_give_resources() {
        let mut app = App::default();
        let viewport = Vec2::new(1280.0, 720.0);
        app.terrain.set_tile(TileCoord::new(0, 0), Tile::Grass);
        app.build_menu.set_cursor_position(viewport * 0.5);
        app.mouse_left_held = true;
        app.manual_mining_active = true;

        app.update_manual_mining(2.0, viewport);

        assert_eq!(app.resources, ResourceInventory::EMPTY);
    }

    #[test]
    fn held_left_mouse_mines_the_resource_under_the_cursor() {
        let mut app = App::default();
        let viewport = Vec2::new(1280.0, 720.0);
        app.terrain.set_tile(TileCoord::new(2, 0), Tile::Iron);
        app.build_menu.set_cursor_position(Vec2::new(720.0, 360.0));
        app.mouse_left_held = true;
        app.manual_mining_active = true;

        app.update_manual_mining(1.0, viewport);

        assert_eq!(app.resources.iron, 1);
        assert_eq!(app.resources.stone, 0);
    }

    #[test]
    fn holding_left_mouse_mines_exposed_stone() {
        let mut app = App::default();
        let viewport = Vec2::new(1280.0, 720.0);
        app.terrain.set_tile(TileCoord::new(0, 0), Tile::Stone);
        app.build_menu.set_cursor_position(viewport * 0.5);
        app.mouse_left_held = true;
        app.manual_mining_active = true;

        app.update_manual_mining(1.0, viewport);

        assert_eq!(app.resources.stone, 1);
        assert_eq!(app.resources.iron, 0);
        assert_eq!(app.resources.coal, 0);
    }

    #[test]
    fn changing_mined_tile_restarts_the_one_second_timer() {
        let mut app = App::default();
        let viewport = Vec2::new(1280.0, 720.0);
        app.terrain.set_tile(TileCoord::new(0, 0), Tile::Grass);
        app.terrain.set_tile(TileCoord::new(1, 0), Tile::Coal);
        app.build_menu.set_cursor_position(viewport * 0.5);
        app.mouse_left_held = true;
        app.manual_mining_active = true;

        app.update_manual_mining(0.5, viewport);
        app.build_menu.set_cursor_position(Vec2::new(672.0, 360.0));
        app.update_manual_mining(0.5, viewport);
        assert_eq!(app.resources.stone, 0);
        assert_eq!(app.resources.coal, 0);

        app.update_manual_mining(0.5, viewport);
        assert_eq!(app.resources.coal, 1);
        assert_eq!(app.resources.stone, 0);
    }
}
