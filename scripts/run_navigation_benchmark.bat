@echo off
setlocal
cd /d "%~dp0.."

echo [1/2] Executando testes funcionais...
cargo test --all-targets
if errorlevel 1 goto :failed

echo.
echo [2/2] Executando benchmark em modo release...
cargo run --release --bin navigation_benchmark -- --tests-passed %*
if errorlevel 1 goto :failed

echo.
echo Benchmark concluido.
echo Relatorio: benchmark-results\navigation-benchmark.json
pause
exit /b 0

:failed
echo.
echo A execucao falhou. Consulte a mensagem acima.
pause
exit /b 1
