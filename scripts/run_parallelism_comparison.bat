@echo off
setlocal
cd /d "%~dp0.."

echo [1/3] Executando testes funcionais...
cargo test --all-targets
if errorlevel 1 goto :failed

for /f "delims=" %%i in ('git rev-parse HEAD 2^>nul') do set "BALUARTE_GIT_COMMIT=%%i"
if not defined BALUARTE_GIT_COMMIT echo AVISO: nao foi possivel identificar o commit Git.

echo.
echo [2/3] Benchmark sequencial: 1k, 10k e 100k zumbis...
cargo run --release --bin navigation_benchmark -- --tests-passed --scenario all --zombies 1000,10000,100000 --parallel-min-zombies serial --output benchmark-results/parallelism-serial.json
if errorlevel 1 goto :failed

echo.
echo [3/3] Benchmark com Rayon: 1k, 10k e 100k zumbis...
cargo run --release --bin navigation_benchmark -- --tests-passed --scenario all --zombies 1000,10000,100000 --parallel-min-zombies rayon --output benchmark-results/parallelism-rayon.json
if errorlevel 1 goto :failed

echo.
echo Comparacao concluida.
echo Relatorios:
echo   benchmark-results\parallelism-serial.json
echo   benchmark-results\parallelism-rayon.json
pause
exit /b 0

:failed
echo.
echo A execucao falhou. Consulte a mensagem acima.
pause
exit /b 1
