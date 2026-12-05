@echo off
"%~dp0ctalk-test-server.exe"
if errorlevel 1 (
    echo.
    echo Check that the ZIP is fully extracted and Microsoft Edge WebView2 Runtime is installed.
    pause
    exit /b 1
)
