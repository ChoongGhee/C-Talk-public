@echo off
cd /d "%~dp0"
ctalk-test-server.exe
if errorlevel 1 pause
