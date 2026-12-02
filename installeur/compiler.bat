@echo off
cd /d "%~dp0"
cargo build --release
if errorlevel 1 (pause & exit /b 1)
copy /y target\release\coco-installeur.exe CocoNoyau-Installer.exe
pause
