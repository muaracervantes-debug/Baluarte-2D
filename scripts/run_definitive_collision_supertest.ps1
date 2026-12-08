param(
    [int]$Zombies = 100000,
    [int]$WarmupSeconds = 30,
    [int]$MeasureSeconds = 60,
    [int]$Repetitions = 5,
    [ValidateSet("all", "compact", "overlap", "wall", "gate", "open")]
    [string]$Scenario = "all",
    [string]$Output = "benchmark-results/definitive-collision-supertest.json",
    [int]$Threads = 0
)
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")
cargo build --release --bin definitive_collision_supertest
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$benchArgs = @(
    "--zombies", "$Zombies",
    "--warmup-seconds", "$WarmupSeconds",
    "--measure-seconds", "$MeasureSeconds",
    "--repetitions", "$Repetitions",
    "--scenario", "$Scenario",
    "--output", "$Output"
)
if ($Threads -gt 0) { $benchArgs += @("--threads", "$Threads") }
& "target/release/definitive_collision_supertest.exe" @benchArgs
exit $LASTEXITCODE
