@echo off
rem Installs Okcord into Discord Phoenix. Closes a running one and starts it again.
cd /d "%~dp0"
echo n| okcord-inject.exe --install
echo.
pause
