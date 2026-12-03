@echo off
setlocal
set "ROOT=%~dp0.."
set "MSYS_PREFIX=D:\msys64\ucrt64"
if defined MSYSTEM_PREFIX set "MSYS_PREFIX=%MSYSTEM_PREFIX%"
if defined MSYS2_ROOT if exist "%MSYS2_ROOT%\ucrt64\bin" set "MSYS_PREFIX=%MSYS2_ROOT%\ucrt64"

set "EXE=%ROOT%\target\release\lx-music-tui.exe"
if not exist "%EXE%" set "EXE=%ROOT%\target\release-fast\lx-music-tui.exe"
if not exist "%EXE%" set "EXE=%ROOT%\target\debug\lx-music-tui.exe"
if not exist "%EXE%" (
  echo [run-tui] missing lx-music-tui.exe
  echo Build first: cargo build -p lx-music-tui
  exit /b 1
)
set "PATH=%MSYS_PREFIX%\bin;%PATH%"
cd /d "%ROOT%"
"%EXE%" %*
set "EC=%ERRORLEVEL%"
endlocal & exit /b %EC%
