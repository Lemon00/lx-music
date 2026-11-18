@echo off
setlocal
set "ROOT=%~dp0.."
set "MSYS_PREFIX=D:\msys64\ucrt64"
if defined MSYSTEM_PREFIX set "MSYS_PREFIX=%MSYSTEM_PREFIX%"
if defined MSYS2_ROOT if exist "%MSYS2_ROOT%\ucrt64\bin" set "MSYS_PREFIX=%MSYS2_ROOT%\ucrt64"

set "EXE=%ROOT%\target\debug\lx-music-gtk.exe"
if not exist "%EXE%" (
  echo [run-debug] missing %EXE%
  echo Build first: scripts\build-debug.cmd
  exit /b 1
)

rem Debug builds need MSYS2 DLL PATH; without it Windows often exits silently.
set "PATH=%MSYS_PREFIX%\bin;%PATH%"
set "GSK_RENDERER=cairo"
set "GTK_MEDIA=none"

rem Prefer a writable portable DB next to the exe ^(avoids a broken AppData DB^).
if not exist "%ROOT%\target\debug\portable" mkdir "%ROOT%\target\debug\portable"

cd /d "%ROOT%"
"%EXE%" %*
set "EC=%ERRORLEVEL%"
if not "%EC%"=="0" (
  echo.
  echo [run-debug] exited with code %EC%
  echo If the window never appeared, open a console and re-run this script to see the error.
)
endlocal & exit /b %EC%
