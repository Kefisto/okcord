@echo off
rem Removes Okcord and puts Discord.exe back as it was. Close Discord first.
cd /d "%~dp0"
okcord-inject.exe --uninstall
echo.
pause
