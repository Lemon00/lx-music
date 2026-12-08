#Requires -Version 7
param([ValidateSet('check', 'theme', 'ui', 'radio', 'build')][string]$Stage = 'ui')
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
$msysPrefix = if ($env:MSYSTEM_PREFIX) { $env:MSYSTEM_PREFIX } else { 'D:\msys64\ucrt64' }
$env:PATH = "$msysPrefix\bin;$env:PATH"
$env:PKG_CONFIG = "$msysPrefix\bin\pkgconf.exe"
$env:PKG_CONFIG_PATH = "$msysPrefix\lib\pkgconfig"
$env:PKG_CONFIG_ALLOW_SYSTEM_CFLAGS = '1'
$artifactDir = Join-Path (Get-Location) 'target\interface-modules-20261208'
New-Item -ItemType Directory -Force -Path $artifactDir | Out-Null
$env:TEMP = Join-Path $artifactDir 'tmp'
$env:TMP = $env:TEMP
New-Item -ItemType Directory -Force -Path $env:TEMP | Out-Null
$env:GSK_RENDERER = 'cairo'
$env:GTK_MEDIA = 'none'
$env:LX_UI_CAPTURE_DIR = Join-Path $artifactDir 'captures'
$log = Join-Path $artifactDir "$Stage.log"
switch ($Stage) {
    'check' { cargo check --offline --locked --all-targets *> $log }
    'theme' { cargo test --offline --locked --lib ui::theme::tests -- --nocapture *> $log }
    'ui' { cargo test --offline --locked --test interface_design --test radio_catalog --test search_input -- --nocapture *> $log }
    'radio' { cargo test --offline --locked --test radio_catalog -- --nocapture *> $log }
    'build' { cargo build --offline --locked --bin lx-music *> $log }
}
$code = $LASTEXITCODE
Get-Content -LiteralPath $log -Tail 65
exit $code
