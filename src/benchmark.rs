//! In-game renderer/simulation benchmark capture and JSON reporting.
use std::{
    collections::BTreeMap,
    env, fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use glam::Vec2;
use serde::Serialize;

use crate::{
    metrics::SystemTelemetry,
    renderer::{GpuTimingSample, GraphicsInfo},
};

pub const BENCHMARK_WARMUP_SECONDS: f64 = 3.0;
pub const BENCHMARK_MEASURE_SECONDS: f64 = 30.0;
pub const FAST_BENCHMARK_WARMUP_SECONDS: f64 = 1.0;
pub const FAST_BENCHMARK_MEASURE_SECONDS: f64 = 10.0;

pub const FAST_SUITE_WARMUP_SECONDS: f64 = 5.0;
pub const FAST_SUITE_MEASURE_SECONDS: f64 = 15.0;
pub const FULL_SUITE_WARMUP_SECONDS: f64 = 10.0;
pub const FULL_SUITE_MEASURE_SECONDS: f64 = 60.0;
pub const SUITE_PRELOAD_SIDE_WORLD_UNITS: f32 = 1_024.0;
pub const SUITE_PLAYER_SPEED: f32 = 180.0;
pub const SUITE_SETTLE_SECONDS: f32 = 2.0;
pub const FAST_SUITE_POPULATIONS: &[usize] = &[0, 1_000, 10_000, 100_000];
pub const FULL_SUITE_POPULATIONS: &[usize] = &[0, 1_000, 10_000, 50_000, 100_000];

#[derive(Debug, Clone, Copy)]
pub struct SuiteStageConfig {
    pub fast: bool,
    pub trigger: &'static str,
    pub mode: &'static str,
    pub suite_id: u128,
    pub index: usize,
    pub total: usize,
    pub population: usize,
    pub warmup_seconds: f64,
    pub measurement_seconds: f64,
}

#[derive(Default)]
pub struct BenchmarkSuite {
    session: Option<BenchmarkSuiteSession>,
}

struct BenchmarkSuiteSession {
    fast: bool,
    trigger: &'static str,
    mode: &'static str,
    populations: Vec<usize>,
    warmup_seconds: f64,
    measurement_seconds: f64,
    started_at_unix_ms: u128,
    suite_id: u128,
    origin: Vec2,
    waypoints: [Vec2; 4],
    waypoint_index: usize,
    phase: SuitePhase,
    settle_remaining_seconds: f32,
    stage_index: usize,
    preload_chunk_count: Option<usize>,
    scenarios: Vec<SuiteScenarioRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SuitePhase {
    Preloading,
    Settling,
    Ready,
    Capturing,
}

#[derive(Debug, Serialize)]
struct SuiteScenarioRecord {
    index: usize,
    scenario_name: String,
    zombie_population: usize,
    status: &'static str,
    benchmark_report: Option<BenchmarkReport>,
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct BenchmarkSuiteManifest<'a> {
    schema_version: u32,
    project: &'static str,
    suite_id: u128,
    trigger: &'static str,
    mode: &'static str,
    started_at_unix_ms: u128,
    finished_at_unix_ms: u128,
    completed: bool,
    scenario_count_expected: usize,
    scenario_count_completed: usize,
    report_layout: &'static str,
    warmup_seconds_per_scenario: f64,
    measurement_seconds_per_scenario: f64,
    populations: Vec<usize>,
    preload_route_side_world_units: f32,
    settle_seconds_before_first_scenario: f32,
    loaded_chunks_after_preload: Option<usize>,
    scenarios: &'a [SuiteScenarioRecord],
    error: Option<String>,
}

impl BenchmarkSuite {
    pub fn is_active(&self) -> bool {
        self.session.is_some()
    }

    pub fn is_preloading(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.phase == SuitePhase::Preloading)
    }

    pub fn is_settling(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.phase == SuitePhase::Settling)
    }

    pub fn start(&mut self, fast: bool, origin: Vec2) -> Result<(), String> {
        if self.session.is_some() {
            return Err("Já existe uma bateria automatizada em andamento.".to_owned());
        }

        let (trigger, mode, populations, warmup_seconds, measurement_seconds) = if fast {
            (
                "F8",
                "suite-fast",
                FAST_SUITE_POPULATIONS,
                FAST_SUITE_WARMUP_SECONDS,
                FAST_SUITE_MEASURE_SECONDS,
            )
        } else {
            (
                "F9",
                "suite-full",
                FULL_SUITE_POPULATIONS,
                FULL_SUITE_WARMUP_SECONDS,
                FULL_SUITE_MEASURE_SECONDS,
            )
        };
        let started_at_unix_ms = unix_time_ms();
        self.session = Some(BenchmarkSuiteSession {
            fast,
            trigger,
            mode,
            populations: populations.to_vec(),
            warmup_seconds,
            measurement_seconds,
            started_at_unix_ms,
            suite_id: started_at_unix_ms,
            origin,
            waypoints: [
                origin + Vec2::new(SUITE_PRELOAD_SIDE_WORLD_UNITS, 0.0),
                origin + Vec2::splat(SUITE_PRELOAD_SIDE_WORLD_UNITS),
                origin + Vec2::new(0.0, SUITE_PRELOAD_SIDE_WORLD_UNITS),
                origin,
            ],
            waypoint_index: 0,
            phase: SuitePhase::Preloading,
            settle_remaining_seconds: SUITE_SETTLE_SECONDS,
            stage_index: 0,
            preload_chunk_count: None,
            scenarios: Vec::with_capacity(populations.len()),
        });

        let initial_manifest_result = self
            .session
            .as_ref()
            .ok_or_else(|| "A sessão da bateria não foi inicializada.".to_owned())
            .and_then(|session| write_suite_manifest(session, false, None));
        if let Err(error) = initial_manifest_result {
            self.session = None;
            return Err(format!("Não foi possível criar o JSON da bateria: {error}"));
        }
        Ok(())
    }

    pub fn manifest_path(&self) -> Option<PathBuf> {
        self.session
            .as_ref()
            .and_then(|session| suite_manifest_path(session).ok())
    }

    /// Moves the player around a square and returns the updated world position.
    /// The caller materializes nearby terrain chunks at each returned position.
    pub fn advance_preload_route(&mut self, current: Vec2, delta_seconds: f32) -> Vec2 {
        let Some(session) = self.session.as_mut() else {
            return current;
        };
        if session.phase != SuitePhase::Preloading {
            return current;
        }

        let target = session.waypoints[session.waypoint_index];
        let offset = target - current;
        let distance = offset.length();
        let max_step = SUITE_PLAYER_SPEED * delta_seconds.max(0.0);
        if distance <= max_step || distance <= f32::EPSILON {
            session.waypoint_index += 1;
            if session.waypoint_index >= session.waypoints.len() {
                session.phase = SuitePhase::Settling;
                return session.origin;
            }
            target
        } else {
            current + offset / distance * max_step
        }
    }

    pub fn advance_settling(&mut self, delta_seconds: f32) -> bool {
        let Some(session) = self.session.as_mut() else {
            return false;
        };
        if session.phase != SuitePhase::Settling {
            return false;
        }
        session.settle_remaining_seconds -= delta_seconds.max(0.0);
        if session.settle_remaining_seconds <= 0.0 {
            session.phase = SuitePhase::Ready;
            return true;
        }
        false
    }

    pub fn set_preload_chunk_count(&mut self, chunk_count: usize) {
        if let Some(session) = self.session.as_mut() {
            session.preload_chunk_count = Some(chunk_count);
        }
    }

    pub fn take_next_stage(&mut self) -> Option<SuiteStageConfig> {
        let session = self.session.as_mut()?;
        if session.phase != SuitePhase::Ready {
            return None;
        }
        let population = *session.populations.get(session.stage_index)?;
        session.phase = SuitePhase::Capturing;
        Some(SuiteStageConfig {
            fast: session.fast,
            trigger: session.trigger,
            mode: session.mode,
            suite_id: session.suite_id,
            index: session.stage_index + 1,
            total: session.populations.len(),
            population,
            warmup_seconds: session.warmup_seconds,
            measurement_seconds: session.measurement_seconds,
        })
    }

    /// Embeds a completed scenario's full metrics in the suite JSON.
    pub fn complete_scenario(
        &mut self,
        report: BenchmarkReport,
    ) -> Result<Option<PathBuf>, String> {
        let (is_final, manifest_path) = {
            let session = self
                .session
                .as_mut()
                .ok_or_else(|| "A bateria automatizada não está ativa.".to_owned())?;
            if session.phase != SuitePhase::Capturing {
                return Err("A bateria não estava aguardando um cenário.".to_owned());
            }

            let expected_index = session.stage_index + 1;
            let expected_population = session.populations[session.stage_index];
            if report.capture.suite_id != Some(session.suite_id)
                || report.capture.scenario_index != Some(expected_index)
                || report.capture.scenario_population != Some(expected_population)
            {
                return Err(
                    "O relatório recebido não corresponde ao cenário atual da bateria.".to_owned(),
                );
            }

            session.scenarios.push(SuiteScenarioRecord {
                index: expected_index,
                scenario_name: format!("Cenário {expected_index} — {expected_population} zumbis"),
                zombie_population: expected_population,
                status: "completed",
                benchmark_report: Some(report),
                error: None,
            });
            session.stage_index += 1;

            let is_final = session.stage_index >= session.populations.len();
            // The current scenario has already been stored. Mark the session
            // non-capturing before writing so a write failure can be aborted
            // safely without indexing past the final population.
            session.phase = SuitePhase::Ready;

            // Persist progress after every population. The same file contains
            // the complete report object for every finished scenario.
            let path = write_suite_manifest(session, is_final, None)?;
            (is_final, path)
        };

        if is_final {
            self.session = None;
            Ok(Some(manifest_path))
        } else {
            Ok(None)
        }
    }

    /// Saves a partial manifest and stops the suite after an allocation or runtime error.
    pub fn abort(&mut self, error: impl Into<String>) -> Result<Option<PathBuf>, String> {
        let Some(mut session) = self.session.take() else {
            return Ok(None);
        };
        let error = error.into();
        if session.phase == SuitePhase::Capturing {
            let population = session.populations[session.stage_index];
            session.scenarios.push(SuiteScenarioRecord {
                index: session.stage_index + 1,
                scenario_name: format!(
                    "Cenário {} — {} zumbis",
                    session.stage_index + 1,
                    population
                ),
                zombie_population: population,
                status: "failed",
                benchmark_report: None,
                error: Some(error.clone()),
            });
        }
        write_suite_manifest(&session, false, Some(error)).map(Some)
    }

    pub fn status_text(&self) -> Option<String> {
        let session = self.session.as_ref()?;
        Some(match session.phase {
            SuitePhase::Preloading => format!(
                "{} EXPLORANDO MAPA {}/4",
                session.trigger,
                session.waypoint_index.min(4)
            ),
            SuitePhase::Settling => format!("{} ESTABILIZANDO MAPA", session.trigger),
            SuitePhase::Ready => format!(
                "{} PREPARANDO CENARIO {}/{}",
                session.trigger,
                session.stage_index + 1,
                session.populations.len()
            ),
            SuitePhase::Capturing => format!(
                "{} CENARIO {}/{} | {} ZUMBIS",
                session.trigger,
                session.stage_index + 1,
                session.populations.len(),
                session.populations[session.stage_index]
            ),
        })
    }
}

fn suite_manifest_path(session: &BenchmarkSuiteSession) -> Result<PathBuf, String> {
    let base = env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(PathBuf::from))
        .or_else(|| env::current_dir().ok())
        .ok_or_else(|| "Não foi possível localizar a pasta do executável.".to_owned())?;
    let output_dir = base.join("benchmark-results");
    fs::create_dir_all(&output_dir)
        .map_err(|error| format!("Não foi possível criar '{}': {error}", output_dir.display()))?;

    let mode = session.mode.strip_prefix("suite-").unwrap_or(session.mode);
    Ok(output_dir.join(format!(
        "rendering-benchmark-suite-{}-{}.json",
        mode, session.suite_id
    )))
}

fn write_suite_manifest(
    session: &BenchmarkSuiteSession,
    completed: bool,
    error: Option<String>,
) -> Result<PathBuf, String> {
    let manifest = BenchmarkSuiteManifest {
        schema_version: 2,
        project: "Baluarte 2D",
        suite_id: session.suite_id,
        trigger: session.trigger,
        mode: session.mode,
        started_at_unix_ms: session.started_at_unix_ms,
        finished_at_unix_ms: unix_time_ms(),
        completed,
        scenario_count_expected: session.populations.len(),
        scenario_count_completed: session
            .scenarios
            .iter()
            .filter(|scenario| scenario.status == "completed")
            .count(),
        report_layout: "Cada item de scenarios contém o relatório completo do cenário em benchmark_report: contexto, resumo, amostras de recursos, tempos de GPU e métricas de cada frame.",
        warmup_seconds_per_scenario: session.warmup_seconds,
        measurement_seconds_per_scenario: session.measurement_seconds,
        populations: session.populations.clone(),
        preload_route_side_world_units: SUITE_PRELOAD_SIDE_WORLD_UNITS,
        settle_seconds_before_first_scenario: SUITE_SETTLE_SECONDS,
        loaded_chunks_after_preload: session.preload_chunk_count,
        scenarios: &session.scenarios,
        error,
    };
    let output_path = suite_manifest_path(session)?;

    // Stream to a temporary file so large per-frame datasets do not require
    // another full-size JSON byte buffer in memory.
    let temporary_path = output_path.with_extension("json.tmp");
    let file = fs::File::create(&temporary_path).map_err(|error| {
        format!(
            "Não foi possível criar '{}': {error}",
            temporary_path.display()
        )
    })?;
    let mut writer = std::io::BufWriter::new(file);
    serde_json::to_writer_pretty(&mut writer, &manifest)
        .map_err(|error| format!("Não foi possível gerar o JSON da bateria: {error}"))?;
    use std::io::Write;
    writer.flush().map_err(|error| {
        format!(
            "Não foi possível finalizar a gravação de '{}': {error}",
            temporary_path.display()
        )
    })?;
    writer.get_ref().sync_all().map_err(|error| {
        format!(
            "Não foi possível sincronizar '{}': {error}",
            temporary_path.display()
        )
    })?;
    drop(writer);

    // Replace the previous valid manifest only after the complete JSON is ready.
    if output_path.exists() {
        fs::remove_file(&output_path).map_err(|error| {
            format!(
                "Não foi possível substituir '{}': {error}",
                output_path.display()
            )
        })?;
    }
    fs::rename(&temporary_path, &output_path).map_err(|error| {
        format!(
            "Não foi possível finalizar '{}': {error}",
            output_path.display()
        )
    })?;
    Ok(output_path)
}

#[derive(Debug, Clone, Serialize)]
pub struct BenchmarkSystemInfo {
    pub operating_system: Option<String>,
    pub os_version: Option<String>,
    pub kernel_version: Option<String>,
    pub host_name: Option<String>,
    pub cpu_brand: Option<String>,
    pub logical_cpu_threads: usize,
    pub physical_cpu_cores: Option<usize>,
    pub total_ram_bytes: u64,
}

impl From<&SystemTelemetry> for BenchmarkSystemInfo {
    fn from(value: &SystemTelemetry) -> Self {
        Self {
            operating_system: value.operating_system.clone(),
            os_version: value.os_version.clone(),
            kernel_version: value.kernel_version.clone(),
            host_name: value.host_name.clone(),
            cpu_brand: value.cpu_brand.clone(),
            logical_cpu_threads: value.logical_cpu_threads,
            physical_cpu_cores: value.physical_cpu_cores,
            total_ram_bytes: value.total_ram_bytes,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BenchmarkWindowInfo {
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
    pub maximized: bool,
    pub monitor_name: Option<String>,
    pub monitor_width: Option<u32>,
    pub monitor_height: Option<u32>,
    pub monitor_refresh_hz: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BenchmarkSceneInfo {
    pub zombie_population: usize,
    pub horde_count: usize,
    pub spatial_bucket_count: usize,
    pub loaded_terrain_chunks: usize,
    pub placed_structures: usize,
    pub active_projectiles: usize,
    pub player_world: [f32; 2],
    pub camera_world: [f32; 2],
    pub camera_zoom: f32,
    pub day_time: String,
    pub day_period: String,
    /// True for both modes: the game clock and natural night-wave spawns are frozen.
    pub natural_spawning_suspended: bool,
    pub paused_at_start: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct BenchmarkContext {
    pub system: BenchmarkSystemInfo,
    pub graphics: GraphicsInfo,
    pub window_at_start: BenchmarkWindowInfo,
    pub scene_at_start: BenchmarkSceneInfo,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct FrameSample {
    pub frame_index: u64,
    /// Elapsed time from the first benchmark frame, excluding the warm-up.
    pub elapsed_ms: f64,
    /// Actual interval between consecutive redraw events, including event-loop waits.
    pub frame_delta_ms: f64,
    /// CPU wall time spent processing this redraw, excluding time before RedrawRequested.
    pub frame_cpu_ms: f64,
    pub fps_estimate: f64,

    pub player_camera_ms: f64,
    pub day_night_and_spawn_director_ms: f64,
    pub manual_mining_ms: f64,
    pub structure_target_setup_ms: f64,
    pub zombie_update_ms: f64,
    pub zombie_flow_field_ms: f64,
    pub zombie_hierarchical_routing_ms: f64,
    pub zombie_portal_flow_fields_ms: f64,
    pub zombie_spatial_hash_ms: f64,
    pub zombie_steering_ms: f64,
    pub zombie_integration_ms: f64,
    pub zombie_collision_ms: f64,
    pub mineradora_update_ms: f64,
    pub structure_attack_update_ms: f64,
    pub turret_update_ms: f64,
    pub simulation_total_ms: f64,
    pub simulation_steps: u32,
    pub render_list_build_ms: f64,
    pub title_update_ms: f64,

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
    pub surface_status: String,
    pub gpu_timestamp_submission_skipped: bool,

    pub zombie_population: usize,
    pub horde_count: usize,
    pub spatial_bucket_count: usize,
    pub visible_zombie_candidates: usize,
    pub zombies_drawn: usize,
    pub loaded_terrain_chunks: usize,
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
    pub placed_structures: usize,
    pub active_projectiles: usize,
    pub total_vertices: usize,
    pub world_vertices: usize,
    pub ui_vertices: usize,
    pub uploaded_vertex_bytes: usize,
    pub uploaded_zombie_instance_bytes: usize,
    pub draw_calls: usize,

    pub width: u32,
    pub height: u32,
    pub paused: bool,
    pub player_world: [f32; 2],
    pub camera_world: [f32; 2],
    pub camera_zoom: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResourceSample {
    pub elapsed_ms: f64,
    pub system_cpu_percent: f64,
    pub process_cpu_percent: Option<f64>,
    pub gpu_3d_percent: Option<f64>,
    pub system_ram_used_bytes: u64,
    pub system_ram_available_bytes: u64,
    pub process_ram_bytes: Option<u64>,
    pub process_virtual_memory_bytes: Option<u64>,
    pub logical_cpu_core_usage_percent: Vec<f64>,
}

impl ResourceSample {
    fn capture(elapsed_ms: f64, telemetry: &SystemTelemetry) -> Self {
        Self {
            elapsed_ms,
            system_cpu_percent: telemetry.system_cpu_percent as f64,
            process_cpu_percent: telemetry.process_cpu_percent.map(f64::from),
            gpu_3d_percent: telemetry.gpu_3d_percent.map(f64::from),
            system_ram_used_bytes: telemetry.system_ram_used_bytes,
            system_ram_available_bytes: telemetry.available_ram_bytes,
            process_ram_bytes: telemetry.process_ram_bytes,
            process_virtual_memory_bytes: telemetry.process_virtual_memory_bytes,
            logical_cpu_core_usage_percent: telemetry
                .logical_cpu_core_usage_percent
                .iter()
                .map(|value| *value as f64)
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct GpuSample {
    pub source_frame_index: u64,
    pub completed_at_elapsed_ms: f64,
    pub render_pass_ms: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TimingStatistics {
    pub samples: usize,
    pub min: f64,
    pub mean: f64,
    pub median: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
}

impl TimingStatistics {
    fn from_values(values: impl IntoIterator<Item = f64>) -> Self {
        let mut sorted = values
            .into_iter()
            .filter(|value| value.is_finite())
            .collect::<Vec<_>>();
        sorted.sort_by(f64::total_cmp);
        if sorted.is_empty() {
            return Self::default();
        }

        let len = sorted.len();
        let mean = sorted.iter().sum::<f64>() / len as f64;
        Self {
            samples: len,
            min: sorted[0],
            mean,
            median: percentile(&sorted, 0.50),
            p95: percentile(&sorted, 0.95),
            p99: percentile(&sorted, 0.99),
            max: sorted[len - 1],
        }
    }
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    let position = (sorted.len() - 1) as f64 * fraction.clamp(0.0, 1.0);
    let lower_index = position.floor() as usize;
    let upper_index = position.ceil() as usize;
    let blend = position - lower_index as f64;
    sorted[lower_index] + (sorted[upper_index] - sorted[lower_index]) * blend
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct BenchmarkSummary {
    pub recorded_frames: usize,
    pub measured_duration_ms: f64,
    pub average_fps: f64,
    /// Common 1% low approximation: 1000 divided by the 99th percentile frame interval.
    pub one_percent_low_fps: f64,
    pub frame_intervals_over_16_67ms: usize,
    pub frame_intervals_over_33_33ms: usize,
    pub frame_intervals_over_50ms: usize,
    pub frame_intervals_over_100ms: usize,
    pub gpu_timestamp_samples: usize,
    pub gpu_timestamp_frames_skipped: usize,
    pub average_visible_zombies: f64,
    pub peak_visible_zombies: usize,
    pub average_visible_terrain_tiles: f64,
    pub peak_visible_terrain_tiles: usize,
    pub average_visible_structures: f64,
    pub peak_visible_structures: usize,
    pub average_drawn_projectiles: f64,
    pub peak_drawn_projectiles: usize,
    pub frames_with_pause_menu: usize,
    pub frames_with_build_menu: usize,
    pub frames_with_player: usize,
    pub frames_with_performance_hud: usize,
    pub frames_with_resource_hud: usize,
    pub average_population: f64,
    pub maximum_population: usize,
    pub average_vertices_per_frame: f64,
    pub peak_vertices_per_frame: usize,
    pub average_upload_bytes_per_frame: f64,
    pub peak_upload_bytes_per_frame: usize,
    /// Per-stage wall-clock timing distributions in milliseconds, unless the key says otherwise.
    pub timings: BTreeMap<String, TimingStatistics>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ResourceSummary {
    pub samples: usize,
    pub system_cpu_percent: TimingStatistics,
    pub process_cpu_percent: TimingStatistics,
    pub gpu_3d_percent: TimingStatistics,
    pub system_ram_used_bytes: TimingStatistics,
    pub system_ram_available_bytes: TimingStatistics,
    pub process_ram_bytes: TimingStatistics,
    pub process_virtual_memory_bytes: TimingStatistics,
    pub logical_cpu_core_usage_percent: Vec<TimingStatistics>,
    pub peak_system_ram_used_bytes: u64,
    pub peak_process_ram_bytes: Option<u64>,
    pub peak_process_virtual_memory_bytes: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct BenchmarkReport {
    schema_version: u32,
    generated_at_unix_ms: u128,
    started_at_unix_ms: u128,
    project: String,
    project_version: String,
    git_commit: Option<String>,
    build_profile: &'static str,
    capture: CaptureConfiguration,
    context: BenchmarkContext,
    summary: BenchmarkSummary,
    resources: ResourceSummary,
    resource_samples: Vec<ResourceSample>,
    gpu_samples: Vec<GpuSample>,
    frame_samples: Vec<FrameSample>,
    measurement_notes: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
struct CaptureConfiguration {
    trigger: &'static str,
    mode: &'static str,
    warmup_seconds: f64,
    target_measurement_seconds: f64,
    measured_seconds: f64,
    completed_automatically: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    suite_id: Option<u128>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scenario_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scenario_population: Option<usize>,
}

struct BenchmarkSession {
    context: BenchmarkContext,
    mode: &'static str,
    trigger: &'static str,
    warmup_seconds: f64,
    measurement_seconds: f64,
    started_at_unix_ms: u128,
    suite_id: Option<u128>,
    scenario_index: Option<usize>,
    scenario_population: Option<usize>,
    total_elapsed_ms: f64,
    measured_elapsed_ms: f64,
    next_resource_sample_ms: f64,
    frames: Vec<FrameSample>,
    resources: Vec<ResourceSample>,
    gpu_samples: Vec<GpuSample>,
    completed_automatically: bool,
}

#[derive(Default)]
pub struct RenderBenchmark {
    session: Option<BenchmarkSession>,
}

impl RenderBenchmark {
    pub fn is_active(&self) -> bool {
        self.session.is_some()
    }

    pub fn status_text(&self) -> Option<String> {
        let session = self.session.as_ref()?;
        let warmup_ms = session.warmup_seconds * 1_000.0;
        if session.total_elapsed_ms < warmup_ms {
            let remaining = warmup_ms - session.total_elapsed_ms;
            Some(format!("BENCH AQUECIMENTO {:.1}s", remaining / 1_000.0))
        } else {
            let remaining =
                (session.measurement_seconds * 1_000.0 - session.measured_elapsed_ms).max(0.0);
            Some(format!("BENCH GRAVANDO {:.0}s", remaining / 1_000.0))
        }
    }

    pub fn start(&mut self, context: BenchmarkContext, fast: bool) -> Result<(), String> {
        let (mode, trigger, warmup_seconds, measurement_seconds) = if fast {
            (
                "fast",
                "F7",
                FAST_BENCHMARK_WARMUP_SECONDS,
                FAST_BENCHMARK_MEASURE_SECONDS,
            )
        } else {
            (
                "full",
                "F6",
                BENCHMARK_WARMUP_SECONDS,
                BENCHMARK_MEASURE_SECONDS,
            )
        };
        self.start_config(
            context,
            mode,
            trigger,
            warmup_seconds,
            measurement_seconds,
            None,
            None,
            None,
        )
    }

    pub fn start_suite_stage(
        &mut self,
        context: BenchmarkContext,
        stage: SuiteStageConfig,
    ) -> Result<(), String> {
        self.start_config(
            context,
            stage.mode,
            stage.trigger,
            stage.warmup_seconds,
            stage.measurement_seconds,
            Some(stage.suite_id),
            Some(stage.index),
            Some(stage.population),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn start_config(
        &mut self,
        context: BenchmarkContext,
        mode: &'static str,
        trigger: &'static str,
        warmup_seconds: f64,
        measurement_seconds: f64,
        suite_id: Option<u128>,
        scenario_index: Option<usize>,
        scenario_population: Option<usize>,
    ) -> Result<(), String> {
        if self.session.is_some() {
            return Err("Já existe um benchmark em andamento.".to_owned());
        }

        self.session = Some(BenchmarkSession {
            context,
            mode,
            trigger,
            warmup_seconds,
            measurement_seconds,
            started_at_unix_ms: unix_time_ms(),
            suite_id,
            scenario_index,
            scenario_population,
            total_elapsed_ms: 0.0,
            measured_elapsed_ms: 0.0,
            next_resource_sample_ms: 0.0,
            frames: Vec::with_capacity(16_000),
            resources: Vec::with_capacity(64),
            gpu_samples: Vec::with_capacity(2_000),
            completed_automatically: false,
        });
        Ok(())
    }

    /// Records one rendered frame. The first three seconds are warm-up and are excluded.
    /// Returns a path when the timed capture finishes and its JSON report is written.
    pub fn record_frame(
        &mut self,
        mut frame: FrameSample,
        telemetry: &SystemTelemetry,
        gpu_sample: Option<GpuTimingSample>,
    ) -> Option<Result<BenchmarkReport, String>> {
        let session = self.session.as_mut()?;
        let delta_ms = frame.frame_delta_ms.max(0.0);
        let elapsed_before = session.total_elapsed_ms;
        let elapsed_after = elapsed_before + delta_ms;
        session.total_elapsed_ms = elapsed_after;

        let warmup_ms = session.warmup_seconds * 1_000.0;
        if elapsed_after <= warmup_ms {
            return None;
        }

        let measured_delta_ms = elapsed_after - elapsed_before.max(warmup_ms);
        session.measured_elapsed_ms += measured_delta_ms.max(0.0);
        frame.frame_index = session.frames.len() as u64;
        frame.elapsed_ms = session.measured_elapsed_ms;
        session.frames.push(frame);

        if session.measured_elapsed_ms >= session.next_resource_sample_ms {
            session.resources.push(ResourceSample::capture(
                session.measured_elapsed_ms,
                telemetry,
            ));
            while session.next_resource_sample_ms <= session.measured_elapsed_ms {
                session.next_resource_sample_ms += 500.0;
            }
        }

        if let Some(sample) = gpu_sample {
            session.gpu_samples.push(GpuSample {
                source_frame_index: sample.source_frame_index,
                completed_at_elapsed_ms: session.measured_elapsed_ms,
                render_pass_ms: sample.render_pass_ms,
            });
        }

        if session.measured_elapsed_ms >= session.measurement_seconds * 1_000.0 {
            if let Some(session) = self.session.as_mut() {
                session.completed_automatically = true;
            }
            return Some(self.finish());
        }
        None
    }

    /// Manually stops and saves the current run. F6 starts a new run or stops this one.
    pub fn finish(&mut self) -> Result<BenchmarkReport, String> {
        let session = self
            .session
            .take()
            .ok_or_else(|| "Não existe benchmark em andamento.".to_owned())?;
        if session.frames.is_empty() {
            return Err("O benchmark foi encerrado antes de terminar o aquecimento.".to_owned());
        }
        Ok(build_report(session))
    }
}

fn unix_time_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis())
}

fn build_report(session: BenchmarkSession) -> BenchmarkReport {
    let summary = summarize(
        &session.frames,
        &session.gpu_samples,
        session.measured_elapsed_ms,
    );
    let resources = summarize_resources(&session.resources);
    BenchmarkReport {
        schema_version: 1,
        generated_at_unix_ms: unix_time_ms(),
        started_at_unix_ms: session.started_at_unix_ms,
        project: "Baluarte 2D".to_owned(),
        project_version: env!("CARGO_PKG_VERSION").to_owned(),
        git_commit: env::var("BALUARTE_GIT_COMMIT")
            .ok()
            .or_else(|| option_env!("BALUARTE_GIT_COMMIT").map(str::to_owned)),
        build_profile: if cfg!(debug_assertions) { "debug" } else { "release" },
        capture: CaptureConfiguration {
            trigger: session.trigger,
            mode: session.mode,
            warmup_seconds: session.warmup_seconds,
            target_measurement_seconds: session.measurement_seconds,
            measured_seconds: session.measured_elapsed_ms / 1_000.0,
            completed_automatically: session.completed_automatically,
            suite_id: session.suite_id,
            scenario_index: session.scenario_index,
            scenario_population: session.scenario_population,
        },
        context: session.context,
        summary,
        resources,
        resource_samples: session.resources,
        gpu_samples: session.gpu_samples,
        frame_samples: session.frames,
        measurement_notes: vec![
            "Full and fast modes collect the same per-frame, CPU, GPU, memory, hardware, scene and visual-composition metrics. Fast mode shortens only warm-up and elapsed capture duration; it does not disable metric categories or reduce per-frame instrumentation.",
            "Fast mode produces fewer total samples because it runs for less time. Use full mode for more stable percentile and resource statistics; use fast mode for quick diagnosis and iteration.",
            "frame_delta_ms measures the interval between redraw events and includes event-loop/presentation pacing.",
            "frame_cpu_ms measures CPU wall time from RedrawRequested through the renderer call; it excludes the wait before the event.",
            "surface_acquire_ms measures CPU time spent acquiring the swapchain texture; it can expose presentation back-pressure.",
            "present_call_ms is CPU time spent in pre_present_notify/present, not a GPU completion or scan-out measurement.",
            "GPU render-pass timestamps are asynchronous and measure the render pass only; they do not include swapchain waiting or display scan-out.",
            "GPU timestamp support depends on the selected adapter. Missing values mean unsupported or a readback was not available.",
            "Process CPU may exceed 100 percent when multiple CPU cores are used. System CPU is a machine-wide percentage; per-logical-core utilization is also sampled.",
            "The GPU 3D utilization value is the Windows GPU Engine performance-counter aggregate and can be unavailable on other systems.",
            "The in-game day/night clock and natural night-wave director are suspended from benchmark start through the final captured frame, so F6 and F7 cannot cross a day/night transition or spawn a natural horde during measurement.",
            "Existing zombies continue to simulate normally during capture. The starting zombie population is recorded in context and per-frame population samples expose any changes.",
            "Manual debug zombie spawn (Z), clear (X), and pause-menu population changes are blocked while a benchmark is active to prevent accidental population changes.",
            "The three-second warm-up is excluded from frame and resource samples. Paused frames are retained and explicitly marked.",
            "Per-frame visual composition counts describe rendered terrain tile types, visible structure types, visible projectiles, player marker, pause/build menus and HUD overlays; these are renderer-side counts, not screenshots or pixel-level image analysis.",
            "Visible terrain counts come from the same camera bounds and tile loop used to create terrain geometry; structures and projectiles are counted only when their visuals are appended.",
            "No gameplay, camera, population, resolution, or simulation settings are changed by benchmark capture.",
        ],
    }
}

/// Saves a standalone report used by the manual F6/F7 benchmarks.
pub fn write_standalone_report(report: BenchmarkReport) -> Result<PathBuf, String> {
    let mode = report.capture.mode;
    if mode.starts_with("suite-") {
        return Err(
            "Relatórios das baterias F8/F9 devem ser salvos no JSON unificado da bateria."
                .to_owned(),
        );
    }

    let base = env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(PathBuf::from))
        .or_else(|| env::current_dir().ok())
        .ok_or_else(|| "Não foi possível localizar a pasta do executável.".to_owned())?;
    let output_dir = base.join("benchmark-results");
    fs::create_dir_all(&output_dir)
        .map_err(|error| format!("Não foi possível criar '{}': {error}", output_dir.display()))?;
    let output_path = output_dir.join(format!(
        "rendering-benchmark-{}-{}.json",
        mode, report.generated_at_unix_ms
    ));
    let json = serde_json::to_vec_pretty(&report)
        .map_err(|error| format!("Não foi possível gerar o JSON do benchmark: {error}"))?;
    fs::write(&output_path, json).map_err(|error| {
        format!(
            "Não foi possível salvar '{}': {error}",
            output_path.display()
        )
    })?;
    Ok(output_path)
}

fn summarize(
    frames: &[FrameSample],
    gpu_samples: &[GpuSample],
    measured_elapsed_ms: f64,
) -> BenchmarkSummary {
    let collect =
        |select: fn(&FrameSample) -> f64| TimingStatistics::from_values(frames.iter().map(select));
    let mut timings = BTreeMap::new();
    let stages: [(&str, fn(&FrameSample) -> f64); 30] = [
        ("frame_delta_ms", |f: &FrameSample| f.frame_delta_ms),
        ("frame_cpu_ms", |f: &FrameSample| f.frame_cpu_ms),
        ("player_camera_ms", |f: &FrameSample| f.player_camera_ms),
        ("day_night_and_spawn_director_ms", |f: &FrameSample| {
            f.day_night_and_spawn_director_ms
        }),
        ("manual_mining_ms", |f: &FrameSample| f.manual_mining_ms),
        ("structure_target_setup_ms", |f: &FrameSample| {
            f.structure_target_setup_ms
        }),
        ("simulation_total_ms", |f: &FrameSample| {
            f.simulation_total_ms
        }),
        ("zombie_update_ms", |f: &FrameSample| f.zombie_update_ms),
        ("zombie_flow_field_ms", |f: &FrameSample| {
            f.zombie_flow_field_ms
        }),
        ("zombie_hierarchical_routing_ms", |f: &FrameSample| {
            f.zombie_hierarchical_routing_ms
        }),
        ("zombie_portal_flow_fields_ms", |f: &FrameSample| {
            f.zombie_portal_flow_fields_ms
        }),
        ("zombie_spatial_hash_ms", |f: &FrameSample| {
            f.zombie_spatial_hash_ms
        }),
        ("zombie_steering_ms", |f: &FrameSample| f.zombie_steering_ms),
        ("zombie_integration_ms", |f: &FrameSample| {
            f.zombie_integration_ms
        }),
        ("zombie_collision_ms", |f: &FrameSample| {
            f.zombie_collision_ms
        }),
        ("mineradora_update_ms", |f: &FrameSample| {
            f.mineradora_update_ms
        }),
        ("structure_attack_update_ms", |f: &FrameSample| {
            f.structure_attack_update_ms
        }),
        ("turret_update_ms", |f: &FrameSample| f.turret_update_ms),
        ("render_list_build_ms", |f: &FrameSample| {
            f.render_list_build_ms
        }),
        ("title_update_ms", |f: &FrameSample| f.title_update_ms),
        ("render_cpu_total_ms", |f: &FrameSample| {
            f.render_cpu_total_ms
        }),
        ("surface_acquire_ms", |f: &FrameSample| f.surface_acquire_ms),
        ("terrain_build_ms", |f: &FrameSample| f.terrain_build_ms),
        ("structures_build_ms", |f: &FrameSample| {
            f.structures_build_ms
        }),
        ("zombie_instance_build_ms", |f: &FrameSample| {
            f.zombie_instance_build_ms
        }),
        ("projectile_player_build_ms", |f: &FrameSample| {
            f.projectile_player_build_ms
        }),
        ("ui_build_ms", |f: &FrameSample| f.ui_build_ms),
        ("buffer_upload_ms", |f: &FrameSample| f.buffer_upload_ms),
        ("command_encode_submit_ms", |f: &FrameSample| {
            f.command_encode_submit_ms
        }),
        ("present_call_ms", |f: &FrameSample| f.present_call_ms),
    ];
    for (name, select) in stages {
        timings.insert(name.to_owned(), collect(select));
    }
    timings.insert(
        "gpu_render_pass_ms".to_owned(),
        TimingStatistics::from_values(gpu_samples.iter().map(|sample| sample.render_pass_ms)),
    );

    let frame_intervals = frames
        .iter()
        .map(|frame| frame.frame_delta_ms)
        .collect::<Vec<_>>();
    let frame_stats = TimingStatistics::from_values(frame_intervals.iter().copied());
    let recorded_frames = frames.len();
    let mean = |select: fn(&FrameSample) -> f64| {
        if recorded_frames == 0 {
            0.0
        } else {
            frames.iter().map(select).sum::<f64>() / recorded_frames as f64
        }
    };
    let average_upload =
        mean(|frame| (frame.uploaded_vertex_bytes + frame.uploaded_zombie_instance_bytes) as f64);
    let max_upload = frames
        .iter()
        .map(|frame| frame.uploaded_vertex_bytes + frame.uploaded_zombie_instance_bytes)
        .max()
        .unwrap_or(0);
    BenchmarkSummary {
        recorded_frames,
        measured_duration_ms: measured_elapsed_ms,
        average_fps: if measured_elapsed_ms > 0.0 {
            recorded_frames as f64 / (measured_elapsed_ms / 1_000.0)
        } else {
            0.0
        },
        one_percent_low_fps: if frame_stats.p99 > 0.0 {
            1_000.0 / frame_stats.p99
        } else {
            0.0
        },
        frame_intervals_over_16_67ms: frame_intervals
            .iter()
            .filter(|value| **value > 16.67)
            .count(),
        frame_intervals_over_33_33ms: frame_intervals
            .iter()
            .filter(|value| **value > 33.33)
            .count(),
        frame_intervals_over_50ms: frame_intervals
            .iter()
            .filter(|value| **value > 50.0)
            .count(),
        frame_intervals_over_100ms: frame_intervals
            .iter()
            .filter(|value| **value > 100.0)
            .count(),
        gpu_timestamp_samples: gpu_samples.len(),
        gpu_timestamp_frames_skipped: frames
            .iter()
            .filter(|frame| frame.gpu_timestamp_submission_skipped)
            .count(),
        average_visible_zombies: mean(|frame| frame.zombies_drawn as f64),
        peak_visible_zombies: frames
            .iter()
            .map(|frame| frame.zombies_drawn)
            .max()
            .unwrap_or(0),
        average_visible_terrain_tiles: mean(|frame| frame.terrain_tiles_drawn as f64),
        peak_visible_terrain_tiles: frames
            .iter()
            .map(|frame| frame.terrain_tiles_drawn)
            .max()
            .unwrap_or(0),
        average_visible_structures: mean(|frame| {
            (frame.visible_walls
                + frame.visible_turrets
                + frame.visible_alarms
                + frame.visible_mineradoras) as f64
        }),
        peak_visible_structures: frames
            .iter()
            .map(|frame| {
                frame.visible_walls
                    + frame.visible_turrets
                    + frame.visible_alarms
                    + frame.visible_mineradoras
            })
            .max()
            .unwrap_or(0),
        average_drawn_projectiles: mean(|frame| frame.projectiles_drawn as f64),
        peak_drawn_projectiles: frames
            .iter()
            .map(|frame| frame.projectiles_drawn)
            .max()
            .unwrap_or(0),
        frames_with_pause_menu: frames.iter().filter(|frame| frame.pause_menu_drawn).count(),
        frames_with_build_menu: frames.iter().filter(|frame| frame.build_menu_drawn).count(),
        frames_with_player: frames.iter().filter(|frame| frame.player_drawn).count(),
        frames_with_performance_hud: frames
            .iter()
            .filter(|frame| frame.performance_hud_drawn)
            .count(),
        frames_with_resource_hud: frames
            .iter()
            .filter(|frame| frame.resource_hud_drawn)
            .count(),
        average_population: mean(|frame| frame.zombie_population as f64),
        maximum_population: frames
            .iter()
            .map(|frame| frame.zombie_population)
            .max()
            .unwrap_or(0),
        average_vertices_per_frame: mean(|frame| frame.total_vertices as f64),
        peak_vertices_per_frame: frames
            .iter()
            .map(|frame| frame.total_vertices)
            .max()
            .unwrap_or(0),
        average_upload_bytes_per_frame: average_upload,
        peak_upload_bytes_per_frame: max_upload,
        timings,
    }
}

fn summarize_resources(samples: &[ResourceSample]) -> ResourceSummary {
    let stats = |values: Vec<f64>| TimingStatistics::from_values(values);
    let optional = |select: fn(&ResourceSample) -> Option<f64>| {
        stats(samples.iter().filter_map(select).collect())
    };
    let process_ram = samples
        .iter()
        .filter_map(|sample| sample.process_ram_bytes)
        .collect::<Vec<_>>();
    let process_virtual_memory = samples
        .iter()
        .filter_map(|sample| sample.process_virtual_memory_bytes)
        .collect::<Vec<_>>();
    let maximum_cpu_core_count = samples
        .iter()
        .map(|sample| sample.logical_cpu_core_usage_percent.len())
        .max()
        .unwrap_or(0);
    let logical_cpu_core_usage_percent = (0..maximum_cpu_core_count)
        .map(|core_index| {
            stats(
                samples
                    .iter()
                    .filter_map(|sample| {
                        sample
                            .logical_cpu_core_usage_percent
                            .get(core_index)
                            .copied()
                    })
                    .collect(),
            )
        })
        .collect();
    ResourceSummary {
        samples: samples.len(),
        system_cpu_percent: stats(samples.iter().map(|s| s.system_cpu_percent).collect()),
        process_cpu_percent: optional(|s| s.process_cpu_percent),
        gpu_3d_percent: optional(|s| s.gpu_3d_percent),
        system_ram_used_bytes: stats(
            samples
                .iter()
                .map(|s| s.system_ram_used_bytes as f64)
                .collect(),
        ),
        system_ram_available_bytes: stats(
            samples
                .iter()
                .map(|s| s.system_ram_available_bytes as f64)
                .collect(),
        ),
        process_ram_bytes: stats(process_ram.iter().map(|value| *value as f64).collect()),
        process_virtual_memory_bytes: stats(
            process_virtual_memory
                .iter()
                .map(|value| *value as f64)
                .collect(),
        ),
        logical_cpu_core_usage_percent,
        peak_system_ram_used_bytes: samples
            .iter()
            .map(|s| s.system_ram_used_bytes)
            .max()
            .unwrap_or(0),
        peak_process_ram_bytes: process_ram.iter().copied().max(),
        peak_process_virtual_memory_bytes: process_virtual_memory.iter().copied().max(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automated_suite_population_lists_and_capture_durations_are_fixed() {
        assert_eq!(FAST_SUITE_POPULATIONS, &[0, 1_000, 10_000, 100_000]);
        assert_eq!(FULL_SUITE_POPULATIONS, &[0, 1_000, 10_000, 50_000, 100_000]);
        assert_eq!(FAST_SUITE_WARMUP_SECONDS, 5.0);
        assert_eq!(FAST_SUITE_MEASURE_SECONDS, 15.0);
        assert_eq!(FULL_SUITE_WARMUP_SECONDS, 10.0);
        assert_eq!(FULL_SUITE_MEASURE_SECONDS, 60.0);
    }

    #[test]
    fn automated_suite_preload_route_returns_player_to_origin() {
        let origin = Vec2::new(-250.0, 375.0);
        let mut suite = BenchmarkSuite::default();
        suite.start(true, origin).unwrap();

        let mut position = origin;
        for _ in 0..4 {
            position = suite.advance_preload_route(position, 6.0);
        }

        assert_eq!(position, origin);
        assert!(suite.is_settling());
        assert!(!suite.advance_settling(1.0));
        assert!(suite.advance_settling(1.0));

        let first = suite.take_next_stage().unwrap();
        assert_eq!(first.trigger, "F8");
        assert_eq!(first.index, 1);
        assert_eq!(first.total, 4);
        assert_eq!(first.population, 0);
        assert_eq!(first.warmup_seconds, 5.0);
        assert_eq!(first.measurement_seconds, 15.0);
    }

    #[test]
    fn full_automated_suite_uses_full_capture_timing() {
        let mut suite = BenchmarkSuite::default();
        suite.start(false, Vec2::ZERO).unwrap();

        let mut position = Vec2::ZERO;
        for _ in 0..4 {
            position = suite.advance_preload_route(position, 6.0);
        }
        assert!(suite.advance_settling(SUITE_SETTLE_SECONDS));

        let first = suite.take_next_stage().unwrap();
        assert_eq!(first.trigger, "F9");
        assert_eq!(first.total, 5);
        assert_eq!(first.population, 0);
        assert_eq!(first.warmup_seconds, 10.0);
        assert_eq!(first.measurement_seconds, 60.0);
    }

    fn test_suite_report(suite_id: u128, index: usize, population: usize) -> BenchmarkReport {
        BenchmarkReport {
            schema_version: 1,
            generated_at_unix_ms: index as u128,
            started_at_unix_ms: index as u128,
            project: "Baluarte 2D".to_owned(),
            project_version: "test".to_owned(),
            git_commit: None,
            build_profile: "test",
            capture: CaptureConfiguration {
                trigger: "F8",
                mode: "suite-fast",
                warmup_seconds: FAST_SUITE_WARMUP_SECONDS,
                target_measurement_seconds: FAST_SUITE_MEASURE_SECONDS,
                measured_seconds: FAST_SUITE_MEASURE_SECONDS,
                completed_automatically: true,
                suite_id: Some(suite_id),
                scenario_index: Some(index),
                scenario_population: Some(population),
            },
            context: BenchmarkContext {
                system: BenchmarkSystemInfo {
                    operating_system: None,
                    os_version: None,
                    kernel_version: None,
                    host_name: None,
                    cpu_brand: None,
                    logical_cpu_threads: 0,
                    physical_cpu_cores: None,
                    total_ram_bytes: 0,
                },
                graphics: GraphicsInfo {
                    adapter_name: "test".to_owned(),
                    adapter_driver: "test".to_owned(),
                    adapter_driver_info: "test".to_owned(),
                    vendor_id: 0,
                    device_id: 0,
                    device_type: "test".to_owned(),
                    backend: "test".to_owned(),
                    surface_format: "test".to_owned(),
                    present_mode: "test".to_owned(),
                    desired_maximum_frame_latency: 1,
                    max_buffer_size_bytes: 0,
                    gpu_timestamp_queries_supported: false,
                    gpu_timestamp_period_ns: None,
                },
                window_at_start: BenchmarkWindowInfo {
                    width: 1280,
                    height: 720,
                    scale_factor: 1.0,
                    maximized: false,
                    monitor_name: None,
                    monitor_width: None,
                    monitor_height: None,
                    monitor_refresh_hz: None,
                },
                scene_at_start: BenchmarkSceneInfo {
                    zombie_population: population,
                    horde_count: 0,
                    spatial_bucket_count: 0,
                    loaded_terrain_chunks: 9,
                    placed_structures: 0,
                    active_projectiles: 0,
                    player_world: [0.0, 0.0],
                    camera_world: [0.0, 0.0],
                    camera_zoom: 1.0,
                    day_time: "12:00".to_owned(),
                    day_period: "day".to_owned(),
                    natural_spawning_suspended: true,
                    paused_at_start: false,
                },
            },
            summary: BenchmarkSummary::default(),
            resources: ResourceSummary::default(),
            resource_samples: Vec::new(),
            gpu_samples: Vec::new(),
            frame_samples: vec![FrameSample {
                zombie_population: population,
                frame_cpu_ms: index as f64,
                ..FrameSample::default()
            }],
            measurement_notes: vec!["synthetic unit-test report"],
        }
    }

    #[test]
    fn suite_manifest_is_created_immediately_and_updated_after_each_scenario() {
        let mut suite = BenchmarkSuite::default();
        suite.start(true, Vec2::ZERO).unwrap();

        let manifest_path = suite.manifest_path().unwrap();
        let initial: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        assert_eq!(initial["completed"], false);
        assert_eq!(initial["scenarios"].as_array().unwrap().len(), 0);

        let mut position = Vec2::ZERO;
        for _ in 0..4 {
            position = suite.advance_preload_route(position, 6.0);
        }
        assert!(suite.advance_settling(SUITE_SETTLE_SECONDS));

        let suite_id = suite.session.as_ref().unwrap().suite_id;
        for (index, population) in FAST_SUITE_POPULATIONS.iter().copied().enumerate() {
            let stage = suite.take_next_stage().unwrap();
            assert_eq!(stage.index, index + 1);
            assert_eq!(stage.population, population);
            let report = test_suite_report(suite_id, index + 1, population);
            let result = suite.complete_scenario(report).unwrap();

            let current: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
            assert_eq!(current["scenarios"].as_array().unwrap().len(), index + 1);
            assert_eq!(
                current["completed"],
                index + 1 == FAST_SUITE_POPULATIONS.len()
            );
            assert_eq!(current["scenarios"][index]["zombie_population"], population);
            assert_eq!(
                current["scenarios"][index]["benchmark_report"]["capture"]["scenario_index"],
                index + 1
            );
            assert_eq!(
                current["scenarios"][index]["benchmark_report"]["frame_samples"][0]
                    ["zombie_population"],
                population
            );

            if index + 1 == FAST_SUITE_POPULATIONS.len() {
                assert_eq!(result, Some(manifest_path.clone()));
            } else {
                assert_eq!(result, None);
            }
        }

        let final_manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        assert_eq!(final_manifest["completed"], true);
        assert_eq!(
            final_manifest["scenarios"].as_array().unwrap().len(),
            FAST_SUITE_POPULATIONS.len()
        );
        assert_eq!(
            final_manifest["scenario_count_completed"],
            FAST_SUITE_POPULATIONS.len()
        );
        assert_eq!(
            final_manifest["scenarios"][3]["benchmark_report"]["capture"]["scenario_population"],
            100_000
        );
        std::fs::remove_file(manifest_path).unwrap();
    }

    #[test]
    fn timing_statistics_use_interpolated_percentiles() {
        let stats = TimingStatistics::from_values((1..=10).map(f64::from));
        assert_eq!(stats.samples, 10);
        assert_eq!(stats.min, 1.0);
        assert_eq!(stats.max, 10.0);
        assert_eq!(stats.mean, 5.5);
        assert_eq!(stats.median, 5.5);
        assert!((stats.p95 - 9.55).abs() < f64::EPSILON * 10.0);
        assert!((stats.p99 - 9.91).abs() < f64::EPSILON * 10.0);
    }

    #[test]
    fn timing_statistics_handle_empty_input() {
        let stats = TimingStatistics::from_values(std::iter::empty::<f64>());
        assert_eq!(stats.samples, 0);
        assert_eq!(stats.mean, 0.0);
        assert_eq!(stats.p95, 0.0);
    }
}
