@echo off
rem Removes Okcord and puts Discord.exe back as it was. Closes a running one and starts it again.
cd /d "%~dp0"
okcord-inject.exe --uninstall
echo.
pause
