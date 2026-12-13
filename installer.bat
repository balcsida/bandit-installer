@echo off
rem Android installer for the Nokia Lumia 1520 (bandit) and 930 (martini), Windows launcher.
rem Options are passed through, for example: installer.bat --lang it
rem The release package has bandit-installer.exe next to this file; a source checkout builds it.
setlocal
cd /d "%~dp0"
set "EXE=%~dp0bandit-installer.exe"
if not exist "%EXE%" set "EXE=%~dp0target\release\bandit-installer.exe"
if exist "%EXE%" goto :run
where cargo >nul 2>nul || goto :none
cargo build --release --bin bandit-installer || goto :failed
:run
rem without options the installer shows its window: it gets a console of its own, which it closes
if "%~1"=="" (start "" "%EXE%" & goto :end)
"%EXE%" %*
goto :end
:none
echo bandit-installer.exe is not here and there is no cargo to build it.
echo Download the Windows package from the releases page, or install Rust: https://rustup.rs
:failed
pause
:end
endlocal
