//! Minimal wgpu renderer for the debug tile grid and player placeholder.

use std::{
    borrow::Cow,
    collections::HashMap,
    mem::size_of,
    sync::{mpsc, Arc},
    time::Instant,
};

use serde::Serialize;

use baluarte_2d::{ChunkCoord, Terrain, Tile, TileCoord, CHUNK_SIZE};
use bytemuck::{Pod, Zeroable};
use glam::Vec2;
use wgpu::util::DeviceExt;
use winit::{dpi::PhysicalSize, window::Window};

use crate::{
    build_menu::{BuildMenu, BuildMenuLayout, BuildingKind, GridCell, TURRET_PROJECTILE_SIZE},
    game::{Camera, Player},
    metrics::PerformanceSnapshot,
    pause_menu::{PauseMenu, PauseTab, UiRect},
    resources::ResourceInventory,
};

const WORLD_TILE_SIZE: f32 = 32.0;
const INITIAL_VERTEX_CAPACITY: usize = 4096;
const INITIAL_ZOMBIE_INSTANCE_CAPACITY: usize = 1024;

const NIGHT_BACKGROUND: [f32; 4] = [0.012, 0.035, 0.018, 1.0];
const TWILIGHT_BACKGROUND: [f32; 4] = [0.12, 0.22, 0.10, 1.0];
const DAY_BACKGROUND: [f32; 4] = [0.20, 0.42, 0.19, 1.0];

const NIGHT_CELL_GRID_COLOR: [f32; 4] = [0.035, 0.085, 0.045, 1.0];
const TWILIGHT_CELL_GRID_COLOR: [f32; 4] = [0.18, 0.30, 0.14, 1.0];
const DAY_CELL_GRID_COLOR: [f32; 4] = [0.25, 0.39, 0.20, 1.0];

const NIGHT_CHUNK_GRID_COLOR: [f32; 4] = [0.07, 0.15, 0.075, 1.0];
const TWILIGHT_CHUNK_GRID_COLOR: [f32; 4] = [0.25, 0.38, 0.17, 1.0];
const DAY_CHUNK_GRID_COLOR: [f32; 4] = [0.36, 0.53, 0.27, 1.0];
const PLAYER_BORDER_COLOR: [f32; 4] = [0.015, 0.035, 0.10, 1.0];
const PLAYER_COLOR: [f32; 4] = [0.12, 0.34, 0.96, 1.0];
const ZOMBIE_SIZE: f32 = 16.0;
const GPU_TIMESTAMP_RESULT_BYTES: u64 = 16;
const GPU_TIMESTAMP_READBACK_SLOTS: usize = 4;

#[derive(Debug, Clone, Serialize)]
pub struct GraphicsInfo {
    pub adapter_name: String,
    pub adapter_driver: String,
    pub adapter_driver_info: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub device_type: String,
    pub backend: String,
    pub surface_format: String,
    pub present_mode: String,
    pub desired_maximum_frame_latency: u32,
    pub max_buffer_size_bytes: u64,
    pub gpu_timestamp_queries_supported: bool,
    pub gpu_timestamp_period_ns: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct GpuTimingSample {
    pub source_frame_index: u64,
    pub render_pass_ms: f64,
}

#[derive(Debug, Clone, Default)]
pub struct RenderMetrics {
    pub render_cpu_total_ms: f64,
    pub surface_acquire_ms: f64,
    pub terrain_build_ms: f64,
    pub structures_build_ms: f64,
    pub zombie_instance_build_ms: f64,
    pub projectile_player_build_ms: f64,
    pub ui_build_ms: f64,
    pub buffer_upload_ms: f64,
    pub command_encode_submit_ms: f64,
    pub present_call_ms: f64,
    pub surface_status: Option<&'static str>,
    pub terrain_tiles_drawn: usize,
    pub terrain_grass_tiles: usize,
    pub terrain_stone_tiles: usize,
    pub terrain_iron_tiles: usize,
    pub terrain_coal_tiles: usize,
    pub terrain_water_tiles: usize,
    pub visible_walls: usize,
    pub visible_turrets: usize,
    pub visible_alarms: usize,
    pub visible_mineradoras: usize,
    pub projectiles_drawn: usize,
    pub player_drawn: bool,
    pub pause_menu_drawn: bool,
    pub build_menu_drawn: bool,
    pub performance_hud_drawn: bool,
    pub resource_hud_drawn: bool,
    pub zombie_candidates: usize,
    pub zombies_drawn: usize,
    pub total_vertices: usize,
    pub world_vertices: usize,
    pub ui_vertices: usize,
    pub uploaded_vertex_bytes: usize,
    pub uploaded_zombie_instance_bytes: usize,
    pub draw_calls: usize,
    pub gpu_timestamp_submission_skipped: bool,
    pub gpu_timing: Option<GpuTimingSample>,
}

struct GpuTimestampSlot {
    buffer: wgpu::Buffer,
    busy: bool,
    source_frame_index: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct ZombieInstance {
    center: [f32; 2],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct ZombieUniform {
    camera: [f32; 4],
    viewport: [f32; 4],
}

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

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct TerrainVertex {
    world_position: [f32; 2],
    tile_kind: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct TerrainUniform {
    camera: [f32; 4],
    viewport: [f32; 4],
    grass: [f32; 4],
    coal: [f32; 4],
    iron: [f32; 4],
    stone: [f32; 4],
    water: [f32; 4],
}

#[derive(Debug, Clone, Copy, Default)]
struct TerrainTileCounts {
    grass: usize,
    coal: usize,
    iron: usize,
    stone: usize,
    water: usize,
}

impl TerrainTileCounts {
    fn add_to_metrics(self, metrics: &mut RenderMetrics) {
        metrics.terrain_grass_tiles += self.grass;
        metrics.terrain_coal_tiles += self.coal;
        metrics.terrain_iron_tiles += self.iron;
        metrics.terrain_stone_tiles += self.stone;
        metrics.terrain_water_tiles += self.water;
    }
}

struct CachedTerrainChunk {
    vertex_buffer: wgpu::Buffer,
    vertex_count: u32,
    tile_kinds: Vec<u8>,
    revision: u64,
    last_used_frame: u64,
}

const MAX_TERRAIN_CHUNK_CACHE: usize = 128;

pub struct Renderer {
    _instance: wgpu::Instance,
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    terrain_pipeline: wgpu::RenderPipeline,
    terrain_bind_group: wgpu::BindGroup,
    terrain_uniform_buffer: wgpu::Buffer,
    terrain_chunk_cache: HashMap<ChunkCoord, CachedTerrainChunk>,
    visible_terrain_chunks: Vec<ChunkCoord>,
    terrain_cache_frame: u64,
    vertex_buffer: wgpu::Buffer,
    vertex_capacity: usize,
    vertices: Vec<Vertex>,
    zombie_pipeline: wgpu::RenderPipeline,
    zombie_bind_group: wgpu::BindGroup,
    zombie_uniform_buffer: wgpu::Buffer,
    zombie_quad_buffer: wgpu::Buffer,
    zombie_instance_buffer: wgpu::Buffer,
    zombie_instance_capacity: usize,
    zombie_instances: Vec<ZombieInstance>,
    graphics_info: GraphicsInfo,
    gpu_timestamp_query_set: Option<wgpu::QuerySet>,
    gpu_timestamp_resolve_buffer: Option<wgpu::Buffer>,
    gpu_timestamp_slots: Vec<GpuTimestampSlot>,
    gpu_timestamp_sender: mpsc::Sender<(usize, bool)>,
    gpu_timestamp_receiver: mpsc::Receiver<(usize, bool)>,
    gpu_timestamp_period_ns: f64,
    gpu_frame_index: u64,
}

impl Renderer {
    pub async fn new(window: Arc<Window>) -> Result<Self, String> {
        let window_size = window.inner_size();
        // Intel UHD on the affected machine exposes both Vulkan and Direct3D 12,
        // but the application log stops inside Vulkan device creation. Prefer DX12
        // on Windows to avoid entering the failing Vulkan driver path.
        let mut instance_descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        instance_descriptor.backends = if cfg!(target_os = "windows") {
            wgpu::Backends::DX12
        } else {
            wgpu::Backends::all()
        };
        log::info!(
            "Enabled graphics backends: {:?}",
            instance_descriptor.backends
        );
        let instance = wgpu::Instance::new(instance_descriptor);
        let surface = instance.create_surface(window.clone()).map_err(|error| {
            log::error!("Could not create the graphics surface: {error}");
            format!("Could not create the window surface: {error}")
        })?;

        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::default(),
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .map_err(|error| {
                log::error!("No compatible graphics adapter was found: {error}");
                format!("Could not find a suitable graphics adapter: {error}")
            })?;

        let adapter_info = adapter.get_info();
        log::info!(
            "Graphics adapter selected: '{}' (vendor: {}, device: {}, type: {:?}, backend: {:?}).",
            adapter_info.name,
            adapter_info.vendor,
            adapter_info.device,
            adapter_info.device_type,
            adapter_info.backend
        );

        let adapter_features = adapter.features();
        let gpu_timestamp_queries_supported =
            adapter_features.contains(wgpu::Features::TIMESTAMP_QUERY);
        let required_features = if gpu_timestamp_queries_supported {
            wgpu::Features::TIMESTAMP_QUERY
        } else {
            wgpu::Features::empty()
        };
        log::info!(
            "GPU timestamp queries: {}.",
            if gpu_timestamp_queries_supported {
                "available"
            } else {
                "unavailable"
            }
        );

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("Baluarte 2D device"),
                required_features,
                required_limits: wgpu::Limits::downlevel_defaults()
                    .using_resolution(adapter.limits()),
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                trace: wgpu::Trace::Off,
            })
            .await
            .map_err(|error| {
                log::error!("Could not create the graphics device: {error}");
                format!("Could not create the graphics device: {error}")
            })?;

        // Keep GPU validation/internal errors in the same file as startup errors and panics.
        device.on_uncaptured_error(Arc::new(|error| {
            log::error!("Uncaptured wgpu error: {error:?}");
        }));

        log::info!("GPU device and command queue created.");

        let mut config = surface
            .get_default_config(
                &adapter,
                window_size.width.max(1),
                window_size.height.max(1),
            )
            .ok_or_else(|| {
                log::error!("The graphics adapter does not support the requested window surface.");
                "The graphics adapter does not support this window surface.".to_owned()
            })?;

        // Mailbox/Immediate presentation can render continuously without waiting
        // for the monitor refresh, wasting GPU time when the scene is cheap.
        // Prefer FIFO (VSync) so redraws are paced by the display refresh instead
        // of relying on swapchain frame latency as an FPS limiter.
        let surface_capabilities = surface.get_capabilities(&adapter);
        if !surface_capabilities
            .present_modes
            .contains(&wgpu::PresentMode::Fifo)
        {
            log::error!("The graphics surface does not support FIFO presentation.");
            return Err(
                "The graphics surface does not support VSync (FIFO presentation).".to_owned(),
            );
        }
        config.present_mode = wgpu::PresentMode::Fifo;
        // This controls queued frames/input latency, not the FPS cap.
        config.desired_maximum_frame_latency = 2;
        log::info!(
            "Surface configured: {}x{}, format: {:?}, present mode: {:?}, desired maximum frame latency: {}.",
            config.width,
            config.height,
            config.format,
            config.present_mode,
            config.desired_maximum_frame_latency
        );
        surface.configure(&device, &config);

        let (gpu_timestamp_sender, gpu_timestamp_receiver) = mpsc::channel();
        let (gpu_timestamp_query_set, gpu_timestamp_resolve_buffer, gpu_timestamp_slots) =
            if gpu_timestamp_queries_supported {
                let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
                    label: Some("Baluarte 2D render-pass timestamps"),
                    ty: wgpu::QueryType::Timestamp,
                    count: 2,
                });
                let resolve_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Baluarte 2D timestamp resolve buffer"),
                    size: GPU_TIMESTAMP_RESULT_BYTES,
                    usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                });
                let slots = (0..GPU_TIMESTAMP_READBACK_SLOTS)
                    .map(|_| GpuTimestampSlot {
                        buffer: device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("Baluarte 2D timestamp readback slot"),
                            size: GPU_TIMESTAMP_RESULT_BYTES,
                            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        }),
                        busy: false,
                        source_frame_index: 0,
                    })
                    .collect();
                (Some(query_set), Some(resolve_buffer), slots)
            } else {
                (None, None, Vec::new())
            };
        let gpu_timestamp_period_ns = queue.get_timestamp_period() as f64;
        let graphics_info = GraphicsInfo {
            adapter_name: adapter_info.name.clone(),
            adapter_driver: adapter_info.driver.clone(),
            adapter_driver_info: adapter_info.driver_info.clone(),
            vendor_id: adapter_info.vendor,
            device_id: adapter_info.device,
            device_type: format!("{:?}", adapter_info.device_type),
            backend: format!("{:?}", adapter_info.backend),
            surface_format: format!("{:?}", config.format),
            present_mode: format!("{:?}", config.present_mode),
            desired_maximum_frame_latency: config.desired_maximum_frame_latency,
            max_buffer_size_bytes: adapter.limits().max_buffer_size,
            gpu_timestamp_queries_supported,
            gpu_timestamp_period_ns: gpu_timestamp_queries_supported
                .then_some(gpu_timestamp_period_ns),
        };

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

        // Static terrain meshes stay in GPU memory. Camera and day/night palette
        // changes are supplied through one small uniform buffer each frame.
        let terrain_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Baluarte 2D cached terrain shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(
                r#"
struct TerrainUniforms {
    camera: vec4<f32>,
    viewport: vec4<f32>,
    grass: vec4<f32>,
    coal: vec4<f32>,
    iron: vec4<f32>,
    stone: vec4<f32>,
    water: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> uniforms: TerrainUniforms;

struct VertexInput {
    @location(0) world_position: vec2<f32>,
    @location(1) tile_kind: u32,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) @interpolate(flat) tile_kind: u32,
};

@vertex
fn vs_main(input: VertexInput) -> VertexOutput {
    var output: VertexOutput;
    let ndc = (input.world_position - uniforms.camera.xy)
        * uniforms.camera.z * 2.0 / uniforms.viewport.xy;
    output.clip_position = vec4<f32>(ndc, 0.0, 1.0);
    output.tile_kind = input.tile_kind;
    return output;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    switch input.tile_kind {
        case 0u: { return uniforms.grass; }
        case 1u: { return uniforms.coal; }
        case 2u: { return uniforms.iron; }
        case 3u: { return uniforms.stone; }
        case 4u: { return uniforms.water; }
        default: { return uniforms.grass; }
    }
}
"#,
            )),
        });
        let terrain_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Baluarte 2D terrain uniform layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });
        let terrain_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Baluarte 2D cached terrain pipeline layout"),
                bind_group_layouts: &[Some(&terrain_bind_group_layout)],
                immediate_size: 0,
            });
        let terrain_vertex_attributes = wgpu::vertex_attr_array![0 => Float32x2, 1 => Uint32];
        let terrain_vertex_layout = wgpu::VertexBufferLayout {
            array_stride: size_of::<TerrainVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &terrain_vertex_attributes,
        };
        let terrain_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Baluarte 2D cached terrain pipeline"),
            layout: Some(&terrain_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &terrain_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(terrain_vertex_layout)],
            },
            fragment: Some(wgpu::FragmentState {
                module: &terrain_shader,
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
        let initial_terrain_uniform = TerrainUniform {
            camera: [0.0, 0.0, 1.0, 0.0],
            viewport: [1.0, 1.0, 0.0, 0.0],
            grass: [0.22, 0.46, 0.19, 1.0],
            coal: [0.24, 0.25, 0.25, 1.0],
            iron: [0.67, 0.69, 0.70, 1.0],
            stone: [0.52, 0.54, 0.56, 1.0],
            water: [0.08, 0.35, 0.62, 1.0],
        };
        let terrain_uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Baluarte 2D terrain camera and lighting uniforms"),
            contents: bytemuck::bytes_of(&initial_terrain_uniform),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let terrain_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Baluarte 2D terrain uniform bind group"),
            layout: &terrain_bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: terrain_uniform_buffer.as_entire_binding(),
            }],
        });

        let vertex_capacity = INITIAL_VERTEX_CAPACITY;
        let vertex_buffer = create_vertex_buffer(&device, vertex_capacity);

        // Zombies share one quad whose NDC size is updated with a tiny 48-byte
        // upload when the camera/viewport changes. Per-zombie instances contain
        // only the center position; size and color are shared by the whole batch.
        let zombie_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Baluarte 2D world-space zombie instancing shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(
                r#"
struct ZombieUniforms {
    camera: vec4<f32>,
    viewport: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> uniforms: ZombieUniforms;

struct VertexInput {
    @location(0) local_position: vec2<f32>,
    @location(1) center: vec2<f32>,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_main(input: VertexInput) -> VertexOutput {
    var output: VertexOutput;
    let world_position = input.center + input.local_position;
    let ndc = (world_position - uniforms.camera.xy)
        * uniforms.camera.z * 2.0 / uniforms.viewport.xy;
    output.clip_position = vec4<f32>(ndc, 0.0, 1.0);
    output.color = vec4<f32>(0.86, 0.055, 0.075, 1.0);
    return output;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    return input.color;
}
"#,
            )),
        });
        let zombie_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Baluarte 2D zombie camera uniform layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });
        let zombie_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Baluarte 2D zombie instancing pipeline layout"),
                bind_group_layouts: &[Some(&zombie_bind_group_layout)],
                immediate_size: 0,
            });
        let quad_attributes = wgpu::vertex_attr_array![0 => Float32x2];
        let quad_layout = wgpu::VertexBufferLayout {
            array_stride: size_of::<[f32; 2]>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &quad_attributes,
        };
        let instance_attributes = wgpu::vertex_attr_array![1 => Float32x2];
        let instance_layout = wgpu::VertexBufferLayout {
            array_stride: size_of::<ZombieInstance>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &instance_attributes,
        };
        let zombie_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Baluarte 2D zombie instancing pipeline"),
            layout: Some(&zombie_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &zombie_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(quad_layout), Some(instance_layout)],
            },
            fragment: Some(wgpu::FragmentState {
                module: &zombie_shader,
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

        // Immutable quad in world units. The camera transform is evaluated
        // by the vertex shader for all zombie instances.
        let zombie_quad: [[f32; 2]; 6] = [
            [-ZOMBIE_SIZE * 0.5, -ZOMBIE_SIZE * 0.5],
            [ZOMBIE_SIZE * 0.5, -ZOMBIE_SIZE * 0.5],
            [ZOMBIE_SIZE * 0.5, ZOMBIE_SIZE * 0.5],
            [-ZOMBIE_SIZE * 0.5, -ZOMBIE_SIZE * 0.5],
            [ZOMBIE_SIZE * 0.5, ZOMBIE_SIZE * 0.5],
            [-ZOMBIE_SIZE * 0.5, ZOMBIE_SIZE * 0.5],
        ];
        let zombie_quad_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Baluarte 2D immutable world-space zombie quad"),
            contents: bytemuck::cast_slice(&zombie_quad),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let initial_zombie_uniform = ZombieUniform {
            camera: [0.0, 0.0, 1.0, 0.0],
            viewport: [1.0, 1.0, 0.0, 0.0],
        };
        let zombie_uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Baluarte 2D zombie camera uniforms"),
            contents: bytemuck::bytes_of(&initial_zombie_uniform),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let zombie_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Baluarte 2D zombie camera bind group"),
            layout: &zombie_bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: zombie_uniform_buffer.as_entire_binding(),
            }],
        });
        let zombie_instance_capacity = INITIAL_ZOMBIE_INSTANCE_CAPACITY;
        let zombie_instance_buffer =
            create_zombie_instance_buffer(&device, zombie_instance_capacity);

        Ok(Self {
            _instance: instance,
            window,
            surface,
            device,
            queue,
            config,
            pipeline,
            terrain_pipeline,
            terrain_bind_group,
            terrain_uniform_buffer,
            terrain_chunk_cache: HashMap::new(),
            visible_terrain_chunks: Vec::new(),
            terrain_cache_frame: 0,
            vertex_buffer,
            vertex_capacity,
            vertices: Vec::with_capacity(INITIAL_VERTEX_CAPACITY),
            zombie_pipeline,
            zombie_bind_group,
            zombie_uniform_buffer,
            zombie_quad_buffer,
            zombie_instance_buffer,
            zombie_instance_capacity,
            zombie_instances: Vec::with_capacity(INITIAL_ZOMBIE_INSTANCE_CAPACITY),
            graphics_info,
            gpu_timestamp_query_set,
            gpu_timestamp_resolve_buffer,
            gpu_timestamp_slots,
            gpu_timestamp_sender,
            gpu_timestamp_receiver,
            gpu_timestamp_period_ns,
            gpu_frame_index: 0,
        })
    }

    pub fn graphics_info(&self) -> GraphicsInfo {
        self.graphics_info.clone()
    }

    fn collect_gpu_timestamp(&mut self) -> Option<GpuTimingSample> {
        if self.gpu_timestamp_query_set.is_none() {
            return None;
        }

        // Poll is deliberately non-blocking. The readback from a previous frame
        // is consumed only when the driver says its staging buffer is ready.
        let _ = self.device.poll(wgpu::PollType::Poll);
        let mut latest = None;
        while let Ok((slot_index, succeeded)) = self.gpu_timestamp_receiver.try_recv() {
            let Some(slot) = self.gpu_timestamp_slots.get_mut(slot_index) else {
                continue;
            };
            if succeeded {
                if let Ok(mapped) = slot.buffer.slice(..).get_mapped_range() {
                    let timestamps: &[u64] = bytemuck::cast_slice(&mapped);
                    if timestamps.len() >= 2 {
                        let ticks = timestamps[1].wrapping_sub(timestamps[0]);
                        latest = Some(GpuTimingSample {
                            source_frame_index: slot.source_frame_index,
                            render_pass_ms: ticks as f64 * self.gpu_timestamp_period_ns
                                / 1_000_000.0,
                        });
                    }
                    drop(mapped);
                    slot.buffer.unmap();
                }
            }
            slot.busy = false;
        }
        latest
    }

    pub fn resize(&mut self, size: PhysicalSize<u32>) {
        if size.width == 0 || size.height == 0 {
            return;
        }

        self.config.width = size.width;
        self.config.height = size.height;
        self.surface.configure(&self.device, &self.config);
    }

    pub fn render(
        &mut self,
        camera: &Camera,
        player: &Player,
        zombie_positions: &[Vec2],
        zombie_count: usize,
        daylight_factor: f32,
        performance: &PerformanceSnapshot,
        pause_menu: Option<&PauseMenu>,
        build_menu: &BuildMenu,
        resources: &ResourceInventory,
        terrain: &Terrain,
        capture_metrics: bool,
    ) -> RenderMetrics {
        let render_started = capture_metrics.then(Instant::now);
        let mut metrics = RenderMetrics {
            surface_status: Some("not_acquired"),
            ..RenderMetrics::default()
        };
        // Timestamp queries run only while a benchmark is being captured. Drain
        // pending asynchronous readbacks after capture stops so slots are reusable.
        if capture_metrics || self.gpu_timestamp_slots.iter().any(|slot| slot.busy) {
            metrics.gpu_timing = self.collect_gpu_timestamp();
        }

        let acquire_started = capture_metrics.then(Instant::now);
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => {
                metrics.surface_status = Some("success");
                frame
            }
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                drop(frame);
                self.surface.configure(&self.device, &self.config);
                metrics.surface_status = Some("suboptimal_reconfigured");
                metrics.surface_acquire_ms = elapsed_ms(acquire_started);
                metrics.render_cpu_total_ms = elapsed_ms(render_started);
                return metrics;
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                metrics.surface_status = Some("outdated_or_lost_reconfigured");
                metrics.surface_acquire_ms = elapsed_ms(acquire_started);
                metrics.render_cpu_total_ms = elapsed_ms(render_started);
                return metrics;
            }
            wgpu::CurrentSurfaceTexture::Timeout => {
                metrics.surface_status = Some("timeout");
                metrics.surface_acquire_ms = elapsed_ms(acquire_started);
                metrics.render_cpu_total_ms = elapsed_ms(render_started);
                return metrics;
            }
            wgpu::CurrentSurfaceTexture::Occluded => {
                metrics.surface_status = Some("occluded");
                metrics.surface_acquire_ms = elapsed_ms(acquire_started);
                metrics.render_cpu_total_ms = elapsed_ms(render_started);
                return metrics;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                log::error!(
                    "wgpu reported a surface validation error while acquiring the next frame."
                );
                metrics.surface_status = Some("validation_error");
                metrics.surface_acquire_ms = elapsed_ms(acquire_started);
                metrics.render_cpu_total_ms = elapsed_ms(render_started);
                return metrics;
            }
        };
        metrics.surface_acquire_ms = elapsed_ms(acquire_started);

        let viewport = Vec2::new(self.config.width as f32, self.config.height as f32);
        let lighting = WorldLighting::from_daylight(daylight_factor);
        self.vertices.clear();
        self.zombie_instances.clear();
        self.visible_terrain_chunks.clear();

        let world_vertex_count;
        let terrain_vertex_count;
        if let Some(menu) = pause_menu {
            terrain_vertex_count = 0;
            let ui_started = capture_metrics.then(Instant::now);
            append_pause_menu(
                &mut self.vertices,
                viewport,
                zombie_count,
                menu,
                player,
                build_menu,
            );
            metrics.pause_menu_drawn = true;
            metrics.ui_build_ms = elapsed_ms(ui_started);
            world_vertex_count = 0;
        } else {
            let terrain_started = capture_metrics.then(Instant::now);
            terrain_vertex_count =
                self.prepare_terrain_chunks(camera, viewport, terrain, &mut metrics);
            metrics.terrain_tiles_drawn =
                build_world_vertices(&mut self.vertices, camera, viewport, lighting);
            metrics.terrain_build_ms = elapsed_ms(terrain_started);

            let structures_started = capture_metrics.then(Instant::now);
            append_placed_structures(
                &mut self.vertices,
                camera,
                viewport,
                build_menu,
                &mut metrics,
            );
            if let Some((kind, anchor)) = build_menu.preview(viewport, camera) {
                append_structure_preview(&mut self.vertices, camera, viewport, kind, anchor);
            }
            metrics.structures_build_ms = elapsed_ms(structures_started);

            let zombie_started = capture_metrics.then(Instant::now);
            metrics.zombie_candidates = zombie_positions.len();
            build_zombie_instances(
                &mut self.zombie_instances,
                camera,
                zombie_positions,
                viewport,
            );
            metrics.zombies_drawn = self.zombie_instances.len();
            metrics.zombie_instance_build_ms = elapsed_ms(zombie_started);

            let overlay_world_started = capture_metrics.then(Instant::now);
            let half_view = camera.half_view_size(viewport);
            let min_world = camera.position() - half_view;
            let max_world = camera.position() + half_view;
            for projectile in build_menu.projectiles() {
                let position = projectile.position;
                if position.x < min_world.x - TURRET_PROJECTILE_SIZE
                    || position.x > max_world.x + TURRET_PROJECTILE_SIZE
                    || position.y < min_world.y - TURRET_PROJECTILE_SIZE
                    || position.y > max_world.y + TURRET_PROJECTILE_SIZE
                {
                    continue;
                }
                append_world_rect(
                    &mut self.vertices,
                    camera,
                    viewport,
                    position,
                    Vec2::splat(TURRET_PROJECTILE_SIZE + 2.0),
                    [0.20, 0.075, 0.015, 1.0],
                );
                append_world_rect(
                    &mut self.vertices,
                    camera,
                    viewport,
                    position,
                    Vec2::splat(TURRET_PROJECTILE_SIZE),
                    [1.0, 0.68, 0.12, 1.0],
                );
                metrics.projectiles_drawn += 1;
            }
            append_player_marker(&mut self.vertices, camera, player, viewport);
            metrics.player_drawn = true;
            if build_menu.is_placing_structure() {
                append_build_hint(&mut self.vertices, viewport);
            }
            metrics.projectile_player_build_ms = elapsed_ms(overlay_world_started);
            world_vertex_count = self.vertices.len();
        }

        let ui_started = capture_metrics.then(Instant::now);
        if pause_menu.is_none() {
            append_performance_hud(&mut self.vertices, viewport, performance);
            append_resource_hud(&mut self.vertices, viewport, resources);
            metrics.performance_hud_drawn = true;
            metrics.resource_hud_drawn = true;
            if build_menu.is_open() {
                append_build_menu(&mut self.vertices, viewport, build_menu, resources);
                metrics.build_menu_drawn = true;
            }
        }
        metrics.ui_build_ms += elapsed_ms(ui_started);

        let required_vertices = self.vertices.len();
        self.ensure_vertex_capacity(required_vertices);
        self.ensure_zombie_instance_capacity(self.zombie_instances.len());

        let terrain_uniform = TerrainUniform {
            camera: [camera.position().x, camera.position().y, camera.zoom(), 0.0],
            viewport: [viewport.x.max(1.0), viewport.y.max(1.0), 0.0, 0.0],
            grass: lighting.grass,
            coal: lighting.coal,
            iron: lighting.iron,
            stone: lighting.stone,
            water: lighting.water,
        };
        self.queue.write_buffer(
            &self.terrain_uniform_buffer,
            0,
            bytemuck::bytes_of(&terrain_uniform),
        );

        let upload_started = capture_metrics.then(Instant::now);
        if required_vertices > 0 {
            self.queue.write_buffer(
                &self.vertex_buffer,
                0,
                bytemuck::cast_slice(self.vertices.as_slice()),
            );
        }
        if !self.zombie_instances.is_empty() {
            let zombie_uniform = ZombieUniform {
                camera: [camera.position().x, camera.position().y, camera.zoom(), 0.0],
                viewport: [viewport.x.max(1.0), viewport.y.max(1.0), 0.0, 0.0],
            };
            self.queue.write_buffer(
                &self.zombie_uniform_buffer,
                0,
                bytemuck::bytes_of(&zombie_uniform),
            );
            self.queue.write_buffer(
                &self.zombie_instance_buffer,
                0,
                bytemuck::cast_slice(self.zombie_instances.as_slice()),
            );
        }
        metrics.uploaded_vertex_bytes = required_vertices * size_of::<Vertex>();
        metrics.uploaded_zombie_instance_bytes =
            self.zombie_instances.len() * size_of::<ZombieInstance>();
        metrics.buffer_upload_ms = elapsed_ms(upload_started);
        metrics.world_vertices = world_vertex_count + terrain_vertex_count;
        metrics.ui_vertices = required_vertices.saturating_sub(world_vertex_count);
        metrics.total_vertices = required_vertices + terrain_vertex_count;

        let timestamp_slot_index = if capture_metrics && self.gpu_timestamp_query_set.is_some() {
            self.gpu_timestamp_slots.iter().position(|slot| !slot.busy)
        } else {
            None
        };
        metrics.gpu_timestamp_submission_skipped = capture_metrics
            && self.graphics_info.gpu_timestamp_queries_supported
            && timestamp_slot_index.is_none();

        let encode_started = capture_metrics.then(Instant::now);
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Baluarte 2D frame encoder"),
            });

        {
            let timestamp_writes = timestamp_slot_index.and_then(|_| {
                self.gpu_timestamp_query_set.as_ref().map(|query_set| {
                    wgpu::RenderPassTimestampWrites {
                        query_set,
                        beginning_of_pass_write_index: Some(0),
                        end_of_pass_write_index: Some(1),
                    }
                })
            });
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Baluarte 2D world render pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: lighting.background[0] as f64,
                            g: lighting.background[1] as f64,
                            b: lighting.background[2] as f64,
                            a: lighting.background[3] as f64,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            if !self.visible_terrain_chunks.is_empty() {
                render_pass.set_pipeline(&self.terrain_pipeline);
                render_pass.set_bind_group(0, &self.terrain_bind_group, &[]);
                for coord in &self.visible_terrain_chunks {
                    if let Some(chunk) = self.terrain_chunk_cache.get(coord) {
                        render_pass.set_vertex_buffer(0, chunk.vertex_buffer.slice(..));
                        render_pass.draw(0..chunk.vertex_count, 0..1);
                        metrics.draw_calls += 1;
                    }
                }
            }

            render_pass.set_pipeline(&self.pipeline);
            render_pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
            if world_vertex_count > 0 {
                render_pass.draw(0..world_vertex_count as u32, 0..1);
                metrics.draw_calls += 1;
            }

            if !self.zombie_instances.is_empty() {
                render_pass.set_pipeline(&self.zombie_pipeline);
                render_pass.set_bind_group(0, &self.zombie_bind_group, &[]);
                render_pass.set_vertex_buffer(0, self.zombie_quad_buffer.slice(..));
                render_pass.set_vertex_buffer(1, self.zombie_instance_buffer.slice(..));
                render_pass.draw(0..6, 0..self.zombie_instances.len() as u32);
                metrics.draw_calls += 1;
                render_pass.set_pipeline(&self.pipeline);
                render_pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
            }

            if world_vertex_count < self.vertices.len() {
                render_pass.draw(world_vertex_count as u32..self.vertices.len() as u32, 0..1);
                metrics.draw_calls += 1;
            }
        }

        if let Some(slot_index) = timestamp_slot_index {
            if let (Some(query_set), Some(resolve_buffer)) = (
                self.gpu_timestamp_query_set.as_ref(),
                self.gpu_timestamp_resolve_buffer.as_ref(),
            ) {
                encoder.resolve_query_set(query_set, 0..2, resolve_buffer, 0);
                encoder.copy_buffer_to_buffer(
                    resolve_buffer,
                    0,
                    &self.gpu_timestamp_slots[slot_index].buffer,
                    0,
                    GPU_TIMESTAMP_RESULT_BYTES,
                );
            }
        }

        self.queue.submit(Some(encoder.finish()));
        metrics.command_encode_submit_ms = elapsed_ms(encode_started);

        if let Some(slot_index) = timestamp_slot_index {
            let slot = &mut self.gpu_timestamp_slots[slot_index];
            slot.busy = true;
            slot.source_frame_index = self.gpu_frame_index;
            let sender = self.gpu_timestamp_sender.clone();
            slot.buffer
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    let _ = sender.send((slot_index, result.is_ok()));
                });
        }
        self.gpu_frame_index = self.gpu_frame_index.wrapping_add(1);

        let present_started = capture_metrics.then(Instant::now);
        self.window.pre_present_notify();
        self.queue.present(frame);
        metrics.present_call_ms = elapsed_ms(present_started);
        metrics.render_cpu_total_ms = elapsed_ms(render_started);
        metrics
    }

    fn prepare_terrain_chunks(
        &mut self,
        camera: &Camera,
        viewport: Vec2,
        terrain: &Terrain,
        metrics: &mut RenderMetrics,
    ) -> usize {
        let half_view = camera.half_view_size(viewport);
        let min_world = camera.position() - half_view;
        let max_world = camera.position() + half_view;
        let first_tile_x = (min_world.x / WORLD_TILE_SIZE).floor() as i64;
        let last_tile_x = (max_world.x / WORLD_TILE_SIZE).ceil() as i64;
        let first_tile_y = (min_world.y / WORLD_TILE_SIZE).floor() as i64;
        let last_tile_y = (max_world.y / WORLD_TILE_SIZE).ceil() as i64;

        if last_tile_x <= first_tile_x || last_tile_y <= first_tile_y {
            return 0;
        }

        let first_chunk_x = first_tile_x.div_euclid(CHUNK_SIZE as i64);
        let last_chunk_x = (last_tile_x - 1).div_euclid(CHUNK_SIZE as i64);
        let first_chunk_y = first_tile_y.div_euclid(CHUNK_SIZE as i64);
        let last_chunk_y = (last_tile_y - 1).div_euclid(CHUNK_SIZE as i64);
        let frame = self.terrain_cache_frame;
        let mut visible_vertex_count = 0usize;

        for chunk_y in first_chunk_y..=last_chunk_y {
            for chunk_x in first_chunk_x..=last_chunk_x {
                if chunk_x < i32::MIN as i64
                    || chunk_x > i32::MAX as i64
                    || chunk_y < i32::MIN as i64
                    || chunk_y > i32::MAX as i64
                {
                    continue;
                }

                let coord = ChunkCoord::new(chunk_x as i32, chunk_y as i32);
                let revision = terrain.get_chunk(coord).map_or(0, |chunk| chunk.revision());
                let needs_rebuild = self
                    .terrain_chunk_cache
                    .get(&coord)
                    .map_or(true, |cached| cached.revision != revision);

                if needs_rebuild {
                    let (vertices, tile_kinds) = build_terrain_chunk_mesh(terrain, coord);
                    let vertex_buffer =
                        self.device
                            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                label: Some("Baluarte 2D immutable terrain chunk mesh"),
                                contents: bytemuck::cast_slice(vertices.as_slice()),
                                usage: wgpu::BufferUsages::VERTEX,
                            });
                    let cached = CachedTerrainChunk {
                        vertex_buffer,
                        vertex_count: vertices.len() as u32,
                        tile_kinds,
                        revision,
                        last_used_frame: frame,
                    };
                    self.terrain_chunk_cache.insert(coord, cached);
                }

                if let Some(cached) = self.terrain_chunk_cache.get_mut(&coord) {
                    cached.last_used_frame = frame;
                    visible_vertex_count += cached.vertex_count as usize;
                    self.visible_terrain_chunks.push(coord);

                    // Count only cells inside the viewport for comparable
                    // benchmark metrics; the GPU mesh covers the complete chunk.
                    let chunk_origin_x = chunk_x * CHUNK_SIZE as i64;
                    let chunk_origin_y = chunk_y * CHUNK_SIZE as i64;
                    let visible_min_x = first_tile_x.max(chunk_origin_x);
                    let visible_max_x = last_tile_x.min(chunk_origin_x + CHUNK_SIZE as i64);
                    let visible_min_y = first_tile_y.max(chunk_origin_y);
                    let visible_max_y = last_tile_y.min(chunk_origin_y + CHUNK_SIZE as i64);

                    let mut counts = TerrainTileCounts::default();
                    for tile_y in visible_min_y..visible_max_y {
                        for tile_x in visible_min_x..visible_max_x {
                            let local_x = (tile_x - chunk_origin_x) as usize;
                            let local_y = (tile_y - chunk_origin_y) as usize;
                            let index = local_x + local_y * CHUNK_SIZE as usize;
                            match cached.tile_kinds[index] {
                                0 => counts.grass += 1,
                                1 => counts.coal += 1,
                                2 => counts.iron += 1,
                                3 => counts.stone += 1,
                                4 => counts.water += 1,
                                _ => {}
                            }
                        }
                    }
                    counts.add_to_metrics(metrics);
                }
            }
        }

        self.terrain_cache_frame = self.terrain_cache_frame.wrapping_add(1);

        // Keep GPU memory bounded, but never evict a chunk currently in view.
        if self.terrain_chunk_cache.len() > MAX_TERRAIN_CHUNK_CACHE {
            let mut eviction_candidates: Vec<(ChunkCoord, u64)> = self
                .terrain_chunk_cache
                .iter()
                .filter(|(_, chunk)| chunk.last_used_frame != frame)
                .map(|(coord, chunk)| (*coord, chunk.last_used_frame))
                .collect();
            eviction_candidates.sort_unstable_by_key(|(_, last_used)| *last_used);
            for (coord, _) in eviction_candidates {
                if self.terrain_chunk_cache.len() <= MAX_TERRAIN_CHUNK_CACHE {
                    break;
                }
                self.terrain_chunk_cache.remove(&coord);
            }
        }

        visible_vertex_count
    }

    fn ensure_vertex_capacity(&mut self, required: usize) {
        if required <= self.vertex_capacity {
            return;
        }

        self.vertex_capacity = required.next_power_of_two();
        self.vertex_buffer = create_vertex_buffer(&self.device, self.vertex_capacity);
    }

    fn ensure_zombie_instance_capacity(&mut self, required: usize) {
        if required <= self.zombie_instance_capacity {
            return;
        }

        self.zombie_instance_capacity = required.next_power_of_two();
        self.zombie_instance_buffer =
            create_zombie_instance_buffer(&self.device, self.zombie_instance_capacity);
    }
}

fn elapsed_ms(start: Option<Instant>) -> f64 {
    start.map_or(0.0, |started| started.elapsed().as_secs_f64() * 1_000.0)
}

fn create_vertex_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Baluarte 2D dynamic world vertices"),
        size: (capacity * size_of::<Vertex>()) as wgpu::BufferAddress,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn create_zombie_instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Baluarte 2D dynamic zombie instances"),
        size: (capacity * size_of::<ZombieInstance>()) as wgpu::BufferAddress,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn build_terrain_chunk_mesh(terrain: &Terrain, coord: ChunkCoord) -> (Vec<TerrainVertex>, Vec<u8>) {
    let chunk_tile_count = (CHUNK_SIZE * CHUNK_SIZE) as usize;
    let mut vertices = Vec::with_capacity(chunk_tile_count * 6);
    let mut tile_kinds = Vec::with_capacity(chunk_tile_count);
    let origin_x = coord.x.saturating_mul(CHUNK_SIZE);
    let origin_y = coord.y.saturating_mul(CHUNK_SIZE);

    for local_y in 0..CHUNK_SIZE {
        for local_x in 0..CHUNK_SIZE {
            let tile_x = origin_x.saturating_add(local_x);
            let tile_y = origin_y.saturating_add(local_y);
            let tile = terrain.get_tile(TileCoord::new(tile_x, tile_y));
            let tile_kind = match tile {
                Tile::Empty | Tile::Grass => 0,
                Tile::Coal => 1,
                Tile::Iron => 2,
                Tile::Stone => 3,
                Tile::Water => 4,
            };
            tile_kinds.push(tile_kind as u8);

            let min_x = tile_x as f32 * WORLD_TILE_SIZE;
            let min_y = tile_y as f32 * WORLD_TILE_SIZE;
            let max_x = min_x + WORLD_TILE_SIZE;
            let max_y = min_y + WORLD_TILE_SIZE;
            let vertex = |x, y| TerrainVertex {
                world_position: [x, y],
                tile_kind,
            };
            vertices.extend_from_slice(&[
                vertex(min_x, min_y),
                vertex(max_x, min_y),
                vertex(max_x, max_y),
                vertex(min_x, min_y),
                vertex(max_x, max_y),
                vertex(min_x, max_y),
            ]);
        }
    }

    (vertices, tile_kinds)
}

#[derive(Debug, Clone, Copy)]
struct WorldLighting {
    background: [f32; 4],
    grass: [f32; 4],
    coal: [f32; 4],
    iron: [f32; 4],
    stone: [f32; 4],
    water: [f32; 4],
    cell_grid: [f32; 4],
    chunk_grid: [f32; 4],
}

impl WorldLighting {
    fn from_daylight(daylight_factor: f32) -> Self {
        Self {
            background: day_night_color(
                NIGHT_BACKGROUND,
                TWILIGHT_BACKGROUND,
                DAY_BACKGROUND,
                daylight_factor,
            ),
            grass: day_night_color(
                [0.025, 0.075, 0.028, 1.0],
                [0.12, 0.26, 0.10, 1.0],
                [0.22, 0.46, 0.19, 1.0],
                daylight_factor,
            ),
            coal: day_night_color(
                [0.055, 0.060, 0.062, 1.0],
                [0.14, 0.15, 0.15, 1.0],
                [0.24, 0.25, 0.25, 1.0],
                daylight_factor,
            ),
            iron: day_night_color(
                [0.20, 0.21, 0.22, 1.0],
                [0.40, 0.42, 0.43, 1.0],
                [0.67, 0.69, 0.70, 1.0],
                daylight_factor,
            ),
            stone: day_night_color(
                [0.10, 0.11, 0.12, 1.0],
                [0.30, 0.31, 0.32, 1.0],
                [0.52, 0.54, 0.56, 1.0],
                daylight_factor,
            ),
            water: day_night_color(
                [0.015, 0.035, 0.10, 1.0],
                [0.04, 0.17, 0.28, 1.0],
                [0.08, 0.35, 0.62, 1.0],
                daylight_factor,
            ),
            cell_grid: day_night_color(
                NIGHT_CELL_GRID_COLOR,
                TWILIGHT_CELL_GRID_COLOR,
                DAY_CELL_GRID_COLOR,
                daylight_factor,
            ),
            chunk_grid: day_night_color(
                NIGHT_CHUNK_GRID_COLOR,
                TWILIGHT_CHUNK_GRID_COLOR,
                DAY_CHUNK_GRID_COLOR,
                daylight_factor,
            ),
        }
    }
}

fn day_night_color(
    night: [f32; 4],
    twilight: [f32; 4],
    day: [f32; 4],
    daylight_factor: f32,
) -> [f32; 4] {
    let daylight = daylight_factor.clamp(0.0, 1.0);
    let twilight_strength = 4.0 * daylight * (1.0 - daylight) * 0.42;

    std::array::from_fn(|index| {
        let base = night[index] + (day[index] - night[index]) * daylight;
        base + (twilight[index] - base) * twilight_strength
    })
}

/// Draws procedural terrain tiles first, then overlays the cell/chunk grid.
fn build_world_vertices(
    vertices: &mut Vec<Vertex>,
    camera: &Camera,
    viewport: Vec2,
    lighting: WorldLighting,
) -> usize {
    let half_view = camera.half_view_size(viewport);
    let min_world = camera.position() - half_view;
    let max_world = camera.position() + half_view;

    let first_x = (min_world.x / WORLD_TILE_SIZE).floor() as i64;
    let last_x = (max_world.x / WORLD_TILE_SIZE).ceil() as i64;
    let first_y = (min_world.y / WORLD_TILE_SIZE).floor() as i64;
    let last_y = (max_world.y / WORLD_TILE_SIZE).ceil() as i64;

    for tile_x in first_x..=last_x {
        let is_chunk_edge = tile_x.rem_euclid(CHUNK_SIZE as i64) == 0;
        let thickness_pixels = if is_chunk_edge { 1.6 } else { 0.65 };
        let thickness_world = thickness_pixels / camera.zoom();
        let x = tile_x as f32 * WORLD_TILE_SIZE;

        append_world_rect(
            vertices,
            camera,
            viewport,
            Vec2::new(x, camera.position().y),
            Vec2::new(thickness_world, half_view.y * 2.0 + thickness_world),
            if is_chunk_edge {
                lighting.chunk_grid
            } else {
                lighting.cell_grid
            },
        );
    }

    let visible_tile_count = last_x.saturating_sub(first_x).max(0) as usize
        * last_y.saturating_sub(first_y).max(0) as usize;

    for tile_y in first_y..=last_y {
        let is_chunk_edge = tile_y.rem_euclid(CHUNK_SIZE as i64) == 0;
        let thickness_pixels = if is_chunk_edge { 1.6 } else { 0.65 };
        let thickness_world = thickness_pixels / camera.zoom();
        let y = tile_y as f32 * WORLD_TILE_SIZE;

        append_world_rect(
            vertices,
            camera,
            viewport,
            Vec2::new(camera.position().x, y),
            Vec2::new(half_view.x * 2.0 + thickness_world, thickness_world),
            if is_chunk_edge {
                lighting.chunk_grid
            } else {
                lighting.cell_grid
            },
        );
    }

    visible_tile_count
}

const WALL_BORDER_COLOR: [f32; 4] = [0.075, 0.085, 0.10, 1.0];
const WALL_BODY_COLOR: [f32; 4] = [0.34, 0.37, 0.40, 1.0];
const WALL_MORTAR_COLOR: [f32; 4] = [0.16, 0.18, 0.20, 1.0];
const WALL_PREVIEW_BORDER: [f32; 4] = [0.92, 0.62, 0.12, 1.0];
const WALL_PREVIEW_FILL: [f32; 4] = [0.66, 0.46, 0.14, 1.0];

/// Appends only walls intersecting the current camera bounds.
fn append_placed_structures(
    vertices: &mut Vec<Vertex>,
    camera: &Camera,
    viewport: Vec2,
    menu: &BuildMenu,
    metrics: &mut RenderMetrics,
) {
    let half_view = camera.half_view_size(viewport);
    let min_world = camera.position() - half_view;
    let max_world = camera.position() + half_view;

    for (anchor, structure) in menu.structures() {
        let center = structure.kind.world_center(anchor);
        let half_size = structure.kind.world_size() * 0.5;
        if center.x + half_size < min_world.x
            || center.x - half_size > max_world.x
            || center.y + half_size < min_world.y
            || center.y - half_size > max_world.y
        {
            continue;
        }

        match structure.kind {
            BuildingKind::Wall => {
                metrics.visible_walls += 1;
                append_wall_visual(vertices, camera, viewport, center);
            }
            BuildingKind::Turret => {
                metrics.visible_turrets += 1;
                append_turret_visual(vertices, camera, viewport, center);
            }
            BuildingKind::Alarm => {
                metrics.visible_alarms += 1;
                append_alarm_visual(vertices, camera, viewport, center);
            }
            BuildingKind::Mineradora => {
                metrics.visible_mineradoras += 1;
                append_mineradora_visual(vertices, camera, viewport, center);
            }
        }
    }
}

fn append_wall_visual(vertices: &mut Vec<Vertex>, camera: &Camera, viewport: Vec2, center: Vec2) {
    // A wall occupies exactly 2x2 construction cells: 64x64 world units.
    let wall_size = BuildingKind::Wall.world_size();
    append_world_rect(
        vertices,
        camera,
        viewport,
        center,
        Vec2::splat(wall_size),
        WALL_BORDER_COLOR,
    );
    append_world_rect(
        vertices,
        camera,
        viewport,
        center,
        Vec2::splat(wall_size - 8.0),
        WALL_BODY_COLOR,
    );
    append_world_rect(
        vertices,
        camera,
        viewport,
        center + Vec2::new(0.0, 12.0),
        Vec2::new(wall_size - 8.0, 3.0),
        WALL_MORTAR_COLOR,
    );
    append_world_rect(
        vertices,
        camera,
        viewport,
        center + Vec2::new(0.0, -12.0),
        Vec2::new(wall_size - 8.0, 3.0),
        WALL_MORTAR_COLOR,
    );
    append_world_rect(
        vertices,
        camera,
        viewport,
        center,
        Vec2::new(3.0, wall_size - 8.0),
        WALL_MORTAR_COLOR,
    );
}

const TURRET_BASE_COLOR: [f32; 4] = [0.12, 0.16, 0.18, 1.0];
const TURRET_BODY_COLOR: [f32; 4] = [0.24, 0.40, 0.31, 1.0];
const TURRET_BARREL_COLOR: [f32; 4] = [0.58, 0.65, 0.58, 1.0];

fn append_turret_visual(vertices: &mut Vec<Vertex>, camera: &Camera, viewport: Vec2, center: Vec2) {
    let size = BuildingKind::Turret.world_size();
    append_world_rect(
        vertices,
        camera,
        viewport,
        center,
        Vec2::splat(size - 2.0),
        TURRET_BASE_COLOR,
    );
    append_world_rect(
        vertices,
        camera,
        viewport,
        center,
        Vec2::splat(size - 10.0),
        TURRET_BODY_COLOR,
    );
    append_world_rect(
        vertices,
        camera,
        viewport,
        center,
        Vec2::splat(12.0),
        WALL_BORDER_COLOR,
    );
    append_world_rect(
        vertices,
        camera,
        viewport,
        center + Vec2::new(10.0, 0.0),
        Vec2::new(12.0, 4.0),
        TURRET_BARREL_COLOR,
    );
}

const MINERADORA_BASE_COLOR: [f32; 4] = [0.12, 0.15, 0.13, 1.0];
const MINERADORA_BODY_COLOR: [f32; 4] = [0.36, 0.40, 0.35, 1.0];
const MINERADORA_METAL_COLOR: [f32; 4] = [0.66, 0.70, 0.62, 1.0];
const MINERADORA_ORE_COLOR: [f32; 4] = [0.80, 0.56, 0.14, 1.0];

fn append_mineradora_visual(
    vertices: &mut Vec<Vertex>,
    camera: &Camera,
    viewport: Vec2,
    center: Vec2,
) {
    let size = BuildingKind::Mineradora.world_size();
    append_world_rect(
        vertices,
        camera,
        viewport,
        center,
        Vec2::splat(size),
        MINERADORA_BASE_COLOR,
    );
    append_world_rect(
        vertices,
        camera,
        viewport,
        center,
        Vec2::splat(size - 8.0),
        MINERADORA_BODY_COLOR,
    );
    append_world_rect(
        vertices,
        camera,
        viewport,
        center + Vec2::new(-12.0, 0.0),
        Vec2::new(8.0, size - 20.0),
        MINERADORA_METAL_COLOR,
    );
    append_world_rect(
        vertices,
        camera,
        viewport,
        center + Vec2::new(10.0, 0.0),
        Vec2::new(18.0, size - 22.0),
        MINERADORA_ORE_COLOR,
    );
    append_world_rect(
        vertices,
        camera,
        viewport,
        center + Vec2::new(0.0, 13.0),
        Vec2::new(size - 14.0, 5.0),
        MINERADORA_METAL_COLOR,
    );
    append_world_rect(
        vertices,
        camera,
        viewport,
        center + Vec2::new(0.0, -13.0),
        Vec2::new(size - 14.0, 5.0),
        MINERADORA_BASE_COLOR,
    );
}

const ALARM_BASE_COLOR: [f32; 4] = [0.18, 0.18, 0.20, 1.0];
const ALARM_BODY_COLOR: [f32; 4] = [0.78, 0.13, 0.16, 1.0];
const ALARM_LIGHT_COLOR: [f32; 4] = [0.98, 0.72, 0.22, 1.0];

fn append_alarm_visual(vertices: &mut Vec<Vertex>, camera: &Camera, viewport: Vec2, center: Vec2) {
    let size = BuildingKind::Alarm.world_size();
    append_world_rect(
        vertices,
        camera,
        viewport,
        center,
        Vec2::splat(size - 2.0),
        ALARM_BASE_COLOR,
    );
    append_world_rect(
        vertices,
        camera,
        viewport,
        center,
        Vec2::splat(size - 10.0),
        ALARM_BODY_COLOR,
    );
    append_world_rect(
        vertices,
        camera,
        viewport,
        center + Vec2::new(0.0, 7.0),
        Vec2::splat(8.0),
        ALARM_LIGHT_COLOR,
    );
    append_world_rect(
        vertices,
        camera,
        viewport,
        center + Vec2::new(0.0, -7.0),
        Vec2::new(14.0, 3.0),
        ALARM_BASE_COLOR,
    );
}

fn append_structure_preview(
    vertices: &mut Vec<Vertex>,
    camera: &Camera,
    viewport: Vec2,
    kind: BuildingKind,
    anchor: GridCell,
) {
    let center = kind.world_center(anchor);
    let size = kind.world_size();
    let color = match kind {
        BuildingKind::Wall => WALL_PREVIEW_FILL,
        BuildingKind::Turret => [0.45, 0.78, 0.48, 1.0],
        BuildingKind::Alarm => [0.90, 0.25, 0.22, 1.0],
        BuildingKind::Mineradora => [0.68, 0.56, 0.25, 1.0],
    };
    append_world_rect(
        vertices,
        camera,
        viewport,
        center,
        Vec2::splat(size),
        WALL_PREVIEW_BORDER,
    );
    append_world_rect(
        vertices,
        camera,
        viewport,
        center,
        Vec2::splat((size - 6.0).max(4.0)),
        color,
    );
}

const BUILD_MENU_PANEL_COLOR: [f32; 4] = [0.025, 0.034, 0.047, 1.0];
const BUILD_MENU_ACCENT_COLOR: [f32; 4] = [0.76, 0.09, 0.15, 1.0];
const BUILD_MENU_BUTTON_COLOR: [f32; 4] = [0.10, 0.13, 0.17, 1.0];
const BUILD_MENU_BUTTON_HOVER: [f32; 4] = [0.18, 0.21, 0.25, 1.0];
const BUILD_MENU_TEXT_COLOR: [f32; 4] = [0.91, 0.93, 0.95, 1.0];

fn append_build_menu(
    vertices: &mut Vec<Vertex>,
    viewport: Vec2,
    menu: &BuildMenu,
    resources: &ResourceInventory,
) {
    let layout = BuildMenuLayout::new(viewport);
    let scale = layout.scale;
    append_screen_rect(vertices, viewport, layout.panel, BUILD_MENU_PANEL_COLOR);
    append_screen_rect(
        vertices,
        viewport,
        UiRect {
            left: layout.panel.left + 6.0 * scale,
            top: layout.panel.top + 6.0 * scale,
            width: layout.panel.width - 12.0 * scale,
            height: 4.0 * scale,
        },
        BUILD_MENU_ACCENT_COLOR,
    );
    append_centered_text(
        vertices,
        viewport,
        layout.panel.center_x(),
        layout.panel.top + 22.0 * scale,
        "CONSTRUCAO",
        1.8 * scale,
        BUILD_MENU_TEXT_COLOR,
    );

    append_build_slot(
        vertices,
        viewport,
        layout.wall_button,
        BuildingKind::Wall,
        menu,
        resources,
        scale,
    );
    append_build_slot(
        vertices,
        viewport,
        layout.turret_button,
        BuildingKind::Turret,
        menu,
        resources,
        scale,
    );
    append_build_slot(
        vertices,
        viewport,
        layout.alarm_button,
        BuildingKind::Alarm,
        menu,
        resources,
        scale,
    );
    append_build_slot(
        vertices,
        viewport,
        layout.mineradora_button,
        BuildingKind::Mineradora,
        menu,
        resources,
        scale,
    );
}

fn append_build_slot(
    vertices: &mut Vec<Vertex>,
    viewport: Vec2,
    button: UiRect,
    kind: BuildingKind,
    menu: &BuildMenu,
    resources: &ResourceInventory,
    scale: f32,
) {
    let hovered = button.contains(menu.cursor_position());
    let selected = menu.selected() == Some(kind);
    append_screen_rect(
        vertices,
        viewport,
        UiRect {
            left: button.left - 2.0 * scale,
            top: button.top - 2.0 * scale,
            width: button.width + 4.0 * scale,
            height: button.height + 4.0 * scale,
        },
        if selected || hovered {
            BUILD_MENU_ACCENT_COLOR
        } else {
            WALL_BORDER_COLOR
        },
    );
    append_screen_rect(
        vertices,
        viewport,
        button,
        if hovered {
            BUILD_MENU_BUTTON_HOVER
        } else {
            BUILD_MENU_BUTTON_COLOR
        },
    );

    match kind {
        BuildingKind::Wall => {
            append_screen_rect(
                vertices,
                viewport,
                UiRect {
                    left: button.left + 18.0 * scale,
                    top: button.top + 7.0 * scale,
                    width: 28.0 * scale,
                    height: 26.0 * scale,
                },
                WALL_BORDER_COLOR,
            );
            append_screen_rect(
                vertices,
                viewport,
                UiRect {
                    left: button.left + 21.0 * scale,
                    top: button.top + 10.0 * scale,
                    width: 22.0 * scale,
                    height: 20.0 * scale,
                },
                WALL_BODY_COLOR,
            );
            append_screen_rect(
                vertices,
                viewport,
                UiRect {
                    left: button.left + 21.0 * scale,
                    top: button.top + 19.0 * scale,
                    width: 22.0 * scale,
                    height: 2.5 * scale,
                },
                WALL_MORTAR_COLOR,
            );
        }
        BuildingKind::Turret => {
            append_screen_rect(
                vertices,
                viewport,
                UiRect {
                    left: button.left + 17.0 * scale,
                    top: button.top + 14.0 * scale,
                    width: 30.0 * scale,
                    height: 22.0 * scale,
                },
                TURRET_BASE_COLOR,
            );
            append_screen_rect(
                vertices,
                viewport,
                UiRect {
                    left: button.left + 22.0 * scale,
                    top: button.top + 17.0 * scale,
                    width: 20.0 * scale,
                    height: 16.0 * scale,
                },
                TURRET_BODY_COLOR,
            );
            append_screen_rect(
                vertices,
                viewport,
                UiRect {
                    left: button.left + 39.0 * scale,
                    top: button.top + 21.0 * scale,
                    width: 14.0 * scale,
                    height: 4.0 * scale,
                },
                TURRET_BARREL_COLOR,
            );
        }
        BuildingKind::Alarm => {
            append_screen_rect(
                vertices,
                viewport,
                UiRect {
                    left: button.left + 21.0 * scale,
                    top: button.top + 14.0 * scale,
                    width: 22.0 * scale,
                    height: 22.0 * scale,
                },
                ALARM_BASE_COLOR,
            );
            append_screen_rect(
                vertices,
                viewport,
                UiRect {
                    left: button.left + 26.0 * scale,
                    top: button.top + 8.0 * scale,
                    width: 12.0 * scale,
                    height: 12.0 * scale,
                },
                ALARM_LIGHT_COLOR,
            );
            append_screen_rect(
                vertices,
                viewport,
                UiRect {
                    left: button.left + 24.0 * scale,
                    top: button.top + 30.0 * scale,
                    width: 16.0 * scale,
                    height: 4.0 * scale,
                },
                ALARM_BODY_COLOR,
            );
        }
        BuildingKind::Mineradora => {
            append_screen_rect(
                vertices,
                viewport,
                UiRect {
                    left: button.left + 12.0 * scale,
                    top: button.top + 12.0 * scale,
                    width: 40.0 * scale,
                    height: 30.0 * scale,
                },
                MINERADORA_BASE_COLOR,
            );
            append_screen_rect(
                vertices,
                viewport,
                UiRect {
                    left: button.left + 17.0 * scale,
                    top: button.top + 17.0 * scale,
                    width: 30.0 * scale,
                    height: 20.0 * scale,
                },
                MINERADORA_BODY_COLOR,
            );
            append_screen_rect(
                vertices,
                viewport,
                UiRect {
                    left: button.left + 34.0 * scale,
                    top: button.top + 19.0 * scale,
                    width: 8.0 * scale,
                    height: 16.0 * scale,
                },
                MINERADORA_ORE_COLOR,
            );
        }
    }

    append_centered_text(
        vertices,
        viewport,
        button.center_x(),
        button.top + 43.0 * scale,
        kind.label(),
        1.0 * scale,
        BUILD_MENU_TEXT_COLOR,
    );
    append_recipe_labels(vertices, viewport, button, kind, resources, scale);
}

fn append_recipe_labels(
    vertices: &mut Vec<Vertex>,
    viewport: Vec2,
    button: UiRect,
    kind: BuildingKind,
    resources: &ResourceInventory,
    scale: f32,
) {
    let affordable = resources.can_afford(kind.crafting_cost());
    let color = if affordable {
        [0.40, 0.88, 0.48, 1.0]
    } else {
        [0.96, 0.38, 0.34, 1.0]
    };
    let lines: &[&str] = match kind {
        BuildingKind::Wall => &["PEDRA 8"],
        BuildingKind::Turret => &["FERRO 10", "PEDRA 5"],
        BuildingKind::Mineradora => &["FERRO 30", "PEDRA 15", "CARVAO 10"],
        BuildingKind::Alarm => &["FERRO 10"],
    };

    for (index, line) in lines.iter().enumerate() {
        append_centered_text(
            vertices,
            viewport,
            button.center_x(),
            button.top + (70.0 + index as f32 * 12.0) * scale,
            line,
            0.95 * scale,
            color,
        );
    }
}

fn append_build_hint(vertices: &mut Vec<Vertex>, viewport: Vec2) {
    let scale = (viewport.x / 1280.0)
        .min(viewport.y / 720.0)
        .clamp(0.65, 1.25);
    let panel = UiRect {
        left: (viewport.x - 470.0 * scale) * 0.5,
        top: viewport.y - 68.0 * scale,
        width: 470.0 * scale,
        height: 54.0 * scale,
    };
    append_screen_rect(vertices, viewport, panel, BUILD_MENU_PANEL_COLOR);
    append_centered_text(
        vertices,
        viewport,
        panel.center_x(),
        panel.top + 5.0 * scale,
        "BOTAO DIREITO: CONSTRUIR",
        1.4 * scale,
        BUILD_MENU_TEXT_COLOR,
    );
    append_centered_text(
        vertices,
        viewport,
        panel.center_x(),
        panel.top + 30.0 * scale,
        "BOTAO ESQUERDO: REMOVER",
        1.4 * scale,
        PAUSE_MUTED_TEXT_COLOR,
    );
}

fn append_player_marker(
    vertices: &mut Vec<Vertex>,
    camera: &Camera,
    player: &Player,
    viewport: Vec2,
) {
    // Keep the player above the zombie layer, matching the previous draw order.
    append_world_rect(
        vertices,
        camera,
        viewport,
        player.position(),
        Vec2::splat(player.size() + 3.0),
        PLAYER_BORDER_COLOR,
    );
    append_world_rect(
        vertices,
        camera,
        viewport,
        player.position(),
        Vec2::splat(player.size()),
        PLAYER_COLOR,
    );
}

/// Converts visible zombies into 8-byte GPU instance records containing only
/// their center. The shared quad carries the common visual size for this frame.
fn build_zombie_instances(
    instances: &mut Vec<ZombieInstance>,
    camera: &Camera,
    zombie_positions: &[Vec2],
    viewport: Vec2,
) {
    let half_view = camera.half_view_size(viewport);
    let min_world = camera.position() - half_view;
    let max_world = camera.position() + half_view;

    for &position in zombie_positions {
        if position.x + ZOMBIE_SIZE < min_world.x
            || position.x - ZOMBIE_SIZE > max_world.x
            || position.y + ZOMBIE_SIZE < min_world.y
            || position.y - ZOMBIE_SIZE > max_world.y
        {
            continue;
        }

        instances.push(ZombieInstance {
            center: position.to_array(),
        });
    }
}

const PAUSE_OVERLAY_COLOR: [f32; 4] = [0.008, 0.012, 0.022, 1.0];
const PAUSE_PANEL_COLOR: [f32; 4] = [0.055, 0.068, 0.086, 1.0];
const PAUSE_ACCENT_COLOR: [f32; 4] = [0.82, 0.11, 0.17, 1.0];
const PAUSE_TEXT_COLOR: [f32; 4] = [0.92, 0.94, 0.96, 1.0];
const PAUSE_MUTED_TEXT_COLOR: [f32; 4] = [0.55, 0.61, 0.68, 1.0];
const PAUSE_BUTTON_COLOR: [f32; 4] = [0.60, 0.075, 0.12, 1.0];
const PAUSE_BUTTON_HOVER_COLOR: [f32; 4] = [0.82, 0.10, 0.16, 1.0];
const PAUSE_RESUME_COLOR: [f32; 4] = [0.13, 0.17, 0.22, 1.0];
const PAUSE_RESUME_HOVER_COLOR: [f32; 4] = [0.20, 0.25, 0.31, 1.0];
const PAUSE_INPUT_COLOR: [f32; 4] = [0.015, 0.022, 0.035, 1.0];
const PAUSE_INPUT_BORDER_COLOR: [f32; 4] = [0.26, 0.31, 0.38, 1.0];

fn append_numeric_setting(
    vertices: &mut Vec<Vertex>,
    viewport: Vec2,
    menu: &PauseMenu,
    index: usize,
    label: &str,
    current_value: &str,
    scale: f32,
) {
    let rect = menu.numeric_field_rect(viewport, index);
    append_centered_text(
        vertices,
        viewport,
        rect.left - 112.0 * scale,
        rect.top + 13.0 * scale,
        label,
        1.25 * scale,
        PAUSE_TEXT_COLOR,
    );
    let selected = menu.numeric_field_selected(index);
    append_screen_rect(
        vertices,
        viewport,
        rect,
        if selected || rect.contains(menu.cursor_position()) {
            PAUSE_ACCENT_COLOR
        } else {
            PAUSE_INPUT_BORDER_COLOR
        },
    );
    let inner = UiRect {
        left: rect.left + 2.0 * scale,
        top: rect.top + 2.0 * scale,
        width: rect.width - 4.0 * scale,
        height: rect.height - 4.0 * scale,
    };
    append_screen_rect(vertices, viewport, inner, PAUSE_INPUT_COLOR);
    let value = if selected && !menu.numeric_input().is_empty() {
        menu.numeric_input()
    } else {
        current_value
    };
    append_centered_text(
        vertices,
        viewport,
        rect.center_x(),
        rect.top + 11.0 * scale,
        value,
        1.7 * scale,
        PAUSE_TEXT_COLOR,
    );
}

fn append_pause_menu(
    vertices: &mut Vec<Vertex>,
    viewport: Vec2,
    zombie_count: usize,
    menu: &PauseMenu,
    player: &Player,
    build_menu: &BuildMenu,
) {
    let layout = menu.layout(viewport);
    let scale = layout.scale;
    let mouse = menu.cursor_position();
    append_screen_rect(
        vertices,
        viewport,
        UiRect {
            left: 0.0,
            top: 0.0,
            width: viewport.x,
            height: viewport.y,
        },
        PAUSE_OVERLAY_COLOR,
    );
    append_screen_rect(vertices, viewport, layout.panel, PAUSE_PANEL_COLOR);
    append_screen_rect(
        vertices,
        viewport,
        UiRect {
            left: layout.panel.left + 8.0 * scale,
            top: layout.panel.top + 8.0 * scale,
            width: layout.panel.width - 16.0 * scale,
            height: 5.0 * scale,
        },
        PAUSE_ACCENT_COLOR,
    );
    append_centered_text(
        vertices,
        viewport,
        layout.panel.center_x(),
        layout.heading_y,
        "PAINEL DE DESENVOLVEDOR",
        3.0 * scale,
        PAUSE_TEXT_COLOR,
    );
    append_screen_rect(vertices, viewport, layout.sidebar, PAUSE_INPUT_COLOR);

    for (index, tab) in PauseTab::ALL.iter().enumerate() {
        let rect = layout.tab_buttons[index];
        let selected = menu.selected_tab() == *tab;
        let color = if selected {
            PAUSE_ACCENT_COLOR
        } else if rect.contains(mouse) {
            PAUSE_BUTTON_HOVER_COLOR
        } else {
            PAUSE_BUTTON_COLOR
        };
        append_screen_rect(vertices, viewport, rect, color);
        append_centered_text(
            vertices,
            viewport,
            rect.center_x(),
            rect.top + 20.0 * scale,
            tab.label(),
            2.0 * scale,
            PAUSE_TEXT_COLOR,
        );
    }

    append_screen_rect(
        vertices,
        viewport,
        layout.content,
        [0.025, 0.034, 0.049, 1.0],
    );
    let center = layout.content.center_x();
    match menu.selected_tab() {
        PauseTab::Zombies => {
            append_centered_text(
                vertices,
                viewport,
                center,
                layout.count_y,
                &format!("ZUMBIS ATUAIS: {zombie_count}"),
                2.2 * scale,
                PAUSE_MUTED_TEXT_COLOR,
            );
            append_centered_text(
                vertices,
                viewport,
                center,
                layout.input_label_y,
                "DEFINIR POPULACAO EXATA (INCLUI ZERO)",
                1.8 * scale,
                PAUSE_TEXT_COLOR,
            );
            let border = if menu.input_focused() {
                PAUSE_ACCENT_COLOR
            } else {
                PAUSE_INPUT_BORDER_COLOR
            };
            append_screen_rect(
                vertices,
                viewport,
                UiRect {
                    left: layout.input_field.left - 2.0 * scale,
                    top: layout.input_field.top - 2.0 * scale,
                    width: layout.input_field.width + 4.0 * scale,
                    height: layout.input_field.height + 4.0 * scale,
                },
                border,
            );
            append_screen_rect(vertices, viewport, layout.input_field, PAUSE_INPUT_COLOR);
            let value = if menu.quantity_input().is_empty() {
                "DIGITE A QUANTIDADE"
            } else {
                menu.quantity_input()
            };
            append_centered_text(
                vertices,
                viewport,
                layout.input_field.center_x(),
                layout.input_field.top + 17.0 * scale,
                value,
                2.5 * scale,
                if menu.quantity_input().is_empty() {
                    PAUSE_MUTED_TEXT_COLOR
                } else {
                    PAUSE_TEXT_COLOR
                },
            );
            let color = if layout.spawn_button.contains(mouse) {
                PAUSE_BUTTON_HOVER_COLOR
            } else {
                PAUSE_BUTTON_COLOR
            };
            append_screen_rect(vertices, viewport, layout.spawn_button, color);
            append_centered_text(
                vertices,
                viewport,
                layout.spawn_button.center_x(),
                layout.spawn_button.top + 16.0 * scale,
                "APLICAR QUANTIDADE",
                2.2 * scale,
                PAUSE_TEXT_COLOR,
            );
            append_centered_text(
                vertices,
                viewport,
                center,
                layout.message_y,
                if menu.message().is_empty() {
                    "CLIQUE EM UM CAMPO, DIGITE O VALOR E PRESSIONE ENTER"
                } else {
                    menu.message()
                },
                1.25 * scale,
                PAUSE_MUTED_TEXT_COLOR,
            );
        }
        PauseTab::Player => {
            append_centered_text(
                vertices,
                viewport,
                center,
                layout.count_y,
                "PLAYER",
                2.5 * scale,
                PAUSE_TEXT_COLOR,
            );
            append_numeric_setting(
                vertices,
                viewport,
                menu,
                0,
                "VIDA DO PLAYER",
                &player.health().to_string(),
                scale,
            );
            append_numeric_setting(
                vertices,
                viewport,
                menu,
                1,
                "VELOCIDADE",
                &format!("{:.0}", player.speed()),
                scale,
            );
            append_centered_text(
                vertices,
                viewport,
                center,
                layout.message_y,
                if menu.message().is_empty() {
                    "SELECIONE UM CAMPO, DIGITE O VALOR E PRESSIONE ENTER"
                } else {
                    menu.message()
                },
                1.35 * scale,
                PAUSE_MUTED_TEXT_COLOR,
            );
        }
        PauseTab::Structures => {
            append_centered_text(
                vertices,
                viewport,
                center,
                layout.count_y,
                "ESTRUTURAS",
                2.5 * scale,
                PAUSE_TEXT_COLOR,
            );
            append_numeric_setting(
                vertices,
                viewport,
                menu,
                0,
                "VIDA DO MURO",
                &build_menu.structure_health(BuildingKind::Wall).to_string(),
                scale,
            );
            append_numeric_setting(
                vertices,
                viewport,
                menu,
                1,
                "VIDA DA TORRETA",
                &build_menu
                    .structure_health(BuildingKind::Turret)
                    .to_string(),
                scale,
            );
            append_numeric_setting(
                vertices,
                viewport,
                menu,
                2,
                "VIDA DO ALARME",
                &build_menu.structure_health(BuildingKind::Alarm).to_string(),
                scale,
            );
            append_numeric_setting(
                vertices,
                viewport,
                menu,
                3,
                "VIDA DA MINERADORA",
                &build_menu
                    .structure_health(BuildingKind::Mineradora)
                    .to_string(),
                scale,
            );
            append_numeric_setting(
                vertices,
                viewport,
                menu,
                4,
                "DANO DA TORRETA",
                &build_menu.turret_damage().to_string(),
                scale,
            );
            append_numeric_setting(
                vertices,
                viewport,
                menu,
                5,
                "ATAQUES/SEGUNDO",
                &format!("{:.1}", build_menu.turret_attacks_per_second()),
                scale,
            );
            append_centered_text(
                vertices,
                viewport,
                center,
                layout.message_y,
                if menu.message().is_empty() {
                    "R: REMOVER TODAS | F: CONSTRUCAO GRATUITA"
                } else {
                    menu.message()
                },
                1.25 * scale,
                PAUSE_MUTED_TEXT_COLOR,
            );
        }
        PauseTab::Time => {
            append_centered_text(
                vertices,
                viewport,
                center,
                layout.count_y,
                "TEMPO",
                2.5 * scale,
                PAUSE_TEXT_COLOR,
            );
            append_centered_text(
                vertices,
                viewport,
                center,
                layout.input_label_y,
                "VELOCIDADE DO TEMPO: SETAS ESQUERDA/DIREITA",
                1.6 * scale,
                PAUSE_MUTED_TEXT_COLOR,
            );
            append_centered_text(
                vertices,
                viewport,
                center,
                layout.message_y,
                "0X PAUSA O RELOGIO; SETAS AJUSTAM EM 0,25X",
                1.8 * scale,
                PAUSE_MUTED_TEXT_COLOR,
            );
        }
        PauseTab::Resources => {
            append_centered_text(
                vertices,
                viewport,
                center,
                layout.count_y,
                "RECURSOS",
                2.5 * scale,
                PAUSE_TEXT_COLOR,
            );
            append_centered_text(
                vertices,
                viewport,
                center,
                layout.input_label_y,
                "U: +100 DE CADA RECURSO  |  J: -100",
                1.6 * scale,
                PAUSE_MUTED_TEXT_COLOR,
            );
            append_centered_text(
                vertices,
                viewport,
                center,
                layout.message_y,
                "MADEIRA, PEDRA, FERRO E CARVAO",
                1.8 * scale,
                PAUSE_MUTED_TEXT_COLOR,
            );
        }
        PauseTab::System => {
            use crate::pause_menu::{
                movement_solver_label, HitboxMode, SystemCategory, MOVEMENT_SOLVERS,
            };
            append_centered_text(
                vertices,
                viewport,
                center,
                layout.count_y,
                "SISTEMA: H (HITBOX) / M (MOVIMENTACAO)",
                1.65 * scale,
                PAUSE_TEXT_COLOR,
            );
            let hitbox = menu.system_category() == SystemCategory::Hitbox;
            append_centered_text(
                vertices,
                viewport,
                center,
                layout.input_label_y,
                if hitbox {
                    "HITBOX ATIVO - TECLAS 1 A 5"
                } else {
                    "MOVIMENTACAO ATIVA - TECLAS 1 A 0"
                },
                1.4 * scale,
                PAUSE_ACCENT_COLOR,
            );
            if hitbox {
                for (i, mode) in HitboxMode::ALL.iter().enumerate() {
                    let marker = if *mode == menu.selected_hitbox() {
                        ">"
                    } else {
                        " "
                    };
                    append_centered_text(
                        vertices,
                        viewport,
                        center,
                        layout.input_label_y + (48.0 + i as f32 * 48.0) * scale,
                        &format!("{} {} - {}", marker, i + 1, mode.label()),
                        1.3 * scale,
                        PAUSE_TEXT_COLOR,
                    );
                }
            } else {
                for (i, solver) in MOVEMENT_SOLVERS.iter().enumerate() {
                    let marker = if *solver == menu.selected_movement() {
                        ">"
                    } else {
                        " "
                    };
                    let key = if i == 9 {
                        "0".to_owned()
                    } else {
                        (i + 1).to_string()
                    };
                    let x = center + if i < 5 { -155.0 * scale } else { 155.0 * scale };
                    let y = layout.input_label_y + (55.0 + (i % 5) as f32 * 58.0) * scale;
                    append_centered_text(
                        vertices,
                        viewport,
                        x,
                        y,
                        &format!("{} {} - {}", marker, key, movement_solver_label(*solver)),
                        1.05 * scale,
                        PAUSE_TEXT_COLOR,
                    );
                }
            }
            append_centered_text(
                vertices,
                viewport,
                center,
                layout.message_y + 55.0 * scale,
                menu.message(),
                1.1 * scale,
                PAUSE_MUTED_TEXT_COLOR,
            );
        }
    }

    let resume_color = if layout.resume_button.contains(mouse) {
        PAUSE_RESUME_HOVER_COLOR
    } else {
        PAUSE_RESUME_COLOR
    };
    append_screen_rect(vertices, viewport, layout.resume_button, resume_color);
    append_centered_text(
        vertices,
        viewport,
        layout.resume_button.center_x(),
        layout.resume_button.top + 15.0 * scale,
        "VOLTAR AO JOGO",
        2.0 * scale,
        PAUSE_TEXT_COLOR,
    );
}

const METRICS_PANEL_COLOR: [f32; 4] = [0.018, 0.025, 0.034, 1.0];
const METRICS_ACCENT_COLOR: [f32; 4] = [0.035, 0.23, 0.075, 1.0];
const METRICS_TEXT_COLOR: [f32; 4] = [0.88, 0.92, 0.94, 1.0];

/// Draws FPS and system-resource counters in the same batched UI geometry.
fn append_performance_hud(
    vertices: &mut Vec<Vertex>,
    viewport: Vec2,
    metrics: &PerformanceSnapshot,
) {
    let panel = UiRect {
        left: 12.0,
        top: 12.0,
        width: 205.0,
        height: 104.0,
    };
    append_screen_rect(vertices, viewport, panel, METRICS_PANEL_COLOR);
    append_screen_rect(
        vertices,
        viewport,
        UiRect {
            left: panel.left,
            top: panel.top,
            width: 4.0,
            height: panel.height,
        },
        METRICS_ACCENT_COLOR,
    );

    let gpu_text = metrics
        .gpu_percent
        .map(|usage| format!("GPU {:.0}%", usage))
        .unwrap_or_else(|| "GPU N/D".to_owned());
    let lines = [
        format!("FPS {:.0}", metrics.fps),
        format!(
            "RAM {:.1}GB {:.0}%",
            metrics.ram_used_gb, metrics.ram_percent
        ),
        format!("CPU {:.0}%", metrics.cpu_percent),
        gpu_text,
    ];

    for (index, line) in lines.iter().enumerate() {
        append_bitmap_text(
            vertices,
            viewport,
            Vec2::new(panel.left + 13.0, panel.top + 10.0 + index as f32 * 23.0),
            line,
            1.75,
            METRICS_TEXT_COLOR,
        );
    }
}

fn append_resource_hud(vertices: &mut Vec<Vertex>, viewport: Vec2, resources: &ResourceInventory) {
    let scale = (viewport.x / 1280.0)
        .min(viewport.y / 720.0)
        .clamp(0.65, 1.25);
    let panel_width = 330.0 * scale;
    let panel_height = 68.0 * scale;
    let panel = UiRect {
        left: (viewport.x - panel_width - 12.0 * scale).max(12.0 * scale),
        top: 12.0 * scale,
        width: panel_width,
        height: panel_height,
    };
    append_screen_rect(vertices, viewport, panel, METRICS_PANEL_COLOR);
    append_screen_rect(
        vertices,
        viewport,
        UiRect {
            left: panel.left + panel.width - 4.0 * scale,
            top: panel.top,
            width: 4.0 * scale,
            height: panel.height,
        },
        BUILD_MENU_ACCENT_COLOR,
    );

    let entries = [
        ("MADEIRA", resources.wood, [0.68, 0.42, 0.20, 1.0], 0.0, 0.0),
        (
            "PEDRA",
            resources.stone,
            [0.58, 0.62, 0.64, 1.0],
            160.0,
            0.0,
        ),
        ("FERRO", resources.iron, [0.76, 0.78, 0.78, 1.0], 0.0, 30.0),
        (
            "CARVAO",
            resources.coal,
            [0.20, 0.22, 0.23, 1.0],
            160.0,
            30.0,
        ),
    ];
    for (label, amount, color, offset_x, offset_y) in entries {
        let x = panel.left + (12.0 + offset_x) * scale;
        let y = panel.top + (12.0 + offset_y) * scale;
        append_screen_rect(
            vertices,
            viewport,
            UiRect {
                left: x,
                top: y + 2.0 * scale,
                width: 7.0 * scale,
                height: 9.0 * scale,
            },
            color,
        );
        append_bitmap_text(
            vertices,
            viewport,
            Vec2::new(x + 12.0 * scale, y),
            &format!("{label} {:05}", amount),
            1.35 * scale,
            METRICS_TEXT_COLOR,
        );
    }
}

fn append_centered_text(
    vertices: &mut Vec<Vertex>,
    viewport: Vec2,
    center_x: f32,
    top: f32,
    text: &str,
    pixel_size: f32,
    color: [f32; 4],
) {
    let character_advance = 6.0 * pixel_size;
    let width = text.chars().count() as f32 * character_advance - pixel_size;
    let left = center_x - width * 0.5;
    append_bitmap_text(
        vertices,
        viewport,
        Vec2::new(left, top),
        text,
        pixel_size,
        color,
    );
}

fn append_bitmap_text(
    vertices: &mut Vec<Vertex>,
    viewport: Vec2,
    origin: Vec2,
    text: &str,
    pixel_size: f32,
    color: [f32; 4],
) {
    let mut cursor_x = origin.x;
    for character in text.chars() {
        let glyph = bitmap_glyph(character);
        for (row_index, row) in glyph.iter().enumerate() {
            for column in 0..5 {
                if *row & (1 << (4 - column)) != 0 {
                    append_screen_rect(
                        vertices,
                        viewport,
                        UiRect {
                            left: cursor_x + column as f32 * pixel_size,
                            top: origin.y + row_index as f32 * pixel_size,
                            width: pixel_size,
                            height: pixel_size,
                        },
                        color,
                    );
                }
            }
        }
        cursor_x += 6.0 * pixel_size;
    }
}

fn bitmap_glyph(character: char) -> [u8; 7] {
    match character {
        'A' => [14, 17, 17, 31, 17, 17, 17],
        'B' => [30, 17, 17, 30, 17, 17, 30],
        'C' => [14, 17, 16, 16, 16, 17, 14],
        'D' => [30, 17, 17, 17, 17, 17, 30],
        'E' => [31, 16, 16, 30, 16, 16, 31],
        'F' => [31, 16, 16, 30, 16, 16, 16],
        'G' => [14, 17, 16, 23, 17, 17, 15],
        'H' => [17, 17, 17, 31, 17, 17, 17],
        'I' => [14, 4, 4, 4, 4, 4, 14],
        'J' => [7, 2, 2, 2, 18, 18, 12],
        'K' => [17, 18, 20, 24, 20, 18, 17],
        'L' => [16, 16, 16, 16, 16, 16, 31],
        'M' => [17, 27, 21, 21, 17, 17, 17],
        'N' => [17, 25, 21, 19, 17, 17, 17],
        'O' => [14, 17, 17, 17, 17, 17, 14],
        'P' => [30, 17, 17, 30, 16, 16, 16],
        'Q' => [14, 17, 17, 17, 21, 18, 13],
        'R' => [30, 17, 17, 30, 20, 18, 17],
        'S' => [15, 16, 16, 14, 1, 1, 30],
        'T' => [31, 4, 4, 4, 4, 4, 4],
        'U' => [17, 17, 17, 17, 17, 17, 14],
        'V' => [17, 17, 17, 17, 17, 10, 4],
        'W' => [17, 17, 17, 21, 21, 21, 10],
        'X' => [17, 17, 10, 4, 10, 17, 17],
        'Y' => [17, 17, 10, 4, 4, 4, 4],
        'Z' => [31, 1, 2, 4, 8, 16, 31],
        '0' => [14, 17, 19, 21, 25, 17, 14],
        '1' => [4, 12, 4, 4, 4, 4, 14],
        '2' => [14, 17, 1, 2, 4, 8, 31],
        '3' => [30, 1, 1, 14, 1, 1, 30],
        '4' => [2, 6, 10, 18, 31, 2, 2],
        '5' => [31, 16, 16, 30, 1, 1, 30],
        '6' => [14, 16, 16, 30, 17, 17, 14],
        '7' => [31, 1, 2, 4, 8, 8, 8],
        '8' => [14, 17, 17, 14, 17, 17, 14],
        '9' => [14, 17, 17, 15, 1, 1, 14],
        ':' => [0, 4, 4, 0, 4, 4, 0],
        '.' => [0, 0, 0, 0, 0, 6, 6],
        '%' => [17, 2, 4, 8, 17, 0, 0],
        '/' => [1, 2, 2, 4, 8, 8, 16],
        _ => [0; 7],
    }
}

fn append_screen_rect(vertices: &mut Vec<Vertex>, viewport: Vec2, rect: UiRect, color: [f32; 4]) {
    let width = viewport.x.max(1.0);
    let height = viewport.y.max(1.0);
    let min = Vec2::new(rect.left * 2.0 / width - 1.0, 1.0 - rect.top * 2.0 / height);
    let max = Vec2::new(
        (rect.left + rect.width) * 2.0 / width - 1.0,
        1.0 - (rect.top + rect.height) * 2.0 / height,
    );
    let bottom_left = Vertex::new(Vec2::new(min.x, max.y), color);
    let bottom_right = Vertex::new(Vec2::new(max.x, max.y), color);
    let top_right = Vertex::new(Vec2::new(max.x, min.y), color);
    let top_left = Vertex::new(Vec2::new(min.x, min.y), color);

    vertices.extend_from_slice(&[
        bottom_left,
        bottom_right,
        top_right,
        bottom_left,
        top_right,
        top_left,
    ]);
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
