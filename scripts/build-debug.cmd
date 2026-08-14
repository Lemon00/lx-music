@echo off
setlocal
set "ROOT=%~dp0\.."
set "PKG_CONFIG=%ROOT%\target\windows-pkg-config\pkg-config.exe"
set "PKG_CONFIG_PATH=D:\msys64\ucrt64\lib\pkgconfig"
set "PKG_CONFIG_ALLOW_SYSTEM_CFLAGS=1"
set "PATH=%ROOT%\target\windows-pkg-config;D:\msys64\ucrt64\bin;%PATH%"
cargo build %*
endlocal
