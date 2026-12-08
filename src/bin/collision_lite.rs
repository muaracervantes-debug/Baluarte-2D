//! Headless, deterministic benchmark for the local crowd collision/avoidance methods.
//! This binary deliberately does not initialize winit/wgpu or the renderer.
#[path = "../zombies.rs"]
mod zombies;

use std::{
    env,
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};

use glam::Vec2;
use serde::Serialize;
use zombies::{CrowdBehaviorConfig, CrowdSolver, SeparationMode, ZombieCrowd};

const FIXED_STEP: f32 = 1.0 / 20.0;
const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy)]
enum Scenario {
    InitialOverlap,
    DensePack,
    OpenPressure,
}

impl Scenario {
    fn name(self) -> &'static str {
        match self {
            Self::InitialOverlap => "initial_overlap",
            Self::DensePack => "dense_pack",
            Self::OpenPressure => "open_pressure",
        }
    }

    fn positions(self, count: usize) -> Vec<Vec2> {
        let mut positions = Vec::with_capacity(count);
        match self {
            Self::InitialOverlap => positions.resize(count, Vec2::ZERO),
            Self::DensePack => {
                let width = (count as f32).sqrt().ceil() as usize;
                for index in 0..count {
                    let x = (index % width) as f32;
                    let y = (index / width) as f32;
                    positions.push(Vec2::new(x * 9.0, y * 9.0));
                }
            }
            Self::OpenPressure => {
                let width = (count as f32).sqrt().ceil() as usize;
                for index in 0..count {
                    let x = (index % width) as f32;
                    let y = (index / width) as f32;
                    positions.push(Vec2::new(x * 18.0, y * 18.0));
                }
            }
        }
        positions
    }

    fn target(self) -> Vec2 {
        match self {
            Self::InitialOverlap | Self::DensePack => Vec2::new(10_000.0, 0.0),
            Self::OpenPressure => Vec2::new(10_000.0, 0.0),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Technique {
    name: &'static str,
    solver: CrowdSolver,
    separation: SeparationMode,
    soft_separation: bool,
    collision_enabled: bool,
    pbd_iterations: usize,
}

fn techniques() -> Vec<Technique> {
    let mut cases = vec![
        Technique { name: "disabled_control", solver: CrowdSolver::Pbd, separation: SeparationMode::Disabled, soft_separation: false, collision_enabled: false, pbd_iterations: 1 },
        Technique { name: "legacy_position_correction_1_pass", solver: CrowdSolver::Pbd, separation: SeparationMode::Disabled, soft_separation: false, collision_enabled: true, pbd_iterations: 1 },
        Technique { name: "pbd_style_2_passes", solver: CrowdSolver::Pbd, separation: SeparationMode::Disabled, soft_separation: false, collision_enabled: true, pbd_iterations: 2 },
        Technique { name: "pbd_style_4_passes", solver: CrowdSolver::Pbd, separation: SeparationMode::Disabled, soft_separation: false, collision_enabled: true, pbd_iterations: 4 },
        Technique { name: "hardbody_profile_8_passes", solver: CrowdSolver::HardBody, separation: SeparationMode::Disabled, soft_separation: false, collision_enabled: true, pbd_iterations: 8 },
        Technique { name: "pbd_plus_sph_hybrid", solver: CrowdSolver::PbdSph, separation: SeparationMode::Disabled, soft_separation: false, collision_enabled: true, pbd_iterations: 2 },
        Technique { name: "steering_separation_continuous", solver: CrowdSolver::Steering, separation: SeparationMode::Continuous, soft_separation: false, collision_enabled: false, pbd_iterations: 1 },
        Technique { name: "steering_separation_overlap_only", solver: CrowdSolver::Steering, separation: SeparationMode::OverlapOnly, soft_separation: false, collision_enabled: false, pbd_iterations: 1 },
        Technique { name: "soft_separation", solver: CrowdSolver::Steering, separation: SeparationMode::OverlapOnly, soft_separation: true, collision_enabled: false, pbd_iterations: 1 },
        Technique { name: "orca_inspired", solver: CrowdSolver::OrcaInspired, separation: SeparationMode::Disabled, soft_separation: false, collision_enabled: false, pbd_iterations: 1 },
        Technique { name: "orca_rvo2_project_implementation", solver: CrowdSolver::OrcaRvo2, separation: SeparationMode::Disabled, soft_separation: false, collision_enabled: false, pbd_iterations: 1 },
        Technique { name: "sph", solver: CrowdSolver::Sph, separation: SeparationMode::Disabled, soft_separation: false, collision_enabled: false, pbd_iterations: 1 },
        Technique { name: "density_pressure", solver: CrowdSolver::DensityPressure, separation: SeparationMode::Disabled, soft_separation: false, collision_enabled: false, pbd_iterations: 1 },
        Technique { name: "aggregate_dynamics", solver: CrowdSolver::AggregateDynamics, separation: SeparationMode::Disabled, soft_separation: false, collision_enabled: false, pbd_iterations: 1 },
        Technique { name: "continuum_congestion", solver: CrowdSolver::ContinuumCongestion, separation: SeparationMode::Disabled, soft_separation: false, collision_enabled: false, pbd_iterations: 1 },
        Technique { name: "aggregate_uic_inspired", solver: CrowdSolver::AggregateUic, separation: SeparationMode::Disabled, soft_separation: false, collision_enabled: false, pbd_iterations: 1 },
    ];
    cases
}

#[derive(Debug, Serialize)]
struct RunResult {
    scenario: String,
    technique: String,
    repetition: usize,
    population: usize,
    warmup_seconds: f64,
    measurement_seconds: f64,
    steps: usize,
    mean_update_ms: f64,
    p95_update_ms: f64,
    mean_spatial_hash_ms: f64,
    mean_steering_ms: f64,
    mean_collision_ms: f64,
    sampled_quality: zombies::ZombieBehaviorMetrics,
    final_population: usize,
    initial_condition_seed: u64,
    collision_enabled: bool,
    solver: String,
    pbd_iterations: usize,
    separation_mode: String,
    soft_separation: bool,
}

#[derive(Debug, Serialize)]
struct Report {
    schema_version: u32,
    benchmark: &'static str,
    fixed_step_seconds: f32,
    population: usize,
    warmup_seconds: f64,
    measurement_seconds: f64,
    repetitions: usize,
    rayon_threads: usize,
    note: &'static str,
    results: Vec<RunResult>,
}

struct Args {
    population: usize,
    warmup_seconds: f64,
    measure_seconds: f64,
    repetitions: usize,
    threads: usize,
    scenario: String,
    output: PathBuf,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        population: 10_000,
        warmup_seconds: 2.0,
        measure_seconds: 5.0,
        repetitions: 3,
        threads: std::thread::available_parallelism().map_or(1, usize::from),
        scenario: "all".to_owned(),
        output: PathBuf::from("collision_lite_report.json"),
    };
    let mut values = env::args().skip(1);
    while let Some(flag) = values.next() {
        let value = values.next().ok_or_else(|| format!("Missing value for {flag}"))?;
        match flag.as_str() {
            "--zombies" => args.population = value.parse().map_err(|_| "Invalid --zombies".to_owned())?,
            "--warmup-seconds" => args.warmup_seconds = value.parse().map_err(|_| "Invalid --warmup-seconds".to_owned())?,
            "--measure-seconds" => args.measure_seconds = value.parse().map_err(|_| "Invalid --measure-seconds".to_owned())?,
            "--repetitions" => args.repetitions = value.parse().map_err(|_| "Invalid --repetitions".to_owned())?,
            "--threads" => args.threads = value.parse().map_err(|_| "Invalid --threads".to_owned())?,
            "--scenario" => args.scenario = value,
            "--output" => args.output = PathBuf::from(value),
            "--help" | "-h" => {
                println!("collision-lite [--zombies N] [--warmup-seconds S] [--measure-seconds S] [--repetitions N] [--threads N] [--scenario all|overlap|dense|open] [--output PATH]");
                std::process::exit(0);
            }
            _ => return Err(format!("Unknown argument: {flag}")),
        }
    }
    if args.population == 0 || args.repetitions == 0 || args.threads == 0
        || args.warmup_seconds < 0.0 || args.measure_seconds <= 0.0
    {
        return Err("Population, repetitions and threads must be positive; warmup must be nonnegative and measurement must be positive.".to_owned());
    }
    Ok(args)
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() { 0.0 } else { values.iter().sum::<f64>() / values.len() as f64 }
}

fn percentile95(values: &mut [f64]) -> f64 {
    if values.is_empty() { return 0.0; }
    values.sort_by(f64::total_cmp);
    let index = ((values.len() - 1) as f64 * 0.95).ceil() as usize;
    values[index]
}

fn run_one(scenario: Scenario, technique: Technique, args: &Args, repetition: usize) -> RunResult {
    let mut crowd = ZombieCrowd::default();
    crowd.set_parallel_min_zombies_override(Some(0));
    let mut config = CrowdBehaviorConfig::default();
    config.solver = technique.solver;
    config.separation_mode = technique.separation;
    config.soft_separation = technique.soft_separation;
    config.collision_enabled = technique.collision_enabled;
    config.pbd_iterations = technique.pbd_iterations;
    config.stuck_sleep_enabled = false;
    config.stuck_detection_enabled = false;
    config.sleep_wake_enabled = false;
    config.event_driven_movement = false;
    config.staggered_updates_enabled = false;
    config.cell_capacity_enabled = false;
    config.exhaustive_separation_search = false;
    crowd.set_behavior_config(config);

    let initial = scenario.positions(args.population);
    crowd.benchmark_replace_positions(initial, Vec2::ZERO);
    let target = scenario.target();
    let seed = 0xC011_1510_u64;

    let warmup_deadline = Instant::now() + Duration::from_secs_f64(args.warmup_seconds);
    while Instant::now() < warmup_deadline {
        crowd.update(FIXED_STEP, target);
    }

    // Every measured repetition gets a fresh deterministic initial state.
    let initial = scenario.positions(args.population);
    crowd.benchmark_replace_positions(initial, Vec2::ZERO);
    let measure_deadline = Instant::now() + Duration::from_secs_f64(args.measure_seconds);
    let mut update_ms = Vec::new();
    let mut spatial_ms = Vec::new();
    let mut steering_ms = Vec::new();
    let mut collision_ms = Vec::new();
    while Instant::now() < measure_deadline {
        crowd.update(FIXED_STEP, target);
        let diagnostics = crowd.diagnostics();
        update_ms.push(diagnostics.total_update_ms);
        spatial_ms.push(diagnostics.spatial_hash_ms);
        steering_ms.push(diagnostics.steering_ms);
        collision_ms.push(diagnostics.collision_ms);
    }
    let steps = update_ms.len();
    let mut p95_values = update_ms.clone();
    let p95 = percentile95(&mut p95_values);
    let quality = crowd.behavior_metrics(target);
    RunResult {
        scenario: scenario.name().to_owned(),
        technique: technique.name.to_owned(),
        repetition,
        population: args.population,
        warmup_seconds: args.warmup_seconds,
        measurement_seconds: args.measure_seconds,
        steps,
        mean_update_ms: mean(&update_ms),
        p95_update_ms: p95,
        mean_spatial_hash_ms: mean(&spatial_ms),
        mean_steering_ms: mean(&steering_ms),
        mean_collision_ms: mean(&collision_ms),
        sampled_quality: quality,
        final_population: crowd.len(),
        initial_condition_seed: seed,
        collision_enabled: technique.collision_enabled,
        solver: format!("{:?}", technique.solver),
        pbd_iterations: technique.pbd_iterations,
        separation_mode: format!("{:?}", technique.separation),
        soft_separation: technique.soft_separation,
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args().map_err(|message| std::io::Error::new(std::io::ErrorKind::InvalidInput, message))?;
    let scenarios: Vec<Scenario> = match args.scenario.as_str() {
        "all" => vec![Scenario::InitialOverlap, Scenario::DensePack, Scenario::OpenPressure],
        "overlap" => vec![Scenario::InitialOverlap],
        "dense" => vec![Scenario::DensePack],
        "open" => vec![Scenario::OpenPressure],
        other => return Err(format!("Unknown scenario: {other}").into()),
    };
    let pool = rayon::ThreadPoolBuilder::new().num_threads(args.threads).build()?;
    let results = pool.install(|| {
        let mut output = Vec::new();
        for scenario in &scenarios {
            for technique in techniques() {
                for repetition in 1..=args.repetitions {
                    eprintln!("{} | {} | repetition {}/{}", scenario.name(), technique.name, repetition, args.repetitions);
                    output.push(run_one(*scenario, technique, &args, repetition));
                }
            }
        }
        output
    });
    let report = Report {
        schema_version: SCHEMA_VERSION,
        benchmark: "Baluarte 2D Collision Lite (headless local behavior benchmark)",
        fixed_step_seconds: FIXED_STEP,
        population: args.population,
        warmup_seconds: args.warmup_seconds,
        measurement_seconds: args.measure_seconds,
        repetitions: args.repetitions,
        rayon_threads: args.threads,
        note: "Neighbor/overlap quality metrics are deterministic samples (up to 4096 zombies), not exact pair counts. Only initial_overlap, dense_pack and open_pressure are implemented in this first runner. No wall/gate scenario or exact pair/contact counters are claimed yet. All solver variants use the same production update path; this includes steering/integration and is not a pure collision-kernel microbenchmark.",
        results,
    };
    let json = serde_json::to_string_pretty(&report)?;
    fs::write(&args.output, json)?;
    println!("Report saved to {}", args.output.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenario_layouts_are_deterministic_and_have_requested_size() {
        for scenario in [Scenario::InitialOverlap, Scenario::DensePack, Scenario::OpenPressure] {
            let a = scenario.positions(257);
            let b = scenario.positions(257);
            assert_eq!(a.len(), 257);
            assert_eq!(a, b);
        }
    }

    #[test]
    fn initial_overlap_places_all_agents_at_same_point() {
        let positions = Scenario::InitialOverlap.positions(32);
        assert!(positions.iter().all(|position| *position == Vec2::ZERO));
    }
}
