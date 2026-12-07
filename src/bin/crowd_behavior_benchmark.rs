//! Independent benchmark for dense zombie crowd behavior.
//!
//! This binary does not replace or alter F6-F9. Each case gets a fresh crowd
//! initialized from the same deterministic grid and one behavior configuration.

#[path = "../zombies.rs"]
mod zombies;

use std::{
    env,
    error::Error,
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use glam::Vec2;
use serde::Serialize;
use sysinfo::{get_current_pid, ProcessesToUpdate, System};
use zombies::{
    CrowdBehaviorConfig, CrowdSolver, SeparationMode, ZombieBehaviorMetrics, ZombieCrowd,
    ZombieFrameDiagnostics, MAX_NEIGHBOR_CANDIDATES_PER_BUCKET,
};

const FIXED_STEP_SECONDS: f32 = 1.0 / 20.0;
const SIMULATION_HZ: usize = 20;
const DEFAULT_ZOMBIES: usize = 100_000;
const DEFAULT_WARMUP_SECONDS: usize = 3;
const DEFAULT_MEASURE_SECONDS: usize = 20;
const METRIC_SAMPLE_INTERVAL_FRAMES: usize = SIMULATION_HZ;
const RESOURCE_SAMPLE_INTERVAL_FRAMES: usize = SIMULATION_HZ * 5;
const DEFAULT_OUTPUT: &str = "benchmark-results/crowd-behavior-benchmark.json";
const SPAWN_SPACING_WORLD_UNITS: f32 = 20.0;

#[derive(Debug)]
struct Options {
    output: PathBuf,
    zombies: usize,
    warmup_seconds: usize,
    measure_seconds: usize,
    scenarios: Vec<Scenario>,
    rayon_threads: Option<usize>,
    parallel_min_zombies_override: Option<usize>,
    tests_passed: bool,
}

#[derive(Debug, Clone, Copy)]
enum Scenario {
    ConvergingCenter,
    OneWayFlow,
    SpawnOverlap,
    NarrowPassage,
}

impl Scenario {
    fn id(self) -> &'static str {
        match self {
            Self::ConvergingCenter => "converging_center",
            Self::OneWayFlow => "one_way_flow_control",
            Self::SpawnOverlap => "spawn_overlap_recovery",
            Self::NarrowPassage => "narrow_passage_bottleneck",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::ConvergingCenter => {
                "A deterministic grid converges on a stationary center target to reveal compression and crowd pressure."
            }
            Self::OneWayFlow => {
                "The identical starting grid moves toward a distant target in one direction; this is a control for ordinary group translation."
            }
            Self::SpawnOverlap => {
                "A small controlled population starts at exactly the same position, isolating recovery from initial deep overlap before moving toward a distant target."
            }
            Self::NarrowPassage => {
                "100k zombies start 3500 world units before a long wall and must cross its three-navigation-cell opening during the measurement window; the wall extends beyond the spawn formation to prevent routing around its ends."
            }
        }
    }

    fn population(self, requested: usize) -> usize {
        match self {
            Self::SpawnOverlap => requested.min(256),
            _ => requested,
        }
    }

    fn target(self) -> Vec2 {
        match self {
            Self::ConvergingCenter => Vec2::ZERO,
            Self::OneWayFlow | Self::SpawnOverlap => Vec2::new(12_000.0, 0.0),
            Self::NarrowPassage => Vec2::new(3_500.0, 0.0),
        }
    }
}

struct BehaviorCase {
    id: &'static str,
    name: &'static str,
    purpose: &'static str,
    config: CrowdBehaviorConfig,
}

#[allow(unused_variables)] // Retained experimental configs can be re-enabled for focused manual runs.
fn behavior_cases() -> Vec<BehaviorCase> {
    // Spatial Hash is the shared baseline infrastructure and remains enabled
    // in every case. The baseline isolates Steering from the optional techniques.
    let mut steering = CrowdBehaviorConfig::default();
    steering.collision_enabled = false;
    steering.staggered_updates_enabled = false;

    let mut solid_collisions = steering;
    solid_collisions.collision_enabled = true;

    let mut stuck_detection = steering;
    stuck_detection.stuck_detection_enabled = true;

    let mut sleep_wake = steering;
    sleep_wake.sleep_wake_enabled = true;

    let mut event_driven = steering;
    event_driven.event_driven_movement = true;

    let mut staggered_updates = steering;
    staggered_updates.staggered_updates_enabled = true;

    let mut combined = steering;
    combined.collision_enabled = true;
    combined.stuck_detection_enabled = true;
    combined.sleep_wake_enabled = true;
    combined.event_driven_movement = true;
    combined.staggered_updates_enabled = true;

    vec![
        BehaviorCase {
            id: "steering_baseline",
            name: "Steering + Spatial Hash",
            purpose: "Base de comparação: Steering e Spatial Hash, sem colisões sólidas ou otimizações adicionais.",
            config: steering,
        },
        BehaviorCase {
            id: "steering_solid_collisions",
            name: "Steering + colisões sólidas",
            purpose: "Adiciona somente a resolução posicional de colisões à base.",
            config: solid_collisions,
        },
        BehaviorCase {
            id: "steering_stuck_detection",
            name: "Steering + Stuck Detection",
            purpose: "Detecta zumbis bloqueados sem colocá-los para dormir.",
            config: stuck_detection,
        },
        BehaviorCase {
            id: "steering_sleep_wake",
            name: "Steering + Sleep/Wake",
            purpose: "Detecta bloqueios e suspende temporariamente a atualização dos zumbis presos.",
            config: sleep_wake,
        },
        BehaviorCase {
            id: "steering_event_driven",
            name: "Steering + Event-Driven Movement",
            purpose: "Recalcula steering somente quando muda a célula, o alvo ou a revisão da navegação.",
            config: event_driven,
        },
        BehaviorCase {
            id: "steering_staggered_updates",
            name: "Steering + Staggered Updates",
            purpose: "Distribui as atualizações LOD entre ticks, sem alterar as bandas de LOD.",
            config: staggered_updates,
        },
        BehaviorCase {
            id: "steering_all_techniques",
            name: "Steering + todas as técnicas",
            purpose: "Combina colisões sólidas, Stuck Detection, Sleep/Wake, Event-Driven Movement e aplica Staggered Updates quando um evento invalida o steering.",
            config: combined,
        },
    ]
}

#[derive(Debug, Serialize)]
struct Report {
    schema_version: u32,
    benchmark: &'static str,
    independent_of_existing_benchmarks: bool,
    started_at_unix_ms: u128,
    finished_at_unix_ms: Option<u128>,
    completed: bool,
    git_commit: Option<String>,
    build_profile: &'static str,
    configuration: ReportConfiguration,
    system: SystemInfo,
    results: Vec<CaseReport>,
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct ReportConfiguration {
    zombies_per_case: usize,
    warmup_seconds: usize,
    measured_simulation_seconds: usize,
    fixed_simulation_hz: usize,
    deterministic_spawn_layout: &'static str,
    spawn_spacing_world_units: f32,
    metric_sample_interval_simulation_seconds: usize,
    max_neighbor_candidates_per_bucket: usize,
    scenarios: Vec<&'static str>,
    behavior_cases: Vec<&'static str>,
    rayon_worker_threads: usize,
    parallel_min_zombies_override: Option<usize>,
    functional_tests_passed_before_run: bool,
    benchmark_scope: &'static str,
}

#[derive(Debug, Serialize)]
struct SystemInfo {
    operating_system: String,
    architecture: &'static str,
    logical_cpu_threads: usize,
    rayon_worker_threads: usize,
    total_ram_bytes: u64,
    available_ram_at_start_bytes: u64,
}

#[derive(Debug, Serialize)]
struct CaseReport {
    scenario: &'static str,
    scenario_description: &'static str,
    case_id: &'static str,
    case_name: &'static str,
    purpose: &'static str,
    status: &'static str,
    behavior_config: CrowdBehaviorConfig,
    zombie_count: usize,
    horde_count: usize,
    initial_layout: &'static str,
    target_world: [f32; 2],
    setup_ms: f64,
    warmup_frames: usize,
    measured_frames: usize,
    simulated_measurement_seconds: f64,
    wall_clock_ms: f64,
    diagnostic_sampling_ms: f64,
    update_time: TimingSummary,
    internal_update_time: TimingSummary,
    stages: StageSummary,
    behavior_samples: Vec<BehaviorSample>,
    resources: ResourceSummary,
}

#[derive(Debug, Serialize)]
struct BehaviorSample {
    frame_index: usize,
    simulated_seconds: f64,
    window_update_time: TimingSummary,
    window_stages: StageSummary,
    crowd: ZombieBehaviorMetrics,
    /// Cumulative number of zombies that have crossed the bottleneck wall.
    bottleneck_crossed_zombies: Option<usize>,
    source_sector_count: usize,
    distinct_portal_count: usize,
    unresolved_source_zombies: usize,
    portal_flow_cache_entries: usize,
    route_planning_ms: f64,
    portal_flow_build_ms: f64,
    metric_collection_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
struct TimingSummary {
    samples: usize,
    min_ms: f64,
    mean_ms: f64,
    median_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    max_ms: f64,
    over_50ms_percent: f64,
}

impl TimingSummary {
    fn from_samples(values: &[f64]) -> Self {
        let mut sorted = values.to_vec();
        sorted.sort_by(f64::total_cmp);
        if sorted.is_empty() {
            return Self {
                samples: 0,
                min_ms: 0.0,
                mean_ms: 0.0,
                median_ms: 0.0,
                p95_ms: 0.0,
                p99_ms: 0.0,
                max_ms: 0.0,
                over_50ms_percent: 0.0,
            };
        }

        let mean = sorted.iter().sum::<f64>() / sorted.len() as f64;
        let over_budget = sorted.iter().filter(|value| **value > 50.0).count();
        Self {
            samples: sorted.len(),
            min_ms: sorted[0],
            mean_ms: mean,
            median_ms: percentile(&sorted, 0.50),
            p95_ms: percentile(&sorted, 0.95),
            p99_ms: percentile(&sorted, 0.99),
            max_ms: *sorted.last().unwrap_or(&0.0),
            over_50ms_percent: over_budget as f64 / sorted.len() as f64 * 100.0,
        }
    }
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    if sorted.len() == 1 {
        return sorted[0];
    }
    let index = ((sorted.len() - 1) as f64 * fraction).ceil() as usize;
    sorted[index.min(sorted.len() - 1)]
}

#[derive(Debug, Clone, Serialize)]
struct StageSummary {
    total_update: TimingSummary,
    spatial_hash: TimingSummary,
    steering_and_separation: TimingSummary,
    stuck_detection: TimingSummary,
    movement_integration: TimingSummary,
    collision_resolution: TimingSummary,
}

impl StageSummary {
    fn from_diagnostics(samples: &[ZombieFrameDiagnostics]) -> Self {
        let collect = |select: fn(&ZombieFrameDiagnostics) -> f64| {
            TimingSummary::from_samples(&samples.iter().map(select).collect::<Vec<_>>())
        };
        Self {
            total_update: collect(|sample| sample.total_update_ms),
            spatial_hash: collect(|sample| sample.spatial_hash_ms),
            steering_and_separation: collect(|sample| sample.steering_ms),
            stuck_detection: collect(|sample| sample.stuck_detection_ms),
            movement_integration: collect(|sample| sample.integration_ms),
            collision_resolution: collect(|sample| sample.collision_ms),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct ResourceSample {
    frame_index: usize,
    system_cpu_percent: f64,
    process_cpu_percent: Option<f64>,
    system_memory_used_bytes: u64,
    process_memory_bytes: Option<u64>,
}

#[derive(Debug, Serialize)]
struct ResourceSummary {
    sample_count: usize,
    average_system_cpu_percent: Option<f64>,
    peak_system_cpu_percent: Option<f64>,
    average_process_cpu_percent: Option<f64>,
    peak_process_cpu_percent: Option<f64>,
    system_memory_start_bytes: u64,
    system_memory_end_bytes: u64,
    system_memory_peak_bytes: u64,
    process_memory_start_bytes: Option<u64>,
    process_memory_end_bytes: Option<u64>,
    process_memory_peak_bytes: Option<u64>,
    raw_samples: Vec<ResourceSample>,
}

struct ResourceSampler {
    system: System,
    pid: sysinfo::Pid,
    samples: Vec<ResourceSample>,
}

impl ResourceSampler {
    fn new() -> Result<Self, Box<dyn Error>> {
        let pid = get_current_pid()?;
        let mut sampler = Self {
            system: System::new(),
            pid,
            samples: Vec::new(),
        };
        sampler.capture(0);
        thread::sleep(Duration::from_millis(250));
        sampler.capture(0);
        sampler.samples.clear();
        Ok(sampler)
    }

    fn capture(&mut self, frame_index: usize) {
        self.system.refresh_cpu_usage();
        self.system.refresh_memory();
        let pids = [self.pid];
        self.system
            .refresh_processes(ProcessesToUpdate::Some(&pids), true);
        let process = self.system.process(self.pid);
        self.samples.push(ResourceSample {
            frame_index,
            system_cpu_percent: self.system.global_cpu_usage() as f64,
            process_cpu_percent: process.map(|entry| entry.cpu_usage() as f64),
            system_memory_used_bytes: self.system.used_memory(),
            process_memory_bytes: process.map(|entry| entry.memory()),
        });
    }

    fn summary(&self) -> ResourceSummary {
        let average = |values: &[f64]| {
            if values.is_empty() {
                None
            } else {
                Some(values.iter().sum::<f64>() / values.len() as f64)
            }
        };
        let maximum = |values: &[f64]| values.iter().copied().reduce(f64::max);
        let system_cpu = self
            .samples
            .iter()
            .map(|sample| sample.system_cpu_percent)
            .collect::<Vec<_>>();
        let process_cpu = self
            .samples
            .iter()
            .filter_map(|sample| sample.process_cpu_percent)
            .collect::<Vec<_>>();
        let process_memory = self
            .samples
            .iter()
            .filter_map(|sample| sample.process_memory_bytes)
            .collect::<Vec<_>>();
        let first = self.samples.first();
        let last = self.samples.last();

        ResourceSummary {
            sample_count: self.samples.len(),
            average_system_cpu_percent: average(&system_cpu),
            peak_system_cpu_percent: maximum(&system_cpu),
            average_process_cpu_percent: average(&process_cpu),
            peak_process_cpu_percent: maximum(&process_cpu),
            system_memory_start_bytes: first.map_or(0, |sample| sample.system_memory_used_bytes),
            system_memory_end_bytes: last.map_or(0, |sample| sample.system_memory_used_bytes),
            system_memory_peak_bytes: self
                .samples
                .iter()
                .map(|sample| sample.system_memory_used_bytes)
                .max()
                .unwrap_or(0),
            process_memory_start_bytes: first.and_then(|sample| sample.process_memory_bytes),
            process_memory_end_bytes: last.and_then(|sample| sample.process_memory_bytes),
            process_memory_peak_bytes: process_memory.iter().copied().max(),
            raw_samples: self.samples.clone(),
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let options = parse_options()?;
    if let Some(threads) = options.rayon_threads {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build_global()?;
    }

    let rayon_threads = rayon::current_num_threads();
    let mut system = System::new();
    system.refresh_memory();
    let cases = behavior_cases();
    let mut report = Report {
        schema_version: 1,
        benchmark: "zombie_crowd_behavior",
        independent_of_existing_benchmarks: true,
        started_at_unix_ms: unix_time_ms(),
        finished_at_unix_ms: None,
        completed: false,
        git_commit: git_commit(),
        build_profile: if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        configuration: ReportConfiguration {
            zombies_per_case: options.zombies,
            warmup_seconds: options.warmup_seconds,
            measured_simulation_seconds: options.measure_seconds,
            fixed_simulation_hz: SIMULATION_HZ,
            deterministic_spawn_layout: "scenario_specific",
            spawn_spacing_world_units: SPAWN_SPACING_WORLD_UNITS,
            metric_sample_interval_simulation_seconds: 1,
            max_neighbor_candidates_per_bucket: MAX_NEIGHBOR_CANDIDATES_PER_BUCKET,
            scenarios: options
                .scenarios
                .iter()
                .map(|scenario| scenario.id())
                .collect(),
            behavior_cases: cases.iter().map(|case| case.id).collect(),
            rayon_worker_threads: rayon_threads,
            parallel_min_zombies_override: options.parallel_min_zombies_override,
            functional_tests_passed_before_run: options.tests_passed,
            benchmark_scope:
                "CPU crowd simulation only; no window, renderer or GPU workload is created.",
        },
        system: SystemInfo {
            operating_system: System::name().unwrap_or_else(|| "unknown".to_owned()),
            architecture: env::consts::ARCH,
            logical_cpu_threads: thread::available_parallelism().map_or(1, |count| count.get()),
            rayon_worker_threads: rayon_threads,
            total_ram_bytes: system.total_memory(),
            available_ram_at_start_bytes: system.available_memory(),
        },
        results: Vec::with_capacity(options.scenarios.len() * cases.len()),
        error: None,
    };

    write_report(&options.output, &report)?;
    let expected = options.scenarios.len() * cases.len();
    let mut result_index = 0usize;

    for scenario in &options.scenarios {
        let scenario_cases: Vec<&BehaviorCase> = cases.iter().collect();
        let population = scenario.population(options.zombies);
        for case in scenario_cases {
            result_index += 1;
            println!(
                "[{result_index}/{expected}] {} / {} — {} zumbis",
                scenario.id(),
                case.id,
                population
            );
            match run_case(
                *scenario,
                case,
                population,
                options.warmup_seconds,
                options.measure_seconds,
                options.parallel_min_zombies_override,
            ) {
                Ok(result) => {
                    let last = result.behavior_samples.last();
                    println!(
                        "  média {:.3} ms | p95 {:.3} ms | bucket máx. {} | sobreposição estimada {:.1}% | parados {:.1}%",
                        result.update_time.mean_ms,
                        result.update_time.p95_ms,
                        last.map_or(0, |sample| sample.crowd.max_zombies_in_bucket),
                        last.map_or(0.0, |sample| sample.crowd.sampled_zombies_with_overlap_percent),
                        last.map_or(0.0, |sample| sample.crowd.stopped_zombies_percent),
                    );
                    report.results.push(result);
                    write_report(&options.output, &report)?;
                }
                Err(error) => {
                    report.error =
                        Some(format!("Falha em {} / {}: {error}", scenario.id(), case.id));
                    write_report(&options.output, &report)?;
                    return Err(error);
                }
            }
        }
    }

    report.completed = true;
    report.finished_at_unix_ms = Some(unix_time_ms());
    write_report(&options.output, &report)?;
    println!();
    println!("Benchmark concluído: {} testes.", report.results.len());
    println!("JSON consolidado: {}", options.output.display());
    Ok(())
}

fn run_case(
    scenario: Scenario,
    case: &BehaviorCase,
    population: usize,
    warmup_seconds: usize,
    measure_seconds: usize,
    parallel_min_zombies_override: Option<usize>,
) -> Result<CaseReport, Box<dyn Error>> {
    let setup_started = Instant::now();
    let mut crowd = ZombieCrowd::default();
    crowd.set_behavior_config(case.config);
    crowd.set_parallel_min_zombies_override(parallel_min_zombies_override);
    let spawn_center = if matches!(scenario, Scenario::NarrowPassage) {
        Vec2::new(-3_500.0, 0.0)
    } else {
        Vec2::ZERO
    };
    let spawned = crowd.spawn_debug_zombies(spawn_center, population)?;
    if spawned != population {
        return Err(
            format!("spawn incompleto: solicitados {population}, criados {spawned}").into(),
        );
    }
    let initial_layout = if matches!(scenario, Scenario::SpawnOverlap) {
        crowd.stack_debug_zombies(spawn_center);
        "all_zombies_at_identical_position"
    } else {
        crowd.spread_debug_zombies(spawn_center, SPAWN_SPACING_WORLD_UNITS);
        if matches!(scenario, Scenario::NarrowPassage) {
            // A 3-cell (96 world-unit) opening; the wall extends beyond the spawn grid.
            for wall_y in -160..=160 {
                if !(-1..=1).contains(&wall_y) {
                    crowd.set_navigation_cell_blocked(0, wall_y, true);
                }
            }
            "100k_zombies_left_of_wall_three_cell_opening"
        } else {
            "deterministic_centered_square_grid"
        }
    };
    let setup_ms = setup_started.elapsed().as_secs_f64() * 1_000.0;
    let target = scenario.target();

    let warmup_frames = warmup_seconds * SIMULATION_HZ;
    let measured_frames = measure_seconds * SIMULATION_HZ;
    for _ in 0..warmup_frames {
        crowd.update(FIXED_STEP_SECONDS, target);
    }

    let mut resources = ResourceSampler::new()?;
    let mut update_times = Vec::with_capacity(measured_frames);
    let mut internal_update_times = Vec::with_capacity(measured_frames);
    let mut diagnostics = Vec::with_capacity(measured_frames);
    let mut behavior_samples = Vec::with_capacity(measure_seconds);
    let mut window_times = Vec::with_capacity(METRIC_SAMPLE_INTERVAL_FRAMES);
    let mut window_diagnostics = Vec::with_capacity(METRIC_SAMPLE_INTERVAL_FRAMES);
    let mut diagnostic_sampling_ms = 0.0_f64;

    let wall_started = Instant::now();
    for frame in 0..measured_frames {
        let update_started = Instant::now();
        crowd.update(FIXED_STEP_SECONDS, target);
        let wall_update_ms = update_started.elapsed().as_secs_f64() * 1_000.0;
        let frame_diagnostics = crowd.diagnostics();

        update_times.push(wall_update_ms);
        internal_update_times.push(frame_diagnostics.total_update_ms);
        diagnostics.push(frame_diagnostics);
        window_times.push(wall_update_ms);
        window_diagnostics.push(frame_diagnostics);

        if (frame + 1) % RESOURCE_SAMPLE_INTERVAL_FRAMES == 0 || frame + 1 == measured_frames {
            resources.capture(frame + 1);
        }

        if (frame + 1) % METRIC_SAMPLE_INTERVAL_FRAMES == 0 || frame + 1 == measured_frames {
            let metric_started = Instant::now();
            let crowd_metrics = crowd.behavior_metrics(target);
            let metric_collection_ms = metric_started.elapsed().as_secs_f64() * 1_000.0;
            diagnostic_sampling_ms += metric_collection_ms;

            behavior_samples.push(BehaviorSample {
                frame_index: frame + 1,
                simulated_seconds: (frame + 1) as f64 / SIMULATION_HZ as f64,
                window_update_time: TimingSummary::from_samples(&window_times),
                window_stages: StageSummary::from_diagnostics(&window_diagnostics),
                crowd: crowd_metrics,
                bottleneck_crossed_zombies: matches!(scenario, Scenario::NarrowPassage)
                    .then(|| crowd.count_alive_at_or_beyond_x(0.0)),
                source_sector_count: crowd.diagnostics().source_sector_count,
                distinct_portal_count: crowd.diagnostics().distinct_portal_count,
                unresolved_source_zombies: crowd.diagnostics().unresolved_source_zombies,
                portal_flow_cache_entries: crowd.diagnostics().portal_flow_cache_entries,
                route_planning_ms: crowd.diagnostics().route_planning_ms,
                portal_flow_build_ms: crowd.diagnostics().portal_flow_build_ms,
                metric_collection_ms,
            });
            window_times.clear();
            window_diagnostics.clear();
        }
    }
    let wall_clock_ms = wall_started.elapsed().as_secs_f64() * 1_000.0;

    Ok(CaseReport {
        scenario: scenario.id(),
        scenario_description: scenario.description(),
        case_id: case.id,
        case_name: case.name,
        purpose: case.purpose,
        status: "completed",
        behavior_config: crowd.behavior_config(),
        zombie_count: crowd.len(),
        horde_count: crowd.horde_count(),
        initial_layout,
        target_world: target.to_array(),
        setup_ms,
        warmup_frames,
        measured_frames,
        simulated_measurement_seconds: measured_frames as f64 / SIMULATION_HZ as f64,
        wall_clock_ms,
        diagnostic_sampling_ms,
        update_time: TimingSummary::from_samples(&update_times),
        internal_update_time: TimingSummary::from_samples(&internal_update_times),
        stages: StageSummary::from_diagnostics(&diagnostics),
        behavior_samples,
        resources: resources.summary(),
    })
}

fn parse_options() -> Result<Options, Box<dyn Error>> {
    let mut options = Options {
        output: PathBuf::from(DEFAULT_OUTPUT),
        zombies: DEFAULT_ZOMBIES,
        warmup_seconds: DEFAULT_WARMUP_SECONDS,
        measure_seconds: DEFAULT_MEASURE_SECONDS,
        scenarios: vec![Scenario::ConvergingCenter],
        rayon_threads: None,
        parallel_min_zombies_override: None,
        tests_passed: false,
    };

    let mut args = env::args().skip(1);
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--output" => {
                options.output = PathBuf::from(args.next().ok_or("--output exige um caminho")?)
            }
            "--zombies" => {
                options.zombies = args
                    .next()
                    .ok_or("--zombies exige uma quantidade")?
                    .parse()?
            }
            "--warmup-seconds" => {
                options.warmup_seconds = args
                    .next()
                    .ok_or("--warmup-seconds exige um número")?
                    .parse()?
            }
            "--measure-seconds" => {
                options.measure_seconds = args
                    .next()
                    .ok_or("--measure-seconds exige um número")?
                    .parse()?
            }
            "--scenario" => options.scenarios = match args
                .next()
                .ok_or("--scenario exige convergence, one-way, both, all, spawn-overlap ou bottleneck")?
                .as_str()
            {
                "convergence" | "converge" => vec![Scenario::ConvergingCenter],
                "one-way" | "one_way" => vec![Scenario::OneWayFlow],
                "both" => vec![Scenario::ConvergingCenter, Scenario::OneWayFlow],
                "all" => vec![
                    Scenario::ConvergingCenter,
                    Scenario::OneWayFlow,
                    Scenario::SpawnOverlap,
                    Scenario::NarrowPassage,
                ],
                "spawn-overlap" => vec![Scenario::SpawnOverlap],
                "bottleneck" | "narrow-passage" => vec![Scenario::NarrowPassage],
                _ => return Err(
                    "--scenario inválido (use convergence, one-way, both, all, spawn-overlap ou bottleneck)"
                        .into(),
                ),
            },
            "--threads" => {
                options.rayon_threads =
                    Some(args.next().ok_or("--threads exige um número")?.parse()?)
            }
            "--parallel-min-zombies" => {
                let value = args
                    .next()
                    .ok_or("--parallel-min-zombies exige serial, rayon ou um número")?;
                options.parallel_min_zombies_override = Some(match value.as_str() {
                    "serial" => usize::MAX,
                    "rayon" | "always" => 0,
                    _ => value.parse()?,
                });
            }
            "--tests-passed" => options.tests_passed = true,
            "--quick" => {
                options.warmup_seconds = 1;
                options.measure_seconds = 3;
            }
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            other => return Err(format!("argumento desconhecido: {other}").into()),
        }
    }

    if options.zombies == 0 {
        return Err("--zombies deve ser maior que zero".into());
    }
    if options.warmup_seconds == 0 || options.measure_seconds == 0 {
        return Err("aquecimento e medição devem ser maiores que zero".into());
    }
    if options.rayon_threads == Some(0) {
        return Err("--threads deve ser maior que zero".into());
    }
    Ok(options)
}

fn print_help() {
    println!(
        "Baluarte 2D — benchmark independente de comportamento da multidão\n\
         \n\
         Padrão: 100.000 zumbis, cenário convergente, 3 s de aquecimento + 20 s de medição por configuração.\n\
         Cada configuração recebe uma multidão nova, recriada na mesma posição inicial.\n\
         \n\
         Opções:\n\
           --quick                    usa 1 s de aquecimento + 3 s de medição (mantém 100k zumbis)\n\
           --zombies N                população por teste (padrão 100000)\n\
           --scenario convergence|one-way|both\n\
           --warmup-seconds N         aquecimento em segundos simulados (padrão 3)\n\
           --measure-seconds N        medição em segundos simulados (padrão 20)\n\
           --threads N                quantidade de workers do Rayon\n\
           --parallel-min-zombies serial|rayon|N\n\
           --output PATH              destino do JSON consolidado\n\
           --tests-passed             marcado pelo launcher após cargo test\n\
           --help                     mostra esta ajuda\n"
    );
}

fn write_report(path: &Path, report: &Report) -> Result<(), Box<dyn Error>> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(path, serde_json::to_vec_pretty(report)?)?;
    Ok(())
}

fn git_commit() -> Option<String> {
    if let Ok(value) = env::var("BALUARTE_GIT_COMMIT") {
        if !value.trim().is_empty() {
            return Some(value.trim().to_owned());
        }
    }
    let output = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?;
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn unix_time_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis())
}
