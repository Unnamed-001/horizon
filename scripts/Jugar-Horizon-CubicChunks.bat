@echo off
title Horizon - Cubic Chunks Edition
setlocal enabledelayedexpansion

set "BASE_DIR=%~dp0"
set "GAME_EXE=%BASE_DIR%horizon-client.exe"
set "GAME_DIR=%BASE_DIR%cubic-game-data"
set "HOME_DIR=%BASE_DIR%cubic-game-data\home"
set "RESOURCES="

for /d %%V in ("%APPDATA%\horizon-launcher\versions\*") do (
    if exist "%%~fV\.local\horizon-client\26.3" (
        set "RESOURCES=%%~fV\.local\horizon-client\26.3"
    )
)

if "%RESOURCES%"=="" (
    echo [ERROR] No se encontraron los recursos de Minecraft 26.3 de Horizon.
    echo Instala Horizon Launcher y abre Minecraft 26.3 al menos una vez.
    pause
    exit /b 1
)

if not exist "%GAME_DIR%" mkdir "%GAME_DIR%"
if not exist "%HOME_DIR%" mkdir "%HOME_DIR%"

"%GAME_EXE%" --resources "%RESOURCES%" --game-dir "%GAME_DIR%" --home "%HOME_DIR%"

if errorlevel 1 (
    echo.
    echo Horizon se cerro con un error. Revisa el mensaje de arriba.
    pause
)
