@echo off
rem Docklet Desktop Folders - dev runner (phase 1+)
setlocal
cd /d "%~dp0"

set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"

if not exist node_modules (
  echo [1/3] npm install ...
  call npm install || exit /b 1
)

echo [2/3] build frontend ...
call npm run build || exit /b 1

echo [3/3] cargo build ...
cargo build --manifest-path src-tauri\Cargo.toml || exit /b 1

echo starting Docklet ...
start "" "%~dp0src-tauri\target\debug\docklet-app.exe"
endlocal
