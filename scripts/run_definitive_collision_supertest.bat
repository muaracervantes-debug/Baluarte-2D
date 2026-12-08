@echo off
setlocal
cd /d "%~dp0.."
cargo build --release --bin definitive_collision_supertest
if errorlevel 1 exit /b %errorlevel%
target\release\definitive_collision_supertest.exe %*
exit /b %errorlevel%
