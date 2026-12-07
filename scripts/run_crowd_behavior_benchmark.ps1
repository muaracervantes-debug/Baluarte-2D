param(
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]] $BenchmarkArgs
)

$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

Write-Host "[1/2] Executando testes funcionais..."
cargo test --all-targets
if ($LASTEXITCODE -ne 0) {
    Write-Error "Os testes funcionais falharam. O benchmark nao sera iniciado."
    exit $LASTEXITCODE
}

$revision = git rev-parse HEAD 2>$null
if ($LASTEXITCODE -eq 0 -and $revision) {
    $env:BALUARTE_GIT_COMMIT = $revision.Trim()
} else {
    Remove-Item Env:BALUARTE_GIT_COMMIT -ErrorAction SilentlyContinue
    Write-Warning "Nao foi possivel identificar o commit Git."
}

Write-Host ""
Write-Host "[2/2] Executando benchmark independente em modo release..."
& cargo run --release --bin crowd_behavior_benchmark -- --tests-passed @BenchmarkArgs
if ($LASTEXITCODE -ne 0) {
    Write-Error "O benchmark falhou."
    exit $LASTEXITCODE
}

Write-Host ""
Write-Host "Relatorio salvo em benchmark-results/crowd-behavior-benchmark.json"
