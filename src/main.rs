mod day_night;
mod game;
mod logging;
mod renderer;

use std::{sync::Arc, time::Instant};

use day_night::DayNightCycle;
use game::{Camera, Player, PlayerInput};
use renderer::Renderer;
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{Window, WindowId},
};

const WINDOW_WIDTH: u32 = 1280;
const WINDOW_HEIGHT: u32 = 720;

struct App {
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    player: Player,
    camera: Camera,
    input: PlayerInput,
    day_night: DayNightCycle,
    last_title_minute: Option<u32>,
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
            day_night: DayNightCycle::default(),
            last_title_minute: None,
            last_frame: Instant::now(),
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
                .with_title("Baluarte 2D | 08:00 | DIA | WASD mover | Scroll zoom")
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
        let Some(window) = self.window.as_ref() else {
            return;
        };

        if window.id() != window_id {
            return;
        }

        match event {
            WindowEvent::CloseRequested => {
                log::info!("Window close requested.");
                event_loop.exit();
            },
            WindowEvent::Resized(size) => {
                log::debug!("Window resized to {}x{}.", size.width, size.height);
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.resize(size);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(key) = event.physical_key {
                    let pressed = event.state == ElementState::Pressed;

                    if key == KeyCode::Escape && pressed {
                        event_loop.exit();
                        return;
                    }

                    self.input.set_key(key, pressed);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let amount = match delta {
                    MouseScrollDelta::LineDelta(_, vertical) => vertical,
                    MouseScrollDelta::PixelDelta(position) => position.y as f32 / 100.0,
                };
                self.camera.zoom_by(amount);
            }
            WindowEvent::Focused(false) => self.input.reset(),
            WindowEvent::Occluded(false) => window.request_redraw(),
            WindowEvent::RedrawRequested => {
                let now = Instant::now();
                // Avoid a large movement jump after a window drag, pause or debugger stop.
                let elapsed_seconds = now.duration_since(self.last_frame).as_secs_f32();
                self.last_frame = now;

                // Keep movement stable after a long frame, but let the world clock
                // account for the full elapsed time so the cycle is frame-rate independent.
                self.player
                    .update(self.input.direction(), elapsed_seconds.min(0.05));
                self.day_night.update(elapsed_seconds);
                self.camera.follow(self.player.position());

                let current_minute = self.day_night.time_of_day_minutes();
                if self.last_title_minute != Some(current_minute) {
                    window.set_title(&format!(
                        "Baluarte 2D | {} | {} | WASD mover | Scroll zoom",
                        self.day_night.time_string(),
                        self.day_night.period().label()
                    ));
                    self.last_title_minute = Some(current_minute);
                }

                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.render(&self.camera, &self.player, self.day_night.daylight_factor());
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
