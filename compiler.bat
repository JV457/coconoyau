@echo off
rem Recompile modelhub.exe sous Windows (Rust : https://rustup.rs)
cd /d "%~dp0"
cargo test --release || goto :erreur
cargo build --release || goto :erreur
copy /y target\release\modelhub.exe modelhub.exe
echo OK : modelhub.exe est pret.
pause
exit /b 0
:erreur
echo La compilation a echoue.
pause
exit /b 1
