@echo off
rem Tests, builds and packs Watch into dist\. Publishes nothing.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\build.ps1"
if errorlevel 1 (echo. & echo BUILD FAILED. & pause & exit /b 1)
pause
