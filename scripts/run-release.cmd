@echo off
setlocal
set "ROOT=%~dp0.."
set "MSYS_PREFIX=D:\msys64\ucrt64"
if defined MSYSTEM_PREFIX set "MSYS_PREFIX=%MSYSTEM_PREFIX%"
if defined MSYS2_ROOT if exist "%MSYS2_ROOT%\ucrt64\bin" set "MSYS_PREFIX=%MSYS2_ROOT%\ucrt64"

set "EXE=%ROOT%\target\release-fast\lx-music-gtk.exe"
if not exist "%EXE%" (
  echo [run-release] missing %EXE%
  echo Build first: scripts\build-debug.cmd --locked --profile release-fast --bin lx-music-gtk
  exit /b 1
)
set "PATH=%MSYS_PREFIX%\bin;%PATH%"
if not defined GSK_RENDERER set "GSK_RENDERER=cairo"
if not defined GTK_MEDIA set "GTK_MEDIA=none"
if not exist "%ROOT%\target\release-fast\portable" mkdir "%ROOT%\target\release-fast\portable"
cd /d "%ROOT%"
"%EXE%" %*
set "EC=%ERRORLEVEL%"
endlocal & exit /b %EC%
