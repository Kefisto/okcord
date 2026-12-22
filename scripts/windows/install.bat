@echo off
rem Installs Okcord into Discord Phoenix. Close Discord first, also in the tray.
cd /d "%~dp0"
echo n| okcord-inject.exe --install
echo.
pause
