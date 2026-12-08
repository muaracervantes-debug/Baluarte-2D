$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")
cargo run --release --bin collision_lite -- @args
if ($LASTEXITCODE -ne 0) {
    throw "Collision Lite failed with exit code $LASTEXITCODE"
}
