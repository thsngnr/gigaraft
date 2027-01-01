@echo off
rem Keeps the download list in this project instead of the user profile.
set "DM_DATA=%~dp0data"
start "" "%~dp0app\bin\x64\Release\net11.0-windows10.0.26100.0\win-x64\Gigaraft.exe"
