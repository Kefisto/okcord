@echo off
rem Starts Discord Phoenix once with Okcord, changes no Discord files. Closes a running one first.
cd /d "%~dp0"
okcord-inject.exe
if errorlevel 1 pause
