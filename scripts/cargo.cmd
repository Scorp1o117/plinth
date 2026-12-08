@echo off
rem Runs cargo with this machine's toolchain; see scripts/cargo.ps1 for why.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0cargo.ps1" %*
exit /b %ERRORLEVEL%
