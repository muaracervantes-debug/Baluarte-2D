//! Reproducible CPU-side benchmark for zombie crowd navigation.
//!
//! Run through scripts/run_navigation_benchmark.bat (Windows) or the PowerShell
//! equivalent. The launcher executes cargo test first, then writes a machine-
//! readable JSON report. Rendering/GPU time is intentionally outside this test.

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
use zombies::{BenchmarkNavigationMode, ZombieCrowd, ZombieFrameDiagnostics};

const FIXED_STEP_SECONDS: f32 = 1.0 / 20.0;
const SIMULATION_BUDGET_MS: f64 = 50.0;
const DEFAULT_OUTPUT: &str = "benchmark-results/navigation-benchmark.json";

#[derive(Debug)]
struct Options {
    output: PathBuf,
    frames: usize,
    warmup_frames: usize,
    populations: Vec<usize>,
    scenarios: Vec<Scenario>,
    tests_passed: bool,
    rayon_threads: Option<usize>,
    parallel_min_zombies_override: Option<usize>,
    portal_cache_capacity: usize,
}

#[derive(Debug, Clone, Copy)]
enum Scenario {
    OpenCrowd,
    ObstacleCorridor,
    DenseSwarm,
    ManyPortals,
}

impl Scenario {
    fn name(self) -> &'static str {
        match self {
            Self::OpenCrowd => "open_crowd",
            Self::ObstacleCorridor => "obstacle_corridor",
            Self::DenseSwarm => "dense_swarm",
            Self::ManyPortals => "many_portals",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::OpenCrowd => {
                "Grade determinística distribuída, destino distante e mapa sem obstáculos; cenário de controle."
            }
            Self::ObstacleCorridor => {
                "Mesma posição inicial e destino de open_crowd, mas com paredes e passagens alternadas."
            }
            Self::DenseSwarm => {
                "Multidão concentrada em anel radial, com destino próximo; isola o custo de densidade e colisões."
            }
            Self::ManyPortals => {
                "Grade distribuída atravessando nove paredes; pressiona o limite e o LRU dos Flow Fields de portais."
            }
        }
    }
}

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    generated_at_unix_ms: u128,
    project: String,
    project_version: String,
    git_commit: Option<String>,
    build_profile: &'static str,
    scope: &'static str,
    functional_tests: FunctionalTestStatus,
    configuration: ReportConfiguration,
    system: SystemInfo,
    results: Vec<ScenarioReport>,
    method_comparison: Vec<MethodComparison>,
    interpretation: Vec<&'static str>,
}

#[derive(Serialize)]
struct MethodComparison {
    navigation_method: &'static str,
    cases: usize,
    average_update_mean_ms: f64,
    average_update_p95_ms: f64,
    fastest_cases: usize,
}

#[derive(Serialize)]
struct FunctionalTestStatus {
    status: &'static str,
    command: &'static str,
    explanation: &'static str,
}

#[derive(Serialize)]
struct ReportConfiguration {
    measured_frames_per_case: usize,
    warmup_frames_per_case: usize,
    zombie_populations: Vec<usize>,
    scenarios: Vec<&'static str>,
    fixed_simulation_hz: u32,
    simulation_budget_ms: f64,
    rayon_worker_threads: usize,
    parallel_min_zombies_override: Option<usize>,
    parallel_min_zombies_effective: usize,
    portal_flow_field_cache_capacity: usize,
}

#[derive(Serialize)]
struct SystemInfo {
    operating_system: &'static str,
    architecture: &'static str,
    logical_cpu_threads: usize,
    rayon_worker_threads: usize,
    total_ram_bytes: u64,
    available_ram_at_start_bytes: u64,
}

#[derive(Serialize)]
struct ScenarioReport {
    scenario: &'static str,
    navigation_method: &'static str,
    description: &'static str,
    status: &'static str,
    zombie_count: usize,
    horde_count: usize,
    layout: &'static str,
    spacing_world_units: f64,
    target_world: [f32; 2],
    blocked_navigation_cells: usize,
    navigation_revision: u64,
    setup_ms: f64,
    measured_frames: usize,
    warmup_frames: usize,
    simulated_seconds: f64,
    wall_clock_ms: f64,
    update_time: TimingSummary,
    internal_update_time: TimingSummary,
    stages: StageSummary,
    caches_and_navigation: CacheSummary,
    cold_cache_first_update: ColdCacheSample,
    resources: ResourceSummary,
    frame_samples: Vec<FrameSample>,
    notes: Vec<&'static str>,
}

#[derive(Serialize)]
struct ColdCacheSample {
    wall_update_ms: f64,
    diagnostics: ZombieFrameDiagnostics,
}

#[derive(Serialize)]
struct FrameSample {
    frame_index: usize,
    wall_update_ms: f64,
    diagnostics: ZombieFrameDiagnostics,
}

#[derive(Serialize)]
struct TimingSummary {
    samples: usize,
    min_ms: f64,
    mean_ms: f64,
    median_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    max_ms: f64,
    estimated_updates_per_second_from_mean: f64,
    over_50ms_percent: f64,
}

impl TimingSummary {
    fn from_samples(samples: &[f64]) -> Self {
        let mut sorted = samples.to_vec();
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
                estimated_updates_per_second_from_mean: 0.0,
                over_50ms_percent: 0.0,
            };
        }

        let mean = sorted.iter().sum::<f64>() / sorted.len() as f64;
        let over_budget = sorted
            .iter()
            .filter(|value| **value > SIMULATION_BUDGET_MS)
            .count();

        Self {
            samples: sorted.len(),
            min_ms: sorted[0],
            mean_ms: mean,
            median_ms: percentile(&sorted, 0.50),
            p95_ms: percentile(&sorted, 0.95),
            p99_ms: percentile(&sorted, 0.99),
            max_ms: *sorted.last().unwrap(),
            estimated_updates_per_second_from_mean: if mean > 0.0 { 1_000.0 / mean } else { 0.0 },
            over_50ms_percent: over_budget as f64 / sorted.len() as f64 * 100.0,
        }
    }
}

fn percentile(sorted: &[f64], percentile: f64) -> f64 {
    if sorted.len() == 1 {
        return sorted[0];
    }
    let index = ((sorted.len() - 1) as f64 * percentile).ceil() as usize;
    sorted[index.min(sorted.len() - 1)]
}

#[derive(Serialize)]
struct StageSummary {
    flow_field_cache_lookup_or_build: TimingSummary,
    hierarchical_sector_routing: TimingSummary,
    portal_flow_field_cache_lookup_or_build: TimingSummary,
    spatial_hash_rebuilds: TimingSummary,
    steering_and_separation: TimingSummary,
    movement_integration: TimingSummary,
    collision_resolution: TimingSummary,
}

impl StageSummary {
    fn from_diagnostics(samples: &[ZombieFrameDiagnostics]) -> Self {
        let collect = |select: fn(&ZombieFrameDiagnostics) -> f64| {
            TimingSummary::from_samples(&samples.iter().map(select).collect::<Vec<_>>())
        };

        Self {
            flow_field_cache_lookup_or_build: collect(|d| d.flow_field_ms),
            hierarchical_sector_routing: collect(|d| d.route_planning_ms),
            portal_flow_field_cache_lookup_or_build: collect(|d| d.portal_flow_build_ms),
            spatial_hash_rebuilds: collect(|d| d.spatial_hash_ms),
            steering_and_separation: collect(|d| d.steering_ms),
            movement_integration: collect(|d| d.integration_ms),
            collision_resolution: collect(|d| d.collision_ms),
        }
    }
}

#[derive(Serialize)]
struct CacheSummary {
    average_spatial_buckets: f64,
    average_loaded_sector_cache_entries: f64,
    average_sector_route_cache_entries: f64,
    average_portal_flow_cache_entries: f64,
    average_source_sectors_per_update: f64,
    average_distinct_portals_per_update: f64,
    maximum_distinct_portals_per_update: usize,
    updates_over_portal_cache_capacity: usize,
    portal_flow_field_cache_capacity: usize,
    average_zombies_per_spatial_bucket: f64,
    average_unresolved_source_zombies: f64,
    route_cache_hits: usize,
    route_cache_misses: usize,
    portal_cache_hits: usize,
    portal_cache_misses: usize,
    main_flow_field_cache_hit_percent: f64,
}

impl CacheSummary {
    fn from_diagnostics(samples: &[ZombieFrameDiagnostics], portal_capacity: usize) -> Self {
        let count = samples.len().max(1) as f64;
        let sum = |select: fn(&ZombieFrameDiagnostics) -> usize| {
            samples.iter().map(select).sum::<usize>() as f64 / count
        };
        let hits = samples.iter().filter(|d| d.flow_field_cache_hit).count();

        let average_buckets = sum(|d| d.spatial_bucket_count);
        let average_zombies = sum(|d| d.zombie_count);
        Self {
            average_spatial_buckets: average_buckets,
            average_loaded_sector_cache_entries: sum(|d| d.sector_cache_entries),
            average_sector_route_cache_entries: sum(|d| d.sector_route_cache_entries),
            average_portal_flow_cache_entries: sum(|d| d.portal_flow_cache_entries),
            average_source_sectors_per_update: sum(|d| d.source_sector_count),
            average_distinct_portals_per_update: sum(|d| d.distinct_portal_count),
            maximum_distinct_portals_per_update: samples
                .iter()
                .map(|d| d.distinct_portal_count)
                .max()
                .unwrap_or(0),
            updates_over_portal_cache_capacity: samples
                .iter()
                .filter(|d| d.distinct_portal_count > portal_capacity)
                .count(),
            portal_flow_field_cache_capacity: portal_capacity,
            average_zombies_per_spatial_bucket: if average_buckets > 0.0 {
                average_zombies / average_buckets
            } else {
                0.0
            },
            average_unresolved_source_zombies: sum(|d| d.unresolved_source_zombies),
            route_cache_hits: samples.iter().map(|d| d.route_cache_hits).sum(),
            route_cache_misses: samples.iter().map(|d| d.route_cache_misses).sum(),
            portal_cache_hits: samples.iter().map(|d| d.portal_cache_hits).sum(),
            portal_cache_misses: samples.iter().map(|d| d.portal_cache_misses).sum(),
            main_flow_field_cache_hit_percent: hits as f64 / count * 100.0,
        }
    }
}

#[derive(Serialize)]
struct ResourceSummary {
    samples: usize,
    average_system_cpu_percent: Option<f64>,
    maximum_system_cpu_percent: Option<f64>,
    average_process_cpu_percent: Option<f64>,
    maximum_process_cpu_percent: Option<f64>,
    system_memory_used_start_bytes: u64,
    system_memory_used_end_bytes: u64,
    system_memory_used_peak_bytes: u64,
    process_memory_start_bytes: Option<u64>,
    process_memory_end_bytes: Option<u64>,
    process_memory_peak_bytes: Option<u64>,
    raw_samples: Vec<ResourceSample>,
}

#[derive(Debug, Clone, Copy, Serialize)]
struct ResourceSample {
    frame_index: usize,
    system_cpu_percent: f64,
    process_cpu_percent: Option<f64>,
    system_memory_used_bytes: u64,
    process_memory_bytes: Option<u64>,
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
        // CPU percentage is based on two samples; allow the first interval to settle.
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
        let optional_values = |select: fn(&ResourceSample) -> Option<f64>| {
            self.samples.iter().filter_map(select).collect::<Vec<_>>()
        };
        let average = |values: &[f64]| {
            if values.is_empty() {
                None
            } else {
                Some(values.iter().sum::<f64>() / values.len() as f64)
            }
        };
        let maximum = |values: &[f64]| values.iter().copied().reduce(f64::max);
        let process_cpu = optional_values(|sample| sample.process_cpu_percent);
        let process_memory = self
            .samples
            .iter()
            .filter_map(|sample| sample.process_memory_bytes)
            .collect::<Vec<_>>();
        let memory_start = self
            .samples
            .first()
            .map_or(0, |sample| sample.system_memory_used_bytes);
        let memory_end = self
            .samples
            .last()
            .map_or(0, |sample| sample.system_memory_used_bytes);
        let process_memory_start = self
            .samples
            .first()
            .and_then(|sample| sample.process_memory_bytes);
        let process_memory_end = self
            .samples
            .last()
            .and_then(|sample| sample.process_memory_bytes);

        ResourceSummary {
            samples: self.samples.len(),
            average_system_cpu_percent: average(
                &self
                    .samples
                    .iter()
                    .map(|sample| sample.system_cpu_percent)
                    .collect::<Vec<_>>(),
            ),
            maximum_system_cpu_percent: maximum(
                &self
                    .samples
                    .iter()
                    .map(|sample| sample.system_cpu_percent)
                    .collect::<Vec<_>>(),
            ),
            average_process_cpu_percent: average(&process_cpu),
            maximum_process_cpu_percent: maximum(&process_cpu),
            system_memory_used_start_bytes: memory_start,
            system_memory_used_end_bytes: memory_end,
            system_memory_used_peak_bytes: self
                .samples
                .iter()
                .map(|sample| sample.system_memory_used_bytes)
                .max()
                .unwrap_or(0),
            process_memory_start_bytes: process_memory_start,
            process_memory_end_bytes: process_memory_end,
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

    let mut results = Vec::new();
    // Every method gets a fresh deterministic crowd with identical spawn, target and obstacles.
    let methods = [
        (BenchmarkNavigationMode::Steering, "steering"),
        (BenchmarkNavigationMode::FlowField, "flow_field"),
        (BenchmarkNavigationMode::FlowFieldPortal, "flow_field_portal_navigation"),
        (BenchmarkNavigationMode::FlowFieldHierarchical, "flow_field_hierarchical_navigation"),
    ];
    for (navigation_mode, method) in methods {
        for scenario in &options.scenarios {
            for &population in &options.populations {
                println!(
                    "Benchmark {method} / {} com {population} zumbis ({} frames medidos)...",
                    scenario.name(),
                    options.frames
                );
                let result = run_scenario(
                    *scenario,
                    population,
                    options.frames,
                    options.warmup_frames,
                    options.portal_cache_capacity,
                    options.parallel_min_zombies_override,
                    navigation_mode,
                )?;
            println!(
                "  média: {:.3} ms | p95: {:.3} ms | CPU do processo: {:?}% | RAM do processo: {:?} MB",
                result.update_time.mean_ms,
                result.update_time.p95_ms,
                result.resources.average_process_cpu_percent,
                result.resources.process_memory_peak_bytes.map(|bytes| bytes as f64 / 1_048_576.0)
            );
            println!(
                "  Rayon: {} threads | mínimo para paralelo: {} zumbis",
                rayon_threads,
                options
                    .parallel_min_zombies_override
                    .unwrap_or(zombies::DEFAULT_PARALLEL_MIN_ZOMBIES)
            );
                results.push(result);
            }
        }
    }

    let total_ram = system.total_memory();
    let available_ram = system.available_memory();
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let method_names = [
        "steering",
        "flow_field",
        "flow_field_portal_navigation",
        "flow_field_hierarchical_navigation",
    ];
    let mut method_comparison = method_names
        .iter()
        .map(|&method| {
            let cases = results.iter().filter(|result| result.navigation_method == method).collect::<Vec<_>>();
            let count = cases.len().max(1) as f64;
            MethodComparison {
                navigation_method: method,
                cases: cases.len(),
                average_update_mean_ms: cases.iter().map(|result| result.update_time.mean_ms).sum::<f64>() / count,
                average_update_p95_ms: cases.iter().map(|result| result.update_time.p95_ms).sum::<f64>() / count,
                fastest_cases: 0,
            }
        })
        .collect::<Vec<_>>();
    for scenario in &options.scenarios {
        for &population in &options.populations {
            if let Some(fastest) = results
                .iter()
                .filter(|result| result.scenario == scenario.name() && result.zombie_count == population)
                .min_by(|left, right| left.update_time.mean_ms.total_cmp(&right.update_time.mean_ms))
            {
                if let Some(summary) = method_comparison.iter_mut().find(|item| item.navigation_method == fastest.navigation_method) {
                    summary.fastest_cases += 1;
                }
            }
        }
    }
    method_comparison.sort_by(|left, right| left.average_update_mean_ms.total_cmp(&right.average_update_mean_ms));

    let report = Report {
        schema_version: 5,
        generated_at_unix_ms: now,
        project: "Baluarte 2D".to_owned(),
        project_version: env!("CARGO_PKG_VERSION").to_owned(),
        git_commit: git_revision(),
        build_profile: if cfg!(debug_assertions) { "debug" } else { "release" },
        scope: "CPU simulation only; excludes windowing, rendering, GPU uploads and presentation.",
        functional_tests: FunctionalTestStatus {
            status: if options.tests_passed { "passed" } else { "not_run" },
            command: "cargo test",
            explanation: if options.tests_passed {
                "The launcher ran cargo test successfully before starting this benchmark."
            } else {
                "The benchmark was started directly; run the launcher to include the functional-test preflight."
            },
        },
        configuration: ReportConfiguration {
            measured_frames_per_case: options.frames,
            warmup_frames_per_case: options.warmup_frames,
            zombie_populations: options.populations.clone(),
            scenarios: options.scenarios.iter().map(|scenario| scenario.name()).collect(),
            fixed_simulation_hz: 20,
            simulation_budget_ms: SIMULATION_BUDGET_MS,
            rayon_worker_threads: rayon_threads,
            parallel_min_zombies_override: options.parallel_min_zombies_override,
            parallel_min_zombies_effective: options
                .parallel_min_zombies_override
                .unwrap_or(zombies::DEFAULT_PARALLEL_MIN_ZOMBIES),
            portal_flow_field_cache_capacity: options.portal_cache_capacity,
        },
        system: SystemInfo {
            operating_system: env::consts::OS,
            architecture: env::consts::ARCH,
            logical_cpu_threads: thread::available_parallelism().map_or(1, |n| n.get()),
            rayon_worker_threads: rayon_threads,
            total_ram_bytes: total_ram,
            available_ram_at_start_bytes: available_ram,
        },
        results,
        method_comparison,
        interpretation: vec![
            "Compare reports on the same computer, power mode, build profile and background workload.",
            "A simulation update has a 50 ms budget because the crowd simulation targets 20 Hz.",
            "p95 and p99 expose spikes that an average can hide; over_50ms_percent counts missed simulation budgets.",
            "Process CPU can exceed 100 percent when multiple logical CPU threads are used.",
            "System CPU and system RAM include other programs; process CPU and process memory isolate this benchmark process.",
            "Stage timings are instrumented CPU timings; small measurement overhead is expected.",
            "cold_cache_first_update captures the first update before any warmup; update_time and frame_samples cover later steady-state measurements.",
            "open_crowd and obstacle_corridor use exactly the same deterministic grid, spacing and distant target; obstacle topology is the controlled difference.",
            "dense_swarm isolates a concentrated spawn from the distributed-grid navigation scenarios.",
            "many_portals stresses portal demand above the bounded portal Flow Field cache capacity; compare distinct_portal_count, misses and cache entries.",
            "average_zombies_per_spatial_bucket is an approximate density indicator derived from average population and occupied bucket count.",
            "frame_samples stores every steady-state measured update; resources.raw_samples stores system/process telemetry with its frame index.",
            "method_comparison ranks navigation variants by average simulation update mean across all configured cases; fastest_cases counts per-scenario wins.",
            "The benchmark does not measure FPS or GPU rendering performance.",
            "Use --parallel-min-zombies serial for the sequential baseline and --parallel-min-zombies rayon to force Rayon; keep --threads identical when comparing reports.",
            "A non-zero unresolved_source_zombies value means some zombies outside the main flow field had no sector route/portal available during that update.",
        ],
    };

    let output = options.output;
    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let json = serde_json::to_vec_pretty(&report)?;
    fs::write(&output, json)?;
    println!("Relatório JSON salvo em: {}", output.display());
    Ok(())
}

fn parse_options() -> Result<Options, Box<dyn Error>> {
    let mut options = Options {
        output: PathBuf::from(DEFAULT_OUTPUT),
        frames: 60,
        warmup_frames: 10,
        populations: vec![10_000, 50_000, 100_000],
        scenarios: vec![
            Scenario::OpenCrowd,
            Scenario::ObstacleCorridor,
            Scenario::DenseSwarm,
            Scenario::ManyPortals,
        ],
        tests_passed: false,
        rayon_threads: None,
        parallel_min_zombies_override: None,
        portal_cache_capacity: zombies::PORTAL_FLOW_FIELD_CACHE_CAPACITY,
    };

    let mut args = env::args().skip(1);
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--output" => {
                options.output = PathBuf::from(args.next().ok_or("--output requires a path")?)
            }
            "--frames" => {
                options.frames = args.next().ok_or("--frames requires a number")?.parse()?
            }
            "--warmup" => {
                options.warmup_frames = args.next().ok_or("--warmup requires a number")?.parse()?
            }
            "--zombies" => {
                let value = args
                    .next()
                    .ok_or("--zombies requires comma-separated counts")?;
                options.populations = value
                    .split(',')
                    .map(str::parse)
                    .collect::<Result<Vec<usize>, _>>()?;
            }
            "--scenario" => {
                let value = args
                    .next()
                    .ok_or("--scenario requires open, obstacles, dense, portals or all")?;
                options.scenarios =
                    match value.as_str() {
                        "open" | "open_spread" => vec![Scenario::OpenCrowd],
                        "obstacles" | "obstacle_spread" => vec![Scenario::ObstacleCorridor],
                        "dense" | "dense_swarm" => vec![Scenario::DenseSwarm],
                        "portals" | "many_portals" => vec![Scenario::ManyPortals],
                        "all" => vec![
                            Scenario::OpenCrowd,
                            Scenario::ObstacleCorridor,
                            Scenario::DenseSwarm,
                            Scenario::ManyPortals,
                        ],
                        _ => return Err(
                            "invalid --scenario value (use open, obstacles, dense, portals or all)"
                                .into(),
                        ),
                    };
            }
            "--threads" => {
                options.rayon_threads =
                    Some(args.next().ok_or("--threads requires a number")?.parse()?);
            }
            "--parallel-min-zombies" => {
                let value = args
                    .next()
                    .ok_or("--parallel-min-zombies requires serial, rayon or a number")?;
                options.parallel_min_zombies_override = Some(match value.as_str() {
                    "serial" => usize::MAX,
                    "rayon" | "always" => 0,
                    _ => value.parse()?,
                });
            }
            "--portal-cache-capacity" => {
                options.portal_cache_capacity = args
                    .next()
                    .ok_or("--portal-cache-capacity requires a number")?
                    .parse()?;
            }
            "--tests-passed" => options.tests_passed = true,
            "--quick" => {
                options.frames = 20;
                options.warmup_frames = 3;
                options.populations = vec![10_000];
            }
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}").into()),
        }
    }

    if options.frames == 0 {
        return Err("--frames must be greater than zero".into());
    }
    if options.populations.is_empty() || options.populations.iter().any(|count| *count == 0) {
        return Err("--zombies requires at least one positive count".into());
    }
    if options.scenarios.is_empty() {
        return Err("at least one scenario is required".into());
    }
    if options.rayon_threads == Some(0) {
        return Err("--threads must be greater than zero".into());
    }
    if options.portal_cache_capacity == 0 || options.portal_cache_capacity > 4_096 {
        return Err("--portal-cache-capacity must be between 1 and 4096".into());
    }

    Ok(options)
}

fn print_help() {
    println!(
        "Baluarte 2D navigation benchmark\n\
         \n\
         Default: all four scenarios with 10k, 50k and 100k zombies, one cold update, 10 warmup + 60 measured updates.\n\
         \n\
         Options:\n\
           --quick                 quick smoke benchmark (10k, 20 updates)\n\
           --scenario all|open|obstacles|dense|portals\n\
           --zombies 10000,50000,100000\n\
           --frames N              measured simulation updates per case\n\
           --warmup N              warmup updates after the cold sample\n\
           --threads N             Rayon worker thread count\n\
           --parallel-min-zombies serial|rayon|N (default N=2048)
           --portal-cache-capacity N  portal Flow Field LRU capacity (default 64)\n\
           --output PATH           JSON destination\n\
           --tests-passed          set by the launcher after cargo test succeeds\n\
           --help                  show this help\n"
    );
}

struct ScenarioSetup {
    crowd: ZombieCrowd,
    target: Vec2,
    blocked_cells: usize,
    layout: &'static str,
    spacing_world_units: f64,
    notes: Vec<&'static str>,
}

fn prepare_scenario(
    scenario: Scenario,
    population: usize,
    portal_cache_capacity: usize,
    parallel_min_zombies_override: Option<usize>,
    navigation_mode: BenchmarkNavigationMode,
) -> Result<ScenarioSetup, Box<dyn Error>> {
    let mut crowd = ZombieCrowd::default();
    crowd.set_portal_flow_field_cache_capacity(portal_cache_capacity);
    crowd.set_parallel_min_zombies_override(parallel_min_zombies_override);
    crowd.set_benchmark_navigation_mode(navigation_mode);
    crowd.spawn_debug_zombies(Vec2::ZERO, population)?;

    let (target, blocked_cells, layout, spacing_world_units, notes) = match scenario {
        Scenario::OpenCrowd => {
            crowd.spread_debug_zombies(Vec2::ZERO, 20.0);
            (
                Vec2::new(12_000.0, 0.0),
                0,
                "deterministic_square_grid",
                20.0,
                vec![
                    "Uses the same deterministic square-grid placement, 20-unit spacing and distant target as obstacle_corridor.",
                    "There are no blocked navigation cells; this is the control case for hierarchical routing.",
                ],
            )
        }
        Scenario::ObstacleCorridor => {
            crowd.spread_debug_zombies(Vec2::ZERO, 20.0);
            let blocked = install_obstacle_corridor(&mut crowd);
            (
                Vec2::new(12_000.0, 0.0),
                blocked,
                "deterministic_square_grid",
                20.0,
                vec![
                    "Uses the exact same deterministic placement, spacing and target as open_crowd; obstacle topology is the controlled difference.",
                    "Four long walls have alternating openings and extend beyond the starting crowd bounds.",
                ],
            )
        }
        Scenario::DenseSwarm => (
            Vec2::ZERO,
            0,
            "default_radial_ring",
            0.0,
            vec![
                "Keeps the original compact radial-ring spawn and a nearby target.",
                "This case isolates dense spatial buckets, steering/separation and collision work from distant hierarchical routing.",
            ],
        ),
        Scenario::ManyPortals => {
            crowd.spread_debug_zombies(Vec2::ZERO, 20.0);
            let blocked = install_many_portals(&mut crowd);
            (
                Vec2::new(14_000.0, 0.0),
                blocked,
                "deterministic_square_grid",
                20.0,
                vec![
                    "Uses a distributed deterministic grid and nine successive walls with alternating openings.",
                    "The wall chain is placed beyond all initial zombie positions and before the distant target.",
                    "This scenario creates multiple distinct portal routes; compare distinct_portal_count, cache capacity and misses to evaluate bounded-cache pressure.",
                ],
            )
        }
    };

    Ok(ScenarioSetup {
        crowd,
        target,
        blocked_cells,
        layout,
        spacing_world_units,
        notes,
    })
}

fn run_scenario(
    scenario: Scenario,
    population: usize,
    frames: usize,
    warmup_frames: usize,
    portal_cache_capacity: usize,
    parallel_min_zombies_override: Option<usize>,
    navigation_mode: BenchmarkNavigationMode,
) -> Result<ScenarioReport, Box<dyn Error>> {
    let setup_started = Instant::now();
    let mut setup = prepare_scenario(
        scenario,
        population,
        portal_cache_capacity,
        parallel_min_zombies_override,
        navigation_mode,
    )?;
    let setup_ms = setup_started.elapsed().as_secs_f64() * 1_000.0;

    // Capture the first update on genuinely cold navigation caches.
    // Warmup begins only after this snapshot.
    let cold_started = Instant::now();
    setup.crowd.update(FIXED_STEP_SECONDS, setup.target);
    let cold_cache_first_update = ColdCacheSample {
        wall_update_ms: cold_started.elapsed().as_secs_f64() * 1_000.0,
        diagnostics: setup.crowd.diagnostics(),
    };

    for _ in 0..warmup_frames {
        setup.crowd.update(FIXED_STEP_SECONDS, setup.target);
    }

    let mut monitor = ResourceSampler::new()?;
    let mut frame_times = Vec::with_capacity(frames);
    let mut internal_times = Vec::with_capacity(frames);
    let mut diagnostics = Vec::with_capacity(frames);
    let mut frame_samples = Vec::with_capacity(frames);
    let wall_started = Instant::now();
    let resource_sample_interval = 10_usize;

    for frame in 0..frames {
        let started = Instant::now();
        setup.crowd.update(FIXED_STEP_SECONDS, setup.target);
        frame_times.push(started.elapsed().as_secs_f64() * 1_000.0);

        let frame_diagnostics = setup.crowd.diagnostics();
        internal_times.push(frame_diagnostics.total_update_ms);
        diagnostics.push(frame_diagnostics);
        frame_samples.push(FrameSample {
            frame_index: frame + 1,
            wall_update_ms: frame_times[frame],
            diagnostics: frame_diagnostics,
        });

        if (frame + 1) % resource_sample_interval == 0 || frame + 1 == frames {
            monitor.capture(frame + 1);
        }
    }

    let wall_clock_ms = wall_started.elapsed().as_secs_f64() * 1_000.0;
    let last = setup.crowd.diagnostics();

    Ok(ScenarioReport {
        scenario: scenario.name(),
        navigation_method: match navigation_mode {
            BenchmarkNavigationMode::Steering => "steering",
            BenchmarkNavigationMode::FlowField => "flow_field",
            BenchmarkNavigationMode::FlowFieldPortal => "flow_field_portal_navigation",
            BenchmarkNavigationMode::FlowFieldHierarchical => "flow_field_hierarchical_navigation",
        },
        description: scenario.description(),
        status: "completed",
        zombie_count: setup.crowd.len(),
        horde_count: setup.crowd.horde_count(),
        layout: setup.layout,
        spacing_world_units: setup.spacing_world_units,
        target_world: [setup.target.x, setup.target.y],
        blocked_navigation_cells: setup.blocked_cells,
        navigation_revision: last.navigation_revision,
        setup_ms,
        measured_frames: frames,
        warmup_frames,
        simulated_seconds: frames as f64 * FIXED_STEP_SECONDS as f64,
        wall_clock_ms,
        update_time: TimingSummary::from_samples(&frame_times),
        internal_update_time: TimingSummary::from_samples(&internal_times),
        stages: StageSummary::from_diagnostics(&diagnostics),
        caches_and_navigation: CacheSummary::from_diagnostics(&diagnostics, portal_cache_capacity),
        cold_cache_first_update,
        resources: monitor.summary(),
        frame_samples,
        notes: setup.notes,
    })
}

fn install_obstacle_corridor(crowd: &mut ZombieCrowd) -> usize {
    let mut blocked = 0;
    // The distributed starting grid ends near navigation cell +/-25. These
    // walls are placed beyond it, so no zombie starts inside a blocked cell.
    for (x, opening_y) in [(32, 16), (48, -16), (64, 20), (80, -20)] {
        for y in -64..=64 {
            if (opening_y - 2..=opening_y + 2).contains(&y) {
                continue;
            }
            crowd.navigation_mut().set_blocked(x, y, true);
            blocked += 1;
        }
    }
    blocked
}

fn install_many_portals(crowd: &mut ZombieCrowd) -> usize {
    let mut blocked = 0;
    // Nine successive sector-boundary walls create a long route with a
    // different opening at each crossing. They are beyond the initial crowd.
    let walls = [
        (32, -20),
        (40, 20),
        (48, -22),
        (56, 22),
        (64, -18),
        (72, 18),
        (80, -24),
        (88, 24),
        (96, 0),
    ];
    for (x, opening_y) in walls {
        for y in -192..=192 {
            if (opening_y - 2..=opening_y + 2).contains(&y) {
                continue;
            }
            crowd.navigation_mut().set_blocked(x, y, true);
            blocked += 1;
        }
    }
    blocked
}

fn git_revision() -> Option<String> {
    // The launcher injects the checked-out revision. Direct CLI runs fall back
    // to git itself, which also handles packed refs and worktrees.
    for variable in ["BALUARTE_GIT_COMMIT", "GIT_COMMIT"] {
        if let Ok(value) = env::var(variable) {
            let value = value.trim().to_owned();
            if is_valid_git_revision(&value) {
                return Some(value);
            }
        }
    }

    if let Ok(output) = Command::new("git").args(["rev-parse", "HEAD"]).output() {
        if output.status.success() {
            let value = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if is_valid_git_revision(&value) {
                return Some(value);
            }
        }
    }

    let head = fs::read_to_string(Path::new(".git").join("HEAD")).ok()?;
    let head = head.trim();
    if let Some(reference) = head.strip_prefix("ref: ") {
        let loose_ref = fs::read_to_string(Path::new(".git").join(reference)).ok()?;
        let revision = loose_ref.trim().to_owned();
        is_valid_git_revision(&revision).then_some(revision)
    } else {
        let revision = head.to_owned();
        is_valid_git_revision(&revision).then_some(revision)
    }
}

fn is_valid_git_revision(value: &str) -> bool {
    value.len() >= 7 && value.chars().all(|character| character.is_ascii_hexdigit())
}

#[cfg(test)]
mod benchmark_scenario_tests {
    use super::*;

    #[test]
    fn open_and_obstacle_scenarios_use_a_matched_starting_layout() {
        let open = prepare_scenario(
            Scenario::OpenCrowd,
            10_000,
            zombies::PORTAL_FLOW_FIELD_CACHE_CAPACITY,
            None,
            BenchmarkNavigationMode::FlowFieldHierarchical,
        )
        .unwrap();
        let obstacles = prepare_scenario(
            Scenario::ObstacleCorridor,
            10_000,
            zombies::PORTAL_FLOW_FIELD_CACHE_CAPACITY,
            None,
            BenchmarkNavigationMode::FlowFieldHierarchical,
        )
        .unwrap();

        assert_eq!(open.crowd.len(), obstacles.crowd.len());
        assert_eq!(open.target, obstacles.target);
        assert_eq!(open.layout, obstacles.layout);
        assert_eq!(open.spacing_world_units, obstacles.spacing_world_units);
        assert_eq!(open.spacing_world_units, 20.0);
        assert_eq!(open.blocked_cells, 0);
        assert!(obstacles.blocked_cells > 0);
    }

    #[test]
    fn many_portals_scenario_exceeds_the_portal_cache_without_stranding_zombies() {
        // Keep this regression test independent from the production default.
        // The scenario currently exposes 16 distinct portals; a small test cache
        // proves eviction/overflow behavior while production can use a larger LRU.
        let test_cache_capacity = 8;
        let mut setup =
            prepare_scenario(Scenario::ManyPortals, 20_000, test_cache_capacity, None, BenchmarkNavigationMode::FlowFieldHierarchical).unwrap();
        setup.crowd.update(FIXED_STEP_SECONDS, setup.target);
        let diagnostics = setup.crowd.diagnostics();
        let capacity = test_cache_capacity;

        assert!(diagnostics.source_sector_count > 0);
        assert!(
            diagnostics.distinct_portal_count > capacity,
            "expected more than {capacity} distinct portals, observed {}",
            diagnostics.distinct_portal_count
        );
        assert!(diagnostics.portal_cache_misses > 0);
        assert_eq!(
            diagnostics.unresolved_source_zombies, 0,
            "every source zombie should have a hierarchical route"
        );
        assert!(diagnostics.portal_flow_cache_entries <= capacity);
    }
}
