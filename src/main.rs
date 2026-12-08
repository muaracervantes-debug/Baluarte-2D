mod benchmark;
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

use baluarte_2d::{ChunkCoord, Terrain, TileCoord, CHUNK_SIZE};
use glam::Vec2;

use benchmark::{
    write_standalone_report, BenchmarkContext, BenchmarkReport, BenchmarkSceneInfo, BenchmarkSuite,
    BenchmarkWindowInfo, FrameSample, RenderBenchmark, SuiteStageConfig,
};
use build_menu::{BuildMenu, BuildMenuAction};
use day_night::{DayNightCycle, NightGroupSpawn, NightWaveDirector};
use game::{Camera, Player, PlayerInput};
use metrics::PerformanceMonitor;
use pause_menu::{movement_solver_label, PauseMenu, PauseMenuAction};
use renderer::{RenderMetrics, Renderer};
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
    last_title_benchmark_status: Option<String>,
    render_benchmark: RenderBenchmark,
    benchmark_suite: BenchmarkSuite,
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
            last_title_benchmark_status: None,
            render_benchmark: RenderBenchmark::default(),
            benchmark_suite: BenchmarkSuite::default(),
            last_frame: Instant::now(),
        }
    }
}

impl App {
    fn benchmark_context(&self, window: &Window) -> Result<BenchmarkContext, String> {
        let renderer = self
            .renderer
            .as_ref()
            .ok_or_else(|| "O renderer ainda não foi inicializado.".to_owned())?;
        let performance = self.performance.snapshot();
        let size = window.inner_size();
        let monitor = window.current_monitor();
        let (monitor_name, monitor_width, monitor_height, monitor_refresh_hz) =
            monitor.map_or((None, None, None, None), |monitor| {
                let monitor_size = monitor.size();
                (
                    monitor.name(),
                    Some(monitor_size.width),
                    Some(monitor_size.height),
                    monitor
                        .refresh_rate_millihertz()
                        .map(|refresh| refresh as f64 / 1_000.0),
                )
            });
        let diagnostics = self.zombies.diagnostics();
        Ok(BenchmarkContext {
            system: performance.system.as_ref().into(),
            graphics: renderer.graphics_info(),
            window_at_start: BenchmarkWindowInfo {
                width: size.width,
                height: size.height,
                scale_factor: window.scale_factor(),
                maximized: window.is_maximized(),
                monitor_name,
                monitor_width,
                monitor_height,
                monitor_refresh_hz,
            },
            scene_at_start: BenchmarkSceneInfo {
                zombie_population: self.zombies.len(),
                horde_count: self.zombies.horde_count(),
                spatial_bucket_count: diagnostics.spatial_bucket_count,
                loaded_terrain_chunks: self.terrain.chunk_count(),
                placed_structures: self.build_menu.structures().count(),
                active_projectiles: self.build_menu.projectiles().len(),
                player_world: self.player.position().to_array(),
                camera_world: self.camera.position().to_array(),
                camera_zoom: self.camera.zoom(),
                day_time: self.day_night.time_string(),
                day_period: self.day_night.period().label().to_owned(),
                natural_spawning_suspended: true,
                paused_at_start: self.pause_menu.is_paused(),
            },
        })
    }

    fn toggle_render_benchmark(&mut self, window: &Window, fast: bool) {
        if self.benchmark_suite.is_active() {
            log::warn!("F6/F7 cannot be used while an automated benchmark suite is running.");
            return;
        }
        if self.render_benchmark.is_active() {
            match self.render_benchmark.finish() {
                Ok(report) => match write_standalone_report(report) {
                    Ok(path) => {
                        log::info!("Rendering benchmark saved to '{}'.", path.display())
                    }
                    Err(error) => log::error!("Could not save rendering benchmark: {error}"),
                },
                Err(error) => log::error!("Could not finish rendering benchmark: {error}"),
            }
            return;
        }

        let context = match self.benchmark_context(window) {
            Ok(context) => context,
            Err(error) => {
                log::warn!("Rendering benchmark cannot start: {error}");
                return;
            }
        };
        match self.render_benchmark.start(context, fast) {
            Ok(()) => {
                if fast {
                    log::info!("Fast rendering benchmark started: 1 second of warm-up followed by 10 seconds of measurement. Press F7 again to stop early.");
                } else {
                    log::info!("Full rendering benchmark started: 3 seconds of warm-up followed by 30 seconds of measurement. Press F6 again to stop early.");
                }
            }
            Err(error) => log::error!("Could not start rendering benchmark: {error}"),
        }
    }

    fn toggle_benchmark_suite(&mut self, window: &Window, fast: bool) {
        if self.benchmark_suite.is_active() {
            log::warn!("An automated benchmark suite is already running; F8/F9 will not start another one.");
            return;
        }
        if self.render_benchmark.is_active() {
            log::warn!("Finish the manual F6/F7 capture before starting an automated suite.");
            return;
        }
        if self.pause_menu.is_paused() {
            log::warn!("Resume the game before starting the automated benchmark suite.");
            return;
        }
        if self.renderer.is_none() {
            log::warn!(
                "The automated benchmark suite cannot start before the renderer is initialized."
            );
            return;
        }

        self.stop_manual_mining();
        self.build_menu.cancel();
        self.input.reset();
        self.simulation_accumulator = 0.0;
        self.zombies.clear();
        self.render_positions.clear();

        match self.benchmark_suite.start(fast, self.player.position()) {
            Ok(()) => {
                log::info!(
                    "{} automated benchmark suite started. The player will explore a square route, preload terrain chunks, return to the origin and then run the population scenarios.",
                    if fast { "F8" } else { "F9" }
                );
                if let Some(path) = self.benchmark_suite.manifest_path() {
                    log::info!(
                        "Suite JSON is created immediately and updated after every scenario: '{}'.",
                        path.display()
                    );
                }
            }
            Err(error) => log::error!("Could not start automated benchmark suite: {error}"),
        }
        window.request_redraw();
    }

    fn preload_benchmark_chunks(&mut self) {
        const TILE_WORLD_UNITS: f32 = 32.0;
        let chunk_world_units = CHUNK_SIZE as f32 * TILE_WORLD_UNITS;
        let position = self.player.position();
        let center = ChunkCoord::new(
            (position.x / chunk_world_units).floor() as i32,
            (position.y / chunk_world_units).floor() as i32,
        );
        for y in (center.y - 1)..=(center.y + 1) {
            for x in (center.x - 1)..=(center.x + 1) {
                self.terrain.ensure_chunk(ChunkCoord::new(x, y));
            }
        }
    }

    fn start_suite_stage(&mut self, window: &Window, stage: SuiteStageConfig) {
        match self.set_zombie_count(stage.population) {
            Ok(actual) if actual == stage.population => {}
            Ok(actual) => {
                let error = format!(
                    "O cenário solicitou {} zumbis, mas apenas {} foram preparados.",
                    stage.population, actual
                );
                log::error!("{error}");
                if let Err(manifest_error) = self.benchmark_suite.abort(error) {
                    log::error!("Could not save the partial suite manifest: {manifest_error}");
                }
                self.zombies.clear();
                self.render_positions.clear();
                return;
            }
            Err(error) => {
                log::error!(
                    "Could not prepare suite population {}: {error}",
                    stage.population
                );
                if let Err(manifest_error) = self.benchmark_suite.abort(format!(
                    "Falha ao preparar {} zumbis: {error}",
                    stage.population
                )) {
                    log::error!("Could not save the partial suite manifest: {manifest_error}");
                }
                self.zombies.clear();
                self.render_positions.clear();
                return;
            }
        }

        self.simulation_accumulator = 0.0;
        let context = match self.benchmark_context(window) {
            Ok(context) => context,
            Err(error) => {
                log::error!("Could not create suite benchmark context: {error}");
                if let Err(manifest_error) = self.benchmark_suite.abort(error) {
                    log::error!("Could not save the partial suite manifest: {manifest_error}");
                }
                return;
            }
        };
        match self.render_benchmark.start_suite_stage(context, stage) {
            Ok(()) => log::info!(
                "{} scenario {}/{} started: {} zombies, {:.0}s warm-up + {:.0}s measurement.",
                stage.trigger,
                stage.index,
                stage.total,
                stage.population,
                stage.warmup_seconds,
                stage.measurement_seconds
            ),
            Err(error) => {
                log::error!("Could not start automated benchmark scenario: {error}");
                if let Err(manifest_error) = self.benchmark_suite.abort(error) {
                    log::error!("Could not save the partial suite manifest: {manifest_error}");
                }
            }
        }
    }

    fn clear_benchmark_zombies(&mut self) {
        self.zombies.clear();
        self.render_positions.clear();
        self.simulation_accumulator = 0.0;
    }

    fn on_suite_scenario_completed(&mut self, window: &Window, report: BenchmarkReport) {
        // Every finished population is removed before the next one starts.
        // After the last scenario this leaves the game screen completely clear.
        self.clear_benchmark_zombies();
        match self.benchmark_suite.complete_scenario(report) {
            Ok(Some(manifest_path)) => {
                log::info!(
                    "Automated benchmark suite completed. Manifest saved to '{}'.",
                    manifest_path.display()
                );
            }
            Ok(None) => {
                log::info!("Benchmark scenario metrics embedded in the unified suite JSON.");
                if let Some(stage) = self.benchmark_suite.take_next_stage() {
                    self.start_suite_stage(window, stage);
                } else {
                    log::error!("The next automated benchmark scenario could not be scheduled.");
                    if let Err(error) = self
                        .benchmark_suite
                        .abort("Falha ao agendar o próximo cenário.")
                    {
                        log::error!("Could not save the partial suite manifest: {error}");
                    }
                }
            }
            Err(error) => {
                log::error!("Could not advance automated benchmark suite: {error}");
                if let Err(manifest_error) = self.benchmark_suite.abort(error) {
                    log::error!("Could not save the partial suite manifest: {manifest_error}");
                }
                self.clear_benchmark_zombies();
            }
        }
    }

    fn spawn_zombies(&mut self, requested: usize) -> Result<usize, String> {
        let required_render_capacity =
            self.zombies.len().checked_add(requested).ok_or_else(|| {
                "A quantidade informada excede a capacidade endereçável.".to_owned()
            })?;

        self.render_positions
            .try_reserve(required_render_capacity.saturating_sub(self.render_positions.len()))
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
            .try_reserve(requested)
            .map_err(|error| format!("Falha ao reservar memória para a renderização: {error}"))?;

        self.zombies
            .spawn_debug_zombies(self.player.position(), requested)
            .map_err(|error| format!("Memória insuficiente para criar os zumbis: {error}"))?;

        Ok(self.zombies.len())
    }

    fn handle_pause_action(&mut self, action: PauseMenuAction) {
        if self.render_benchmark.is_active() && matches!(action, PauseMenuAction::Spawn(_)) {
            self.pause_menu
                .set_message("SPAWN DESATIVADO DURANTE O BENCHMARK");
            log::warn!("Manual zombie spawning is disabled during a rendering benchmark.");
            return;
        }

        match action {
            PauseMenuAction::None => {}
            PauseMenuAction::RemoveAllStructures => {
                let removed = self.build_menu.remove_all_structures();
                for (kind, anchor) in removed {
                    for cell in kind.footprint_cells(anchor) {
                        self.zombies
                            .set_navigation_cell_blocked(cell.x, cell.y, false);
                    }
                }
                self.pause_menu
                    .set_message("TODAS AS ESTRUTURAS FORAM REMOVIDAS");
            }
            PauseMenuAction::ToggleFreeBuild => {
                let enabled = !self.build_menu.free_build();
                self.build_menu.set_free_build(enabled);
                self.pause_menu.set_message(if enabled {
                    "CONSTRUCAO GRATUITA: ATIVADA"
                } else {
                    "CONSTRUCAO GRATUITA: DESATIVADA"
                });
            }
            PauseMenuAction::PlayerSpeedUp => {
                self.player.set_speed(self.player.speed() + 20.0);
                self.pause_menu
                    .set_message(format!("VELOCIDADE DO PLAYER: {:.0}", self.player.speed()));
            }
            PauseMenuAction::PlayerSpeedDown => {
                self.player.set_speed(self.player.speed() - 20.0);
                self.pause_menu
                    .set_message(format!("VELOCIDADE DO PLAYER: {:.0}", self.player.speed()));
            }
            PauseMenuAction::SetPlayerHealth(value) => {
                self.player.set_health(value);
                self.pause_menu
                    .set_message(format!("VIDA DO PLAYER: {}", self.player.health()));
            }
            PauseMenuAction::SetPlayerSpeed(value) => {
                self.player.set_speed(value);
                self.pause_menu
                    .set_message(format!("VELOCIDADE DO PLAYER: {:.0}", self.player.speed()));
            }
            PauseMenuAction::SetStructureHealth(kind, value) => {
                self.build_menu.set_structure_health(kind, value);
                self.pause_menu
                    .set_message(format!("VIDA DE {}: {}", kind.label(), value));
            }
            PauseMenuAction::SetTurretDamage(value) => {
                self.build_menu.set_turret_damage(value);
                self.pause_menu.set_message(format!(
                    "DANO DA TORRETA: {}",
                    self.build_menu.turret_damage()
                ));
            }
            PauseMenuAction::SetTurretRate(value) => {
                self.build_menu.set_turret_attacks_per_second(value);
                self.pause_menu.set_message(format!(
                    "ATAQUES DA TORRETA/SEGUNDO: {:.1}",
                    self.build_menu.turret_attacks_per_second()
                ));
            }
            PauseMenuAction::TimeSpeedUp => {
                self.day_night
                    .set_speed_multiplier(self.day_night.speed_multiplier() + 0.25);
                self.pause_menu.set_message(format!(
                    "VELOCIDADE DO TEMPO: {:.2}X",
                    self.day_night.speed_multiplier()
                ));
            }
            PauseMenuAction::TimeSpeedDown => {
                self.day_night
                    .set_speed_multiplier(self.day_night.speed_multiplier() - 0.25);
                self.pause_menu.set_message(format!(
                    "VELOCIDADE DO TEMPO: {:.2}X",
                    self.day_night.speed_multiplier()
                ));
            }
            PauseMenuAction::ResourcesAdd => {
                self.resources.add(ResourceInventory {
                    wood: 100,
                    stone: 100,
                    iron: 100,
                    coal: 100,
                });
                self.pause_menu
                    .set_message("ADICIONADOS 100 DE CADA RECURSO");
            }
            PauseMenuAction::ResourcesSubtract => {
                self.resources.wood = self.resources.wood.saturating_sub(100);
                self.resources.stone = self.resources.stone.saturating_sub(100);
                self.resources.iron = self.resources.iron.saturating_sub(100);
                self.resources.coal = self.resources.coal.saturating_sub(100);
                self.pause_menu
                    .set_message("REMOVIDOS ATE 100 DE CADA RECURSO");
            }
            PauseMenuAction::SetHitbox(mode) => {
                let mut config = self.zombies.behavior_config();
                mode.apply(&mut config);
                self.zombies.set_behavior_config(config);
                self.pause_menu
                    .set_message(format!("HITBOX: {}", mode.label()));
            }
            PauseMenuAction::SetMovement(solver) => {
                let mut config = self.zombies.behavior_config();
                config.solver = solver;
                self.zombies.set_behavior_config(config);
                self.pause_menu
                    .set_message(format!("MOVIMENTACAO: {}", movement_solver_label(solver)));
            }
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
                if !self.build_menu.free_build() && !self.resources.can_afford(cost) {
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
                    if !self.build_menu.free_build() {
                        let spent = self.resources.try_spend(cost);
                        debug_assert!(
                            spent,
                            "resources changed between recipe check and deduction"
                        );
                    }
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
                if self.benchmark_suite.is_active() {
                    if self.render_benchmark.is_active() {
                        match self.render_benchmark.finish() {
                            Ok(_report) => {
                                log::info!(
                                    "Partial suite scenario capture stopped; completed scenarios remain in the suite manifest."
                                )
                            }
                            Err(error) => {
                                log::warn!("Could not save partial suite scenario: {error}")
                            }
                        }
                    }
                    match self
                        .benchmark_suite
                        .abort("O jogo foi fechado antes do fim da bateria.")
                    {
                        Ok(Some(path)) => log::info!(
                            "Partial benchmark suite manifest saved to '{}'.",
                            path.display()
                        ),
                        Ok(None) => {}
                        Err(error) => log::warn!("Could not save partial suite manifest: {error}"),
                    }
                } else if self.render_benchmark.is_active() {
                    match self.render_benchmark.finish() {
                        Ok(report) => match write_standalone_report(report) {
                            Ok(path) => log::info!(
                                "Partial rendering benchmark saved before exit to '{}'.",
                                path.display()
                            ),
                            Err(error) => log::warn!(
                                "Could not save the rendering benchmark before exit: {error}"
                            ),
                        },
                        Err(error) => log::warn!(
                            "Could not save the rendering benchmark before exit: {error}"
                        ),
                    }
                }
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

                    if (key == KeyCode::F8 || key == KeyCode::F9) && pressed && !event.repeat {
                        self.toggle_benchmark_suite(&window, key == KeyCode::F8);
                        return;
                    }

                    if self.benchmark_suite.is_active() {
                        return;
                    }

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

                    if (key == KeyCode::F6 || key == KeyCode::F7) && pressed && !event.repeat {
                        self.toggle_render_benchmark(&window, key == KeyCode::F7);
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
                            KeyCode::KeyZ if !self.render_benchmark.is_active() => match self.spawn_zombies(1_000) {
                                Ok(added) => log::info!(
                                    "Manual debug spawn: {added} zombies added; total: {} in {} hordes.",
                                    self.zombies.len(),
                                    self.zombies.horde_count()
                                ),
                                Err(error) => log::error!("Could not spawn debug wave: {error}"),
                            },
                            KeyCode::KeyX if !self.render_benchmark.is_active() => {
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
                if self.benchmark_suite.is_active() {
                    return;
                }
                let cursor = Vec2::new(position.x as f32, position.y as f32);
                self.pause_menu.set_cursor_position(cursor);
                self.build_menu.set_cursor_position(cursor);
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                if self.benchmark_suite.is_active() {
                    return;
                }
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
            } => {
                if !self.benchmark_suite.is_active() {
                    self.stop_manual_mining();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => {
                if !self.benchmark_suite.is_active() && !self.pause_menu.is_paused() {
                    let size = window.inner_size();
                    let viewport = Vec2::new(size.width as f32, size.height as f32);
                    let action = self.build_menu.right_click(viewport, &self.camera);
                    self.handle_build_menu_action(action);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if !self.benchmark_suite.is_active() && !self.pause_menu.is_paused() {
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
                let benchmark_active = self.render_benchmark.is_active();
                let suite_active = self.benchmark_suite.is_active();
                let benchmark_locked = benchmark_active || suite_active;
                let frame_started = benchmark_active.then(Instant::now);
                let now = Instant::now();
                // Keep both actual redraw intervals and clamped simulation delta:
                // the first diagnoses stutters; the second prevents large movement jumps.
                let elapsed_seconds = now.duration_since(self.last_frame).as_secs_f64();
                self.last_frame = now;
                self.performance.record_frame(now);

                let frame_delta = elapsed_seconds.min(0.05) as f32;
                let viewport_size = window.inner_size();
                let viewport = Vec2::new(viewport_size.width as f32, viewport_size.height as f32);
                let mut frame_sample = FrameSample {
                    frame_delta_ms: elapsed_seconds * 1_000.0,
                    fps_estimate: if elapsed_seconds > 0.0 {
                        1.0 / elapsed_seconds
                    } else {
                        0.0
                    },
                    width: viewport_size.width,
                    height: viewport_size.height,
                    paused: self.pause_menu.is_paused(),
                    ..FrameSample::default()
                };

                if !self.pause_menu.is_paused() {
                    let player_started = benchmark_active.then(Instant::now);
                    if self.benchmark_suite.is_preloading() {
                        let next_position = self
                            .benchmark_suite
                            .advance_preload_route(self.player.position(), frame_delta);
                        self.player.set_position(next_position);
                        self.preload_benchmark_chunks();
                        if self.benchmark_suite.is_settling() {
                            self.benchmark_suite
                                .set_preload_chunk_count(self.terrain.chunk_count());
                        }
                    } else if !suite_active {
                        self.player.update(self.input.direction(), frame_delta);
                    }
                    self.camera.follow(self.player.position());
                    frame_sample.player_camera_ms = elapsed_ms(player_started);

                    if self.benchmark_suite.is_settling() {
                        self.benchmark_suite.advance_settling(frame_delta);
                    }
                    if let Some(stage) = self.benchmark_suite.take_next_stage() {
                        self.start_suite_stage(&window, stage);
                    }

                    let clock_started = benchmark_active.then(Instant::now);
                    if !benchmark_locked {
                        self.day_night.update(elapsed_seconds as f32);
                        let night_groups = self.night_wave_director.update(
                            frame_delta,
                            self.day_night.period(),
                            self.player.position(),
                        );
                        for group in night_groups {
                            self.spawn_night_group(group);
                        }
                    }
                    frame_sample.day_night_and_spawn_director_ms = elapsed_ms(clock_started);

                    // Zombie AI runs at a fixed 20 Hz independently of render FPS.
                    // Each subsystem is timed separately without changing simulation order.
                    self.simulation_accumulator =
                        (self.simulation_accumulator + frame_delta).min(ZOMBIE_FIXED_STEP * 4.0);
                    let simulation_started = benchmark_active.then(Instant::now);
                    while self.simulation_accumulator >= ZOMBIE_FIXED_STEP {
                        frame_sample.simulation_steps += 1;

                        let mining_started = benchmark_active.then(Instant::now);
                        self.update_manual_mining(ZOMBIE_FIXED_STEP, viewport);
                        frame_sample.manual_mining_ms += elapsed_ms(mining_started);

                        let targets_started = benchmark_active.then(Instant::now);
                        self.zombies
                            .set_structure_targets(self.build_menu.zombie_attraction_targets());
                        frame_sample.structure_target_setup_ms += elapsed_ms(targets_started);

                        self.zombies
                            .update(ZOMBIE_FIXED_STEP, self.player.position());
                        let zombie_diagnostics = self.zombies.diagnostics();
                        frame_sample.zombie_update_ms += zombie_diagnostics.total_update_ms;
                        frame_sample.zombie_flow_field_ms += zombie_diagnostics.flow_field_ms;
                        frame_sample.zombie_hierarchical_routing_ms +=
                            zombie_diagnostics.route_planning_ms;
                        frame_sample.zombie_portal_flow_fields_ms +=
                            zombie_diagnostics.portal_flow_build_ms;
                        frame_sample.zombie_spatial_hash_ms += zombie_diagnostics.spatial_hash_ms;
                        frame_sample.zombie_steering_ms += zombie_diagnostics.steering_ms;
                        frame_sample.zombie_integration_ms += zombie_diagnostics.integration_ms;
                        frame_sample.zombie_collision_ms += zombie_diagnostics.collision_ms;

                        let mineradora_started = benchmark_active.then(Instant::now);
                        if !suite_active {
                            let mined = self
                                .build_menu
                                .update_mineradoras(ZOMBIE_FIXED_STEP, &self.terrain);
                            self.resources.add(mined);
                        }
                        frame_sample.mineradora_update_ms += elapsed_ms(mineradora_started);

                        let attacks_started = benchmark_active.then(Instant::now);
                        if !suite_active {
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
                        }
                        frame_sample.structure_attack_update_ms += elapsed_ms(attacks_started);

                        let turrets_started = benchmark_active.then(Instant::now);
                        if !suite_active {
                            self.build_menu
                                .update_turrets(ZOMBIE_FIXED_STEP, &mut self.zombies);
                        }
                        frame_sample.turret_update_ms += elapsed_ms(turrets_started);

                        self.simulation_accumulator -= ZOMBIE_FIXED_STEP;
                    }
                    frame_sample.simulation_total_ms = elapsed_ms(simulation_started);

                    let render_list_started = benchmark_active.then(Instant::now);
                    let half_view = self.camera.half_view_size(viewport);
                    // Keep a small margin so entering zombies are ready for the next frame.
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
                    frame_sample.render_list_build_ms = elapsed_ms(render_list_started);
                } else {
                    self.simulation_accumulator = 0.0;
                }

                let current_minute = self.day_night.time_of_day_minutes();
                let zombie_count = self.zombies.len();
                let benchmark_status = match (
                    self.benchmark_suite.status_text(),
                    self.render_benchmark.status_text(),
                ) {
                    (Some(suite), Some(capture)) => Some(format!("{suite} | {capture}")),
                    (Some(suite), None) => Some(suite),
                    (None, capture) => capture,
                };
                if self.last_title_minute != Some(current_minute)
                    || self.last_title_zombie_count != Some(zombie_count)
                    || self.last_title_benchmark_status != benchmark_status
                {
                    let title_started = benchmark_active.then(Instant::now);
                    let benchmark_suffix = benchmark_status
                        .as_deref()
                        .map(|status| format!(" | {status}"))
                        .unwrap_or_default();
                    window.set_title(&format!(
                        "Baluarte 2D | {} | {} | Zumbis: {} | E: construir | Z: +1000 | X: limpar | F6: completo | F7: rápido | F8: bateria rápida | F9: bateria completa{}",
                        self.day_night.time_string(),
                        self.day_night.period().label(),
                        zombie_count,
                        benchmark_suffix
                    ));
                    frame_sample.title_update_ms = elapsed_ms(title_started);
                    self.last_title_minute = Some(current_minute);
                    self.last_title_zombie_count = Some(zombie_count);
                    self.last_title_benchmark_status = benchmark_status;
                }

                let performance_snapshot = self.performance.snapshot();
                let render_metrics = if let Some(renderer) = self.renderer.as_mut() {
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
                        benchmark_active,
                    )
                } else {
                    RenderMetrics::default()
                };

                if benchmark_active {
                    frame_sample.frame_cpu_ms = elapsed_ms(frame_started);
                    frame_sample.render_cpu_total_ms = render_metrics.render_cpu_total_ms;
                    frame_sample.surface_acquire_ms = render_metrics.surface_acquire_ms;
                    frame_sample.terrain_build_ms = render_metrics.terrain_build_ms;
                    frame_sample.structures_build_ms = render_metrics.structures_build_ms;
                    frame_sample.zombie_instance_build_ms = render_metrics.zombie_instance_build_ms;
                    frame_sample.projectile_player_build_ms =
                        render_metrics.projectile_player_build_ms;
                    frame_sample.ui_build_ms = render_metrics.ui_build_ms;
                    frame_sample.buffer_upload_ms = render_metrics.buffer_upload_ms;
                    frame_sample.command_encode_submit_ms = render_metrics.command_encode_submit_ms;
                    frame_sample.present_call_ms = render_metrics.present_call_ms;
                    frame_sample.surface_status = render_metrics
                        .surface_status
                        .unwrap_or("not_rendered")
                        .to_owned();
                    frame_sample.gpu_timestamp_submission_skipped =
                        render_metrics.gpu_timestamp_submission_skipped;

                    frame_sample.zombie_population = self.zombies.len();
                    frame_sample.horde_count = self.zombies.horde_count();
                    frame_sample.spatial_bucket_count =
                        self.zombies.diagnostics().spatial_bucket_count;
                    frame_sample.visible_zombie_candidates = self.render_positions.len();
                    frame_sample.zombies_drawn = render_metrics.zombies_drawn;
                    frame_sample.loaded_terrain_chunks = self.terrain.chunk_count();
                    frame_sample.terrain_tiles_drawn = render_metrics.terrain_tiles_drawn;
                    frame_sample.terrain_grass_tiles = render_metrics.terrain_grass_tiles;
                    frame_sample.terrain_stone_tiles = render_metrics.terrain_stone_tiles;
                    frame_sample.terrain_iron_tiles = render_metrics.terrain_iron_tiles;
                    frame_sample.terrain_coal_tiles = render_metrics.terrain_coal_tiles;
                    frame_sample.terrain_water_tiles = render_metrics.terrain_water_tiles;
                    frame_sample.visible_walls = render_metrics.visible_walls;
                    frame_sample.visible_turrets = render_metrics.visible_turrets;
                    frame_sample.visible_alarms = render_metrics.visible_alarms;
                    frame_sample.visible_mineradoras = render_metrics.visible_mineradoras;
                    frame_sample.projectiles_drawn = render_metrics.projectiles_drawn;
                    frame_sample.player_drawn = render_metrics.player_drawn;
                    frame_sample.pause_menu_drawn = render_metrics.pause_menu_drawn;
                    frame_sample.build_menu_drawn = render_metrics.build_menu_drawn;
                    frame_sample.performance_hud_drawn = render_metrics.performance_hud_drawn;
                    frame_sample.resource_hud_drawn = render_metrics.resource_hud_drawn;
                    frame_sample.placed_structures = self.build_menu.structures().count();
                    frame_sample.active_projectiles = self.build_menu.projectiles().len();
                    frame_sample.total_vertices = render_metrics.total_vertices;
                    frame_sample.world_vertices = render_metrics.world_vertices;
                    frame_sample.ui_vertices = render_metrics.ui_vertices;
                    frame_sample.uploaded_vertex_bytes = render_metrics.uploaded_vertex_bytes;
                    frame_sample.uploaded_zombie_instance_bytes =
                        render_metrics.uploaded_zombie_instance_bytes;
                    frame_sample.draw_calls = render_metrics.draw_calls;
                    frame_sample.player_world = self.player.position().to_array();
                    frame_sample.camera_world = self.camera.position().to_array();
                    frame_sample.camera_zoom = self.camera.zoom();

                    if let Some(result) = self.render_benchmark.record_frame(
                        frame_sample,
                        performance_snapshot.system.as_ref(),
                        render_metrics.gpu_timing,
                    ) {
                        match result {
                            Ok(report) => {
                                if self.benchmark_suite.is_active() {
                                    self.on_suite_scenario_completed(&window, report);
                                } else {
                                    match write_standalone_report(report) {
                                        Ok(path) => log::info!(
                                            "Rendering benchmark completed and saved to '{}'.",
                                            path.display()
                                        ),
                                        Err(error) => log::error!(
                                            "Could not save rendering benchmark: {error}"
                                        ),
                                    }
                                }
                            }
                            Err(error) => {
                                log::error!("Rendering benchmark report failed: {error}");
                                if self.benchmark_suite.is_active() {
                                    if let Err(manifest_error) = self.benchmark_suite.abort(error) {
                                        log::error!("Could not save partial suite manifest: {manifest_error}");
                                    }
                                    self.clear_benchmark_zombies();
                                }
                            }
                        }
                    }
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

fn elapsed_ms(start: Option<Instant>) -> f64 {
    start.map_or(0.0, |started| started.elapsed().as_secs_f64() * 1_000.0)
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
