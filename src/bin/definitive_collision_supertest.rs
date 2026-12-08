//! Isolated collision supertest for Baluarte 2D.
//! Steering, navigation, movement integration, and rendering are intentionally absent.

#[path = "../zombies.rs"]
mod zombies;

use std::{
    env,
    error::Error,
    fs,
    path::PathBuf,
    process::Command,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use glam::Vec2;
use serde::Serialize;
use zombies::{
    CrowdBehaviorConfig, CrowdSolver, SeparationMode, ZombieBehaviorMetrics, ZombieCrowd,
    ZombieFrameDiagnostics,
};

const FIXED_STEP_SECONDS: f32 = 1.0 / 20.0;
const DEFAULT_ZOMBIES: usize = 100_000;
const DEFAULT_WARMUP_SECONDS: u64 = 30;
const DEFAULT_MEASURE_SECONDS: u64 = 60;
const DEFAULT_REPETITIONS: usize = 5;
const DEFAULT_OUTPUT: &str = "benchmark-results/definitive-collision-supertest.json";

#[derive(Debug)]
struct Options {
    zombies: usize,
    warmup_seconds: u64,
    measure_seconds: u64,
    repetitions: usize,
    output: PathBuf,
    scenario: ScenarioSelection,
    rayon_threads: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
enum ScenarioSelection {
    All,
    Compact,
    Overlap,
    Wall,
    Gate,
    Open,
}

#[derive(Debug, Clone, Copy)]
enum Scenario {
    CompactStatic,
    InitialOverlap,
    PressureWall,
    NarrowGate,
    OpenField,
}

impl Scenario {
    fn id(self) -> &'static str {
        match self {
            Self::CompactStatic => "compact_static",
            Self::InitialOverlap => "initial_overlap",
            Self::PressureWall => "pressure_against_wall",
            Self::NarrowGate => "pressure_through_narrow_gate",
            Self::OpenField => "controlled_pressure_open_field",
        }
    }

    fn spacing(self) -> f32 {
        match self {
            Self::CompactStatic => 8.0,
            Self::InitialOverlap => 0.0,
            Self::PressureWall | Self::NarrowGate | Self::OpenField => 8.0,
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::CompactStatic =>
                "Dense deterministic grid with overlapping hitboxes; no voluntary movement or navigation.",
            Self::InitialOverlap =>
                "All zombies begin at the same point; no voluntary movement or navigation.",
            Self::PressureWall =>
                "A compact crowd receives a fixed external push toward a solid navigation wall; no steering or pathfinding.",
            Self::NarrowGate =>
                "A compact crowd receives a fixed external push toward a wall with a three-cell opening; no steering or pathfinding.",
            Self::OpenField =>
                "A compact crowd receives the same fixed external push in an unobstructed field; control for pressure scenarios.",
        }
    }

    fn center(self) -> Vec2 {
        match self {
            Self::PressureWall | Self::NarrowGate | Self::OpenField => Vec2::new(-3_000.0, 0.0),
            _ => Vec2::ZERO,
        }
    }

    fn apply_step(self, crowd: &mut ZombieCrowd) -> ZombieFrameDiagnostics {
        match self {
            Self::PressureWall | Self::NarrowGate | Self::OpenField =>
                crowd.benchmark_collision_pressure_step(Vec2::X, 82.0, FIXED_STEP_SECONDS),
            Self::CompactStatic | Self::InitialOverlap =>
                crowd.benchmark_collision_only_step(FIXED_STEP_SECONDS),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct TestCase {
    id: &'static str,
    config: CrowdBehaviorConfig,
}

fn test_cases() -> Vec<TestCase> {
    let mut hash_only = CrowdBehaviorConfig::default();
    hash_only.separation_mode = SeparationMode::Disabled;
    hash_only.collision_enabled = false;

    let mut steering = CrowdBehaviorConfig::default();
    steering.separation_mode = SeparationMode::Disabled;
    steering.solver = CrowdSolver::Steering;
    steering.collision_enabled = true;

    let mut pbd_1 = steering;
    pbd_1.solver = CrowdSolver::Pbd;
    pbd_1.pbd_iterations = 1;

    let mut pbd_2 = pbd_1;
    pbd_2.pbd_iterations = 2;

    let mut pbd_4 = pbd_1;
    pbd_4.pbd_iterations = 4;

    let mut hard_body = steering;
    hard_body.solver = CrowdSolver::HardBody;

    vec![
        TestCase { id: "spatial_hash_only", config: hash_only },
        TestCase { id: "steering_collision_one_pass", config: steering },
        TestCase { id: "pbd_1_iteration", config: pbd_1 },
        TestCase { id: "pbd_2_iterations", config: pbd_2 },
        TestCase { id: "pbd_4_iterations", config: pbd_4 },
        TestCase { id: "hard_body_8_iterations", config: hard_body },
    ]
}

#[derive(Debug, Serialize)]
struct Summary {
    mean: f64,
    median: f64,
    p95: f64,
    p99: f64,
    maximum: f64,
}

impl Summary {
    fn from_samples(samples: &[f64]) -> Self {
        if samples.is_empty() {
            return Self { mean: 0.0, median: 0.0, p95: 0.0, p99: 0.0, maximum: 0.0 };
        }
        let mut sorted = samples.to_vec();
        sorted.sort_by(f64::total_cmp);
        let percentile = |p: f64| {
            let index = ((sorted.len() - 1) as f64 * p).ceil() as usize;
            sorted[index.min(sorted.len() - 1)]
        };
        Self {
            mean: sorted.iter().sum::<f64>() / sorted.len() as f64,
            median: percentile(0.50),
            p95: percentile(0.95),
            p99: percentile(0.99),
            maximum: *sorted.last().unwrap_or(&0.0),
        }
    }
}

#[derive(Debug, Serialize)]
struct RepetitionReport {
    repetition: usize,
    warmup_seconds_requested: u64,
    warmup_setup_ms: f64,
    warmup_wall_ms: f64,
    warmup_frames: usize,
    measurement_seconds_requested: u64,
    measurement_setup_ms: f64,
    measurement_wall_ms: f64,
    measured_frames: usize,
    measured_simulation_seconds: f64,
    total_update_ms: Summary,
    spatial_hash_ms: Summary,
    collision_narrow_phase_ms: Summary,
    collision_resolution_ms: Summary,
    collision_ms: Summary,
    quality: ZombieBehaviorMetrics,
    zombies_at_or_beyond_wall_x: Option<usize>,
    last_frame: ZombieFrameDiagnostics,
}

#[derive(Debug, Serialize)]
struct CaseReport {
    scenario: &'static str,
    scenario_description: &'static str,
    case_id: &'static str,
    effective_config: CrowdBehaviorConfig,
    zombie_count: usize,
    status: &'static str,
    repetitions: Vec<RepetitionReport>,
}

#[derive(Debug, Serialize)]
struct Report {
    schema_version: u32,
    benchmark: &'static str,
    commit: String,
    build_profile: &'static str,
    started_at_unix_ms: u128,
    finished_at_unix_ms: u128,
    completed: bool,
    protocol: &'static str,
    zombies_requested: usize,
    warmup_seconds: u64,
    measurement_seconds: u64,
    repetitions_requested: usize,
    rayon_threads: usize,
    cases: Vec<CaseReport>,
}

fn git_commit() -> String {
    Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_else(|| "unknown".to_owned())
}

fn make_crowd(population: usize, scenario: Scenario, config: CrowdBehaviorConfig) -> Result<ZombieCrowd, Box<dyn Error>> {
    let mut crowd = ZombieCrowd::default();
    crowd.set_behavior_config(config);
    let center = scenario.center();
    let spawned = crowd.spawn_debug_zombies(center, population)?;
    if spawned != population {
        return Err(format!("spawn incompleto: solicitado {population}, criado {spawned}").into());
    }
    crowd.arrange_debug_zombies(center, scenario.spacing());
    if matches!(scenario, Scenario::PressureWall | Scenario::NarrowGate) {
        for wall_y in -64..=64 {
            let opening = matches!(scenario, Scenario::NarrowGate) && (-1..=1).contains(&wall_y);
            if !opening {
                crowd.set_navigation_cell_blocked(0, wall_y, true);
            }
        }
    }
    Ok(crowd)
}

fn run_repetition(
    scenario: Scenario,
    case: TestCase,
    options: &Options,
    repetition: usize,
) -> Result<RepetitionReport, Box<dyn Error>> {
    // Warm the machine and code paths on a disposable copy. The measured crowd
    // is rebuilt afterward so warm-up cannot erase the initial-overlap scenario.
    let warmup_setup_started = Instant::now();
    let mut warmup_crowd = make_crowd(options.zombies, scenario, case.config)?;
    let warmup_setup_ms = warmup_setup_started.elapsed().as_secs_f64() * 1_000.0;
    let warmup_started = Instant::now();
    let mut warmup_frames = 0usize;
    while warmup_started.elapsed().as_secs() < options.warmup_seconds {
        scenario.apply_step(&mut warmup_crowd);
        warmup_frames += 1;
    }
    let warmup_wall_ms = warmup_started.elapsed().as_secs_f64() * 1_000.0;
    drop(warmup_crowd);

    let measurement_setup_started = Instant::now();
    let mut crowd = make_crowd(options.zombies, scenario, case.config)?;
    let measurement_setup_ms = measurement_setup_started.elapsed().as_secs_f64() * 1_000.0;
    let mut update_samples = Vec::new();
    let mut hash_samples = Vec::new();
    let mut narrow_phase_samples = Vec::new();
    let mut resolution_samples = Vec::new();
    let mut collision_samples = Vec::new();
    let measure_started = Instant::now();
    let mut measured_frames = 0usize;
    let mut last_frame = ZombieFrameDiagnostics::default();
    while measure_started.elapsed().as_secs() < options.measure_seconds {
        last_frame = scenario.apply_step(&mut crowd);
        update_samples.push(last_frame.total_update_ms);
        hash_samples.push(last_frame.spatial_hash_ms);
        narrow_phase_samples.push(last_frame.collision_narrow_phase_ms);
        resolution_samples.push(last_frame.collision_resolution_ms);
        collision_samples.push(last_frame.collision_ms);
        measured_frames += 1;
    }
    let measurement_wall_ms = measure_started.elapsed().as_secs_f64() * 1_000.0;
    let quality = crowd.behavior_metrics(Vec2::ZERO);

    Ok(RepetitionReport {
        repetition,
        warmup_seconds_requested: options.warmup_seconds,
        warmup_setup_ms,
        warmup_wall_ms,
        warmup_frames,
        measurement_seconds_requested: options.measure_seconds,
        measurement_setup_ms,
        measurement_wall_ms,
        measured_frames,
        measured_simulation_seconds: measured_frames as f64 * FIXED_STEP_SECONDS as f64,
        total_update_ms: Summary::from_samples(&update_samples),
        spatial_hash_ms: Summary::from_samples(&hash_samples),
        collision_narrow_phase_ms: Summary::from_samples(&narrow_phase_samples),
        collision_resolution_ms: Summary::from_samples(&resolution_samples),
        collision_ms: Summary::from_samples(&collision_samples),
        quality,
        zombies_at_or_beyond_wall_x: matches!(scenario, Scenario::PressureWall | Scenario::NarrowGate)
            .then(|| crowd.count_alive_at_or_beyond_x(32.0)),
        last_frame,
    })
}

fn parse_options() -> Result<Options, Box<dyn Error>> {
    let mut options = Options {
        zombies: DEFAULT_ZOMBIES,
        warmup_seconds: DEFAULT_WARMUP_SECONDS,
        measure_seconds: DEFAULT_MEASURE_SECONDS,
        repetitions: DEFAULT_REPETITIONS,
        output: PathBuf::from(DEFAULT_OUTPUT),
        scenario: ScenarioSelection::All,
        rayon_threads: None,
    };
    let mut args = env::args().skip(1);
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--zombies" => options.zombies = args.next().ok_or("--zombies exige valor")?.parse()?,
            "--warmup-seconds" => options.warmup_seconds = args.next().ok_or("--warmup-seconds exige valor")?.parse()?,
            "--measure-seconds" => options.measure_seconds = args.next().ok_or("--measure-seconds exige valor")?.parse()?,
            "--repetitions" => options.repetitions = args.next().ok_or("--repetitions exige valor")?.parse()?,
            "--output" => options.output = PathBuf::from(args.next().ok_or("--output exige caminho")?),
            "--threads" => options.rayon_threads = Some(args.next().ok_or("--threads exige valor")?.parse()?),
            "--scenario" => {
                options.scenario = match args.next().ok_or("--scenario exige all, compact ou overlap")?.as_str() {
                    "all" => ScenarioSelection::All,
                    "compact" => ScenarioSelection::Compact,
                    "overlap" => ScenarioSelection::Overlap,
                    "wall" => ScenarioSelection::Wall,
                    "gate" => ScenarioSelection::Gate,
                    "open" => ScenarioSelection::Open,
                    other => return Err(format!("cenário desconhecido: {other}").into()),
                }
            }
            "--help" | "-h" => {
                println!("definitive-collision-supertest [--zombies N] [--warmup-seconds N] [--measure-seconds N] [--repetitions N] [--scenario all|compact|overlap|wall|gate|open] [--threads N] [--output PATH]");
                std::process::exit(0);
            }
            other => return Err(format!("argumento desconhecido: {other}").into()),
        }
    }
    if options.zombies == 0 || options.repetitions == 0 {
        return Err("zombies e repetitions precisam ser maiores que zero".into());
    }
    Ok(options)
}

fn main() -> Result<(), Box<dyn Error>> {
    let options = parse_options()?;
    if let Some(threads) = options.rayon_threads {
        rayon::ThreadPoolBuilder::new().num_threads(threads).build_global()?;
    }
    let started_at_unix_ms = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let scenarios: Vec<Scenario> = match options.scenario {
        ScenarioSelection::All => vec![
            Scenario::CompactStatic,
            Scenario::InitialOverlap,
            Scenario::PressureWall,
            Scenario::NarrowGate,
            Scenario::OpenField,
        ],
        ScenarioSelection::Compact => vec![Scenario::CompactStatic],
        ScenarioSelection::Overlap => vec![Scenario::InitialOverlap],
        ScenarioSelection::Wall => vec![Scenario::PressureWall],
        ScenarioSelection::Gate => vec![Scenario::NarrowGate],
        ScenarioSelection::Open => vec![Scenario::OpenField],
    };
    let cases = test_cases();
    let mut report = Report {
        schema_version: 1,
        benchmark: "definitive_collision_supertest_phase_1",
        commit: git_commit(),
        build_profile: if cfg!(debug_assertions) { "debug" } else { "release" },
        started_at_unix_ms,
        finished_at_unix_ms: 0,
        completed: false,
        protocol: "collision-only; 20 Hz fixed simulation step; warm-up runs on a disposable crowd; each repetition rebuilds identical initial state",
        zombies_requested: options.zombies,
        warmup_seconds: options.warmup_seconds,
        measurement_seconds: options.measure_seconds,
        repetitions_requested: options.repetitions,
        rayon_threads: rayon::current_num_threads(),
        cases: Vec::new(),
    };

    for scenario in scenarios {
        for case in &cases {
            println!("Cenário={} caso={} zumbis={}", scenario.id(), case.id, options.zombies);
            let mut repetitions = Vec::with_capacity(options.repetitions);
            for repetition in 1..=options.repetitions {
                repetitions.push(run_repetition(scenario, *case, &options, repetition)?);
                println!("  repetição {repetition}/{} concluída", options.repetitions);
            }
            report.cases.push(CaseReport {
                scenario: scenario.id(),
                scenario_description: scenario.description(),
                case_id: case.id,
                effective_config: case.config,
                zombie_count: options.zombies,
                status: "completed",
                repetitions,
            });
            report.finished_at_unix_ms = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
            let partial = serde_json::to_vec_pretty(&report)?;
            if let Some(parent) = options.output.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&options.output, partial)?;
        }
    }

    report.completed = true;
    report.finished_at_unix_ms = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    if let Some(parent) = options.output.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&options.output, serde_json::to_vec_pretty(&report)?)?;
    println!("Superteste concluído: {}", options.output.display());
    Ok(())
}
