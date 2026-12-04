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

Write-Host ""
Write-Host "[2/2] Executando benchmark em modo release..."
& cargo run --release --bin navigation_benchmark -- --tests-passed @BenchmarkArgs
if ($LASTEXITCODE -ne 0) {
    Write-Error "O benchmark falhou."
    exit $LASTEXITCODE
}

Write-Host ""
Write-Host "Relatorio salvo em benchmark-results/navigation-benchmark.json"
