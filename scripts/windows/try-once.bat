@echo off
rem Starts Discord Phoenix once with Okcord, changes no Discord files.
cd /d "%~dp0"
okcord-inject.exe
if errorlevel 1 pause
