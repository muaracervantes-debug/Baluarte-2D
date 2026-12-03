//! Minimal wgpu renderer for the debug tile grid and player placeholder.

use std::{borrow::Cow, mem::size_of, sync::Arc};

use baluarte_2d::CHUNK_SIZE;
use bytemuck::{Pod, Zeroable};
use glam::Vec2;
use winit::{dpi::PhysicalSize, window::Window};

use crate::game::{Camera, Player};

const WORLD_TILE_SIZE: f32 = 32.0;
const INITIAL_VERTEX_CAPACITY: usize = 4096;

const BACKGROUND: wgpu::Color = wgpu::Color {
    r: 0.055,
    g: 0.067,
    b: 0.075,
    a: 1.0,
};

const CELL_GRID_COLOR: [f32; 4] = [0.13, 0.16, 0.18, 1.0];
const CHUNK_GRID_COLOR: [f32; 4] = [0.24, 0.29, 0.32, 1.0];
const PLAYER_BORDER_COLOR: [f32; 4] = [0.035, 0.045, 0.05, 1.0];
const PLAYER_COLOR: [f32; 4] = [0.92, 0.12, 0.20, 1.0];

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 2],
    color: [f32; 4],
}

impl Vertex {
    fn new(position: Vec2, color: [f32; 4]) -> Self {
        Self {
            position: position.to_array(),
            color,
        }
    }
}

pub struct Renderer {
    _instance: wgpu::Instance,
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    vertex_buffer: wgpu::Buffer,
    vertex_capacity: usize,
}

impl Renderer {
    pub async fn new(window: Arc<Window>) -> Result<Self, String> {
        let window_size = window.inner_size();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance
            .create_surface(window.clone())
            .map_err(|error| format!("Could not create the window surface: {error}"))?;

        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::default(),
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .map_err(|error| format!("Could not find a suitable graphics adapter: {error}"))?;

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("Baluarte 2D device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::downlevel_defaults()
                    .using_resolution(adapter.limits()),
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                trace: wgpu::Trace::Off,
            })
            .await
            .map_err(|error| format!("Could not create the graphics device: {error}"))?;

        let config = surface
            .get_default_config(
                &adapter,
                window_size.width.max(1),
                window_size.height.max(1),
            )
            .ok_or_else(|| {
                "The graphics adapter does not support this window surface.".to_owned()
            })?;
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Baluarte 2D flat-color shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("shaders/world.wgsl"))),
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Baluarte 2D render pipeline layout"),
            bind_group_layouts: &[],
            immediate_size: 0,
        });

        let vertex_attributes = wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x4];
        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: size_of::<Vertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &vertex_attributes,
        };

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Baluarte 2D flat-color pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout)],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let vertex_capacity = INITIAL_VERTEX_CAPACITY;
        let vertex_buffer = create_vertex_buffer(&device, vertex_capacity);

        Ok(Self {
            _instance: instance,
            window,
            surface,
            device,
            queue,
            config,
            pipeline,
            vertex_buffer,
            vertex_capacity,
        })
    }

    pub fn resize(&mut self, size: PhysicalSize<u32>) {
        if size.width == 0 || size.height == 0 {
            return;
        }

        self.config.width = size.width;
        self.config.height = size.height;
        self.surface.configure(&self.device, &self.config);
    }

    pub fn render(&mut self, camera: &Camera, player: &Player) {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => frame,
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                drop(frame);
                self.surface.configure(&self.device, &self.config);
                return;
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return;
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                eprintln!("wgpu reported a surface validation error.");
                return;
            }
        };

        let viewport = Vec2::new(self.config.width as f32, self.config.height as f32);
        let vertices = build_world_vertices(camera, player, viewport);
        self.ensure_vertex_capacity(vertices.len());

        if !vertices.is_empty() {
            self.queue.write_buffer(
                &self.vertex_buffer,
                0,
                bytemuck::cast_slice(vertices.as_slice()),
            );
        }

        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Baluarte 2D frame encoder"),
            });

        {
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Baluarte 2D world render pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(BACKGROUND),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            render_pass.set_pipeline(&self.pipeline);
            render_pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
            render_pass.draw(0..vertices.len() as u32, 0..1);
        }

        self.queue.submit(Some(encoder.finish()));
        self.window.pre_present_notify();
        self.queue.present(frame);
    }

    fn ensure_vertex_capacity(&mut self, required: usize) {
        if required <= self.vertex_capacity {
            return;
        }

        self.vertex_capacity = required.next_power_of_two();
        self.vertex_buffer = create_vertex_buffer(&self.device, self.vertex_capacity);
    }
}

fn create_vertex_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Baluarte 2D dynamic world vertices"),
        size: (capacity * size_of::<Vertex>()) as wgpu::BufferAddress,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Builds a lightweight reference grid from the camera's visible world bounds,
/// then adds the player square. This grid visualizes cell/chunk spacing only;
/// it does not generate or populate terrain data.
fn build_world_vertices(camera: &Camera, player: &Player, viewport: Vec2) -> Vec<Vertex> {
    let half_view = camera.half_view_size(viewport);
    let min_world = camera.position() - half_view;
    let max_world = camera.position() + half_view;

    let first_x = (min_world.x / WORLD_TILE_SIZE).floor() as i64;
    let last_x = (max_world.x / WORLD_TILE_SIZE).ceil() as i64;
    let first_y = (min_world.y / WORLD_TILE_SIZE).floor() as i64;
    let last_y = (max_world.y / WORLD_TILE_SIZE).ceil() as i64;

    let mut vertices = Vec::with_capacity(1024);

    for tile_x in first_x..=last_x {
        let is_chunk_edge = tile_x.rem_euclid(CHUNK_SIZE as i64) == 0;
        let thickness_pixels = if is_chunk_edge { 1.6 } else { 0.65 };
        let thickness_world = thickness_pixels / camera.zoom();
        let x = tile_x as f32 * WORLD_TILE_SIZE;

        append_world_rect(
            &mut vertices,
            camera,
            viewport,
            Vec2::new(x, camera.position().y),
            Vec2::new(thickness_world, half_view.y * 2.0 + thickness_world),
            if is_chunk_edge {
                CHUNK_GRID_COLOR
            } else {
                CELL_GRID_COLOR
            },
        );
    }

    for tile_y in first_y..=last_y {
        let is_chunk_edge = tile_y.rem_euclid(CHUNK_SIZE as i64) == 0;
        let thickness_pixels = if is_chunk_edge { 1.6 } else { 0.65 };
        let thickness_world = thickness_pixels / camera.zoom();
        let y = tile_y as f32 * WORLD_TILE_SIZE;

        append_world_rect(
            &mut vertices,
            camera,
            viewport,
            Vec2::new(camera.position().x, y),
            Vec2::new(half_view.x * 2.0 + thickness_world, thickness_world),
            if is_chunk_edge {
                CHUNK_GRID_COLOR
            } else {
                CELL_GRID_COLOR
            },
        );
    }

    // A dark edge makes the temporary player marker stand out from the grid.
    append_world_rect(
        &mut vertices,
        camera,
        viewport,
        player.position(),
        Vec2::splat(player.size() + 3.0),
        PLAYER_BORDER_COLOR,
    );
    append_world_rect(
        &mut vertices,
        camera,
        viewport,
        player.position(),
        Vec2::splat(player.size()),
        PLAYER_COLOR,
    );

    vertices
}

fn append_world_rect(
    vertices: &mut Vec<Vertex>,
    camera: &Camera,
    viewport: Vec2,
    center: Vec2,
    size: Vec2,
    color: [f32; 4],
) {
    let half_size = size * 0.5;
    let min = camera.world_to_ndc(center - half_size, viewport);
    let max = camera.world_to_ndc(center + half_size, viewport);

    let bottom_left = Vertex::new(Vec2::new(min.x, min.y), color);
    let bottom_right = Vertex::new(Vec2::new(max.x, min.y), color);
    let top_right = Vertex::new(Vec2::new(max.x, max.y), color);
    let top_left = Vertex::new(Vec2::new(min.x, max.y), color);

    vertices.extend_from_slice(&[
        bottom_left,
        bottom_right,
        top_right,
        bottom_left,
        top_right,
        top_left,
    ]);
}
