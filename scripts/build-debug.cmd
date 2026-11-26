@echo off
setlocal
set "ROOT=%~dp0.."
set "MSYS_PREFIX=D:\msys64\ucrt64"
if defined MSYSTEM_PREFIX set "MSYS_PREFIX=%MSYSTEM_PREFIX%"
if defined MSYS2_ROOT if exist "%MSYS2_ROOT%\ucrt64\bin" set "MSYS_PREFIX=%MSYS2_ROOT%\ucrt64"

set "SHIM_DIR=%ROOT%\target\windows-pkg-config"
set "PKG_CONFIG=%SHIM_DIR%\pkg-config.exe"
set "PKG_CONFIG_PATH=%MSYS_PREFIX%\lib\pkgconfig"
set "PKG_CONFIG_ALLOW_SYSTEM_CFLAGS=1"
set "PATH=%SHIM_DIR%;%MSYS_PREFIX%\bin;%PATH%"

rem Avoid ring/gcc failing on a locked/restricted %%TEMP%% (Permission denied).
rem Scoped to this cmd process + cargo children only; system TEMP unchanged.
set "TEMP=%ROOT%\target\build-tmp"
set "TMP=%TEMP%"
if not exist "%TEMP%" mkdir "%TEMP%"
if not exist "%SHIM_DIR%" mkdir "%SHIM_DIR%"

rem glib-sys looks up PKG_CONFIG; recreate the shim after `cargo clean` / deleted target.
if not exist "%PKG_CONFIG%" (
  if exist "%MSYS_PREFIX%\bin\pkgconf.exe" (
    copy /Y "%MSYS_PREFIX%\bin\pkgconf.exe" "%PKG_CONFIG%" >nul
  ) else if exist "%MSYS_PREFIX%\bin\pkg-config.exe" (
    copy /Y "%MSYS_PREFIX%\bin\pkg-config.exe" "%PKG_CONFIG%" >nul
  ) else (
    echo [build-debug] missing pkgconf/pkg-config under %MSYS_PREFIX%\bin
    echo Install: pacman -S mingw-w64-ucrt-x86_64-pkgconf
    exit /b 1
  )
)
if not exist "%PKG_CONFIG_PATH%\glib-2.0.pc" (
  echo [build-debug] missing glib-2.0.pc under %PKG_CONFIG_PATH%
  echo Install: pacman -S mingw-w64-ucrt-x86_64-glib2 mingw-w64-ucrt-x86_64-gtk4
  exit /b 1
)

cd /d "%ROOT%"
if errorlevel 1 exit /b 1
cargo build %*
set "EC=%ERRORLEVEL%"
endlocal & exit /b %EC%
