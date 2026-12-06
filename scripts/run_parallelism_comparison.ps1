$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

Write-Host "[1/3] Executando testes funcionais..."
cargo test --all-targets
if ($LASTEXITCODE -ne 0) {
    Write-Error "Os testes funcionais falharam. A comparacao nao sera iniciada."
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
Write-Host "[2/3] Benchmark sequencial: 1k, 10k e 100k zumbis..."
cargo run --release --bin navigation_benchmark -- --tests-passed --scenario all --zombies 1000,10000,100000 --parallel-min-zombies serial --output benchmark-results/parallelism-serial.json
if ($LASTEXITCODE -ne 0) {
    Write-Error "O benchmark sequencial falhou."
    exit $LASTEXITCODE
}

Write-Host ""
Write-Host "[3/3] Benchmark com Rayon: 1k, 10k e 100k zumbis..."
cargo run --release --bin navigation_benchmark -- --tests-passed --scenario all --zombies 1000,10000,100000 --parallel-min-zombies rayon --output benchmark-results/parallelism-rayon.json
if ($LASTEXITCODE -ne 0) {
    Write-Error "O benchmark com Rayon falhou."
    exit $LASTEXITCODE
}

Write-Host ""
Write-Host "Comparacao concluida."
Write-Host "Relatorios:"
Write-Host "  benchmark-results/parallelism-serial.json"
Write-Host "  benchmark-results/parallelism-rayon.json"
