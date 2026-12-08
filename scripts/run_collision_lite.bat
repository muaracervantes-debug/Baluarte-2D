@echo off
setlocal
cd /d "%~dp0.."
cargo run --release --bin collision_lite -- %*
if errorlevel 1 (
  echo.
  echo Collision Lite failed. Check the error above.
  exit /b %errorlevel%
)
endlocal
