#Requires -Version 7
param(
    [switch]$SkipBuild,
    [string]$OutDir = ""
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
if (-not $OutDir) { $OutDir = Join-Path $Root "dist\windows" }
# Only allow wiping/writing under <repo>\dist — refuse drive roots, home, repo root.
$DistRoot = [System.IO.Path]::GetFullPath((Join-Path $Root "dist"))
$OutDir = [System.IO.Path]::GetFullPath($OutDir, $Root).TrimEnd([System.IO.Path]::DirectorySeparatorChar)
$sep = [System.IO.Path]::DirectorySeparatorChar
$underDist = $OutDir.StartsWith($DistRoot + $sep, [System.StringComparison]::OrdinalIgnoreCase)
if (-not $underDist) {
    throw "Refusing -OutDir '$OutDir'; must be a child directory of '$DistRoot'."
}
# A lexical prefix does not constrain a junction/symlink target. Check every
# existing component before any recursive package cleanup can run.
function Assert-NoReparsePath([string]$Candidate) {
    $probe = [System.IO.Path]::GetFullPath($Candidate)
    if (-not $probe.StartsWith($Root + [System.IO.Path]::DirectorySeparatorChar, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing path outside workspace: $probe"
    }
    while ($probe -and -not $probe.Equals($Root, [System.StringComparison]::OrdinalIgnoreCase)) {
        if (Test-Path -LiteralPath $probe) {
            $item = Get-Item -LiteralPath $probe -Force
            if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) {
                throw "Refusing package path through a junction/symlink: $probe"
            }
        }
        $probe = Split-Path -Parent $probe
    }
}
Assert-NoReparsePath $OutDir
$ExeName = "lx-music.exe"

function Find-MsysRoot {
    foreach ($p in @(
        $env:MSYS2_ROOT,
        $env:MSYSTEM_PREFIX,
        "C:\msys64",
        "D:\msys64",
        "C:\tools\msys64"
    )) {
        if (-not $p) { continue }
        if (Test-Path -LiteralPath (Join-Path $p "ucrt64")) { return $p }
        if (Test-Path -LiteralPath (Join-Path $p "mingw64")) { return $p }
        $leaf = Split-Path -Leaf $p
        if ($leaf -in @("ucrt64", "mingw64", "clang64") -and (Test-Path -LiteralPath $p)) {
            return (Split-Path -Parent $p)
        }
    }
    return $null
}

function Resolve-PkgConfig([string]$BinDir) {
    foreach ($name in @("pkg-config.exe", "pkgconf.exe")) {
        $p = Join-Path $BinDir $name
        if (Test-Path -LiteralPath $p) { return $p }
    }
    return $null
}

function Use-GnuEnv([string]$MsysRoot) {
    $candidates = @(
        (Join-Path $MsysRoot "ucrt64"),
        (Join-Path $MsysRoot "mingw64"),
        (Join-Path $MsysRoot "clang64")
    )
    $prefix = $null
    foreach ($c in $candidates) {
        $pc = Join-Path $c "lib\pkgconfig\gtk4.pc"
        if (Test-Path -LiteralPath $pc) {
            $prefix = $c
            break
        }
    }
    if (-not $prefix) {
        throw "gtk4.pc not found under $MsysRoot (checked ucrt64/mingw64/clang64)."
    }

    $bin = Join-Path $prefix "bin"
    $pkgConfig = Resolve-PkgConfig $bin
    if (-not $pkgConfig) {
        throw "pkg-config/pkgconf not found in $bin"
    }

    $shimDir = Join-Path $Root "target\windows-pkg-config"
    New-Item -ItemType Directory -Path $shimDir -Force | Out-Null
    $shim = Join-Path $shimDir "pkg-config.exe"
    Copy-Item -LiteralPath $pkgConfig -Destination $shim -Force

    $env:Path = "$shimDir;$bin;$env:Path"
    $env:PKG_CONFIG_PATH = Join-Path $prefix "lib\pkgconfig"
    $env:PKG_CONFIG_ALLOW_SYSTEM_CFLAGS = "1"
    $env:PKG_CONFIG = $shim
    $env:MSYSTEM_PREFIX = $prefix
    Write-Host "PKG_CONFIG=$env:PKG_CONFIG"
    Write-Host "PKG_CONFIG_PATH=$env:PKG_CONFIG_PATH"
    # Capture stdout so it does not pollute this function's return value.
    $gtkVer = & $shim --modversion gtk4
    if ($LASTEXITCODE -ne 0) {
        throw "pkg-config cannot query gtk4"
    }
    & $shim --atleast-version=4.12 gtk4
    if ($LASTEXITCODE -ne 0) { throw "GTK4 4.12+ is required" }
    Write-Host "gtk4 version: $gtkVer"
    return $prefix
}

Write-Host "==> LX Music GTK Windows pack"
Set-Location -LiteralPath $Root

$msys = Find-MsysRoot
if (-not $msys) {
    throw @"
GTK4 toolchain not found.
Install MSYS2, then:
  pacman -S --needed mingw-w64-ucrt-x86_64-gtk4 mingw-w64-ucrt-x86_64-toolchain mingw-w64-ucrt-x86_64-pkgconf
Or set MSYS2_ROOT.
"@
}

$prefix = Use-GnuEnv $msys | Select-Object -Last 1
if (-not $prefix -or -not (Test-Path -LiteralPath $prefix)) {
    throw "Failed to resolve MSYS2 GTK prefix (got: $prefix)"
}
Write-Host "MSYS2 prefix: $prefix"

if (-not $SkipBuild) {
    rustup target add x86_64-pc-windows-gnu | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "rustup failed with exit code $LASTEXITCODE" }
    cargo build --release --locked --target x86_64-pc-windows-gnu --bin lx-music
    if ($LASTEXITCODE -ne 0) { throw "cargo build (desktop) failed with exit code $LASTEXITCODE" }
    cargo build --release --locked --target x86_64-pc-windows-gnu -p lx-music-tui
    if ($LASTEXITCODE -ne 0) { throw "cargo build (tui) failed with exit code $LASTEXITCODE" }
}

$built = Join-Path $Root "target\x86_64-pc-windows-gnu\release\$ExeName"
if ($SkipBuild -and -not (Test-Path -LiteralPath $built)) {
    $fallback = Join-Path $Root "target\release\$ExeName"
    if (Test-Path -LiteralPath $fallback) { $built = $fallback }
}
if (-not (Test-Path -LiteralPath $built)) {
    throw "Build output not found: $built"
}

# Assemble and validate privately before replacing an existing runnable folder.
$InstallDir = $OutDir
$OutDir = Join-Path $DistRoot ('.windows-runtime-' + [guid]::NewGuid().ToString('N'))
Assert-NoReparsePath $OutDir
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
try {
Copy-Item -LiteralPath $built -Destination (Join-Path $OutDir $ExeName)

$binDir = Join-Path $prefix "bin"
if (-not (Test-Path -LiteralPath $binDir)) {
    throw "GTK bin dir not found: $binDir"
}

# Seed list: GTK stack + GStreamer (GTK4 Windows D3D12/media pulls these at runtime)
# + recursive PE imports so transitive deps are packed.
$dllPatterns = @(
    "libgtk-4-*.dll", "gtk-4-*.dll",
    "libgdk-4-*.dll", "gdk-4-*.dll",
    "libgsk-4-*.dll", "gsk-4-*.dll",
    "libglib-2.0-*.dll", "glib-2.0-*.dll",
    "libgobject-2.0-*.dll", "gobject-2.0-*.dll",
    "libgio-2.0-*.dll", "gio-2.0-*.dll",
    "libgmodule-2.0-*.dll", "gmodule-2.0-*.dll",
    "libgthread-2.0-*.dll", "gthread-2.0-*.dll",
    "libgdk_pixbuf-2.0-*.dll", "gdk_pixbuf-2.0-*.dll",
    "libcairo-*.dll", "cairo-*.dll",
    "libpangocairo-1.0-*.dll", "pangocairo-1.0-*.dll",
    "libpango-1.0-*.dll", "pango-1.0-*.dll",
    "libpangoft2-1.0-*.dll", "pangoft2-1.0-*.dll",
    "libpangowin32-1.0-*.dll", "pangowin32-1.0-*.dll",
    "libharfbuzz-*.dll", "harfbuzz-*.dll",
    "libgraphene-1.0-*.dll", "graphene-1.0-*.dll",
    "libepoxy-0.dll", "epoxy-0.dll",
    "libffi-*.dll", "ffi-*.dll",
    "libintl-*.dll", "intl-*.dll",
    "libpcre2-8-*.dll", "pcre2-8-*.dll",
    "libiconv-*.dll", "iconv-*.dll",
    "libpng16-*.dll", "libpng16-16.dll",
    "zlib1.dll", "libz.dll",
    "libpixman-1-*.dll", "pixman-1-*.dll",
    "libfreetype-*.dll", "freetype-*.dll",
    "libfontconfig-*.dll", "fontconfig-*.dll",
    "libexpat-*.dll", "expat-*.dll",
    "libfribidi-*.dll", "fribidi-*.dll",
    "libtiff-*.dll", "tiff-*.dll",
    "libjpeg-*.dll", "jpeg-*.dll",
    "liblzo2-*.dll", "lzo2-*.dll",
    "libbz2-*.dll", "bzip2.dll", "libbzip2-*.dll",
    "libbrotlicommon*.dll", "brotlicommon*.dll",
    "libbrotlidec*.dll", "brotlidec*.dll",
    "libbrotlienc*.dll", "brotlienc*.dll",
    "libstdc++-*.dll", "libgcc_s_seh-*.dll", "libwinpthread-*.dll",
    "libvulkan-1.dll", "vulkan-1.dll",
    "libxml2-*.dll", "liblcms2-*.dll", "librsvg-*.dll",
    "libcroco-*.dll", "libdav1d-*.dll", "libwebp-*.dll", "libwebpmux-*.dll",
    "libsharpyuv-*.dll", "libdeflate*.dll",
    # GTK4 from MSYS2 is linked against GStreamer; omitting these makes the
    # process fail at startup with STATUS_DLL_NOT_FOUND (0xC0000135).
    "libgst*.dll", "libgstreamer-*.dll", "liborc-*.dll", "orc-*.dll"
)

function Get-PeDllImports([string]$PePath, [string]$Objdump) {
    if (-not (Test-Path -LiteralPath $Objdump)) { throw "PE dependency scanner missing: $Objdump" }
    if (-not (Test-Path -LiteralPath $PePath)) { return @() }
    $names = [System.Collections.Generic.List[string]]::new()
    & $Objdump -p -- $PePath 2>$null | ForEach-Object {
        if ($_ -match 'DLL Name:\s+(\S+\.dll)\s*$') {
            $names.Add($Matches[1])
        }
    }
    if ($LASTEXITCODE -ne 0) { throw "PE import scan failed: $PePath" }
    return $names
}

function Copy-DllIfPresent(
    [string]$Name,
    [string]$SearchDir,
    [string]$DestDir,
    [System.Collections.Generic.HashSet[string]]$Copied,
    [System.Collections.Generic.Queue[string]]$Queue
) {
    $src = Join-Path $SearchDir $Name
    if (-not (Test-Path -LiteralPath $src -PathType Leaf)) {
        # Windows API sets are resolved by the loader, not shipped as GTK DLLs.
        if ($Name -match '^(api-ms-win-|ext-ms-win-)' -or
            (Test-Path -LiteralPath (Join-Path $env:SystemRoot "System32\$Name") -PathType Leaf)) { return }
        throw "Unresolved PE dependency '$Name' (searched $SearchDir and System32)"
    }
    if (-not $Copied.Add($Name)) { return }
    Copy-Item -LiteralPath $src -Destination (Join-Path $DestDir $Name) -Force
    $Queue.Enqueue($src)
}

function Expand-PeDependencyQueue(
    [System.Collections.Generic.Queue[string]]$Queue,
    [string]$SearchDir,
    [string]$DestDir,
    [System.Collections.Generic.HashSet[string]]$Copied,
    [string]$Objdump
) {
    while ($Queue.Count -gt 0) {
        $pe = $Queue.Dequeue()
        foreach ($dep in (Get-PeDllImports $pe $Objdump)) {
            Copy-DllIfPresent $dep $SearchDir $DestDir $Copied $Queue
        }
    }
}

$copiedNames = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
$queue = [System.Collections.Generic.Queue[string]]::new()
$objdump = Join-Path $binDir "objdump.exe"

foreach ($pat in $dllPatterns) {
    Get-ChildItem -LiteralPath $binDir -Filter $pat -File -ErrorAction SilentlyContinue | ForEach-Object {
        Copy-DllIfPresent $_.Name $binDir $OutDir $copiedNames $queue
    }
}

# Walk imports of the shipped exe + every seeded DLL.
$queue.Enqueue((Join-Path $OutDir $ExeName))
Expand-PeDependencyQueue $queue $binDir $OutDir $copiedNames $objdump

$requiredHints = @("libgtk-4", "gtk-4", "libglib-2.0", "glib-2.0")
$hasGtk = $copiedNames | Where-Object { $_ -like "libgtk-4*.dll" -or $_ -like "gtk-4*.dll" }
$hasGlib = $copiedNames | Where-Object { $_ -like "libglib-2.0*.dll" -or $_ -like "glib-2.0*.dll" }
if (-not $hasGtk -or -not $hasGlib) {
    $sample = Get-ChildItem -LiteralPath $binDir -Filter "*.dll" -File -ErrorAction SilentlyContinue |
        Select-Object -First 40 -ExpandProperty Name
    throw @"
Required GTK DLLs missing under $binDir
Copied: $($copiedNames.Count) files
Has GTK: $($null -ne $hasGtk); Has GLib: $($null -ne $hasGlib)
Sample DLLs: $($sample -join ', ')
Hints: $($requiredHints -join ', ')
"@
}
Write-Host "Copied $($copiedNames.Count) runtime DLLs from $binDir"

foreach ($rel in @("lib\gdk-pixbuf-2.0", "share\glib-2.0\schemas", "share\icons\Adwaita")) {
    $src = Join-Path $prefix $rel
    if (Test-Path -LiteralPath $src) {
        $dest = Join-Path $OutDir $rel
        New-Item -ItemType Directory -Path (Split-Path $dest -Parent) -Force | Out-Null
        Copy-Item -LiteralPath $src -Destination $dest -Recurse -Force
    }
}

# Pixbuf loaders are loaded via g_module; walk their PE deps too.
$loaderRoot = Join-Path $OutDir "lib\gdk-pixbuf-2.0"
if (Test-Path -LiteralPath $loaderRoot) {
    Get-ChildItem -LiteralPath $loaderRoot -Filter "*.dll" -File -Recurse -ErrorAction SilentlyContinue | ForEach-Object {
        $queue.Enqueue($_.FullName)
    }
    Expand-PeDependencyQueue $queue $binDir $OutDir $copiedNames $objdump
    Write-Host "After pixbuf loaders: $($copiedNames.Count) runtime DLLs"
}

$compile = Join-Path $prefix "bin\glib-compile-schemas.exe"
$schemaDir = Join-Path $OutDir "share\glib-2.0\schemas"
if (-not (Test-Path -LiteralPath $compile -PathType Leaf) -or -not (Test-Path -LiteralPath $schemaDir -PathType Container)) {
    throw "GTK schema compiler or schema directory missing"
}
& $compile $schemaDir
if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath (Join-Path $schemaDir 'gschemas.compiled') -PathType Leaf)) {
    throw "glib-compile-schemas failed or produced no compiled schema"
}

$loaderDir = Join-Path $OutDir "lib\gdk-pixbuf-2.0\2.10.0\loaders"
$cacheFile = Join-Path $OutDir "lib\gdk-pixbuf-2.0\2.10.0\loaders.cache"
$queryLoaders = Join-Path $binDir "gdk-pixbuf-query-loaders.exe"
if ((Test-Path -LiteralPath $queryLoaders) -and (Test-Path -LiteralPath $loaderDir)) {
    $oldPath = $env:Path
    $env:Path = "$OutDir;$binDir;$oldPath"
    try {
        $loaderDlls = Get-ChildItem -LiteralPath $loaderDir -Filter "*.dll" -File | ForEach-Object { $_.FullName }
        if ($loaderDlls.Count -gt 0) {
            $raw = & $queryLoaders @loaderDlls 2>$null
            if ($LASTEXITCODE -ne 0 -or -not $raw) { throw "gdk-pixbuf-query-loaders failed" }
            if ($LASTEXITCODE -eq 0 -and $raw) {
                $rewritten = foreach ($line in $raw) {
                    if ($line -match '^".+[\\/]loaders[\\/]([^"]+)"') {
                        '"' + ($Matches[1]) + '"'
                    } else {
                        $line
                    }
                }
                Set-Content -LiteralPath $cacheFile -Value $rewritten -Encoding utf8
                Write-Host "Wrote gdk-pixbuf loaders.cache"
            }
        }
    } finally {
        $env:Path = $oldPath
    }
}

New-Item -ItemType Directory -Path (Join-Path $OutDir "portable") -Force | Out-Null

$iconsSrc = Join-Path $Root "resources\icons"
$iconsDst = Join-Path $OutDir "share\icons"
if (Test-Path -LiteralPath $iconsSrc) {
    New-Item -ItemType Directory -Path $iconsDst -Force | Out-Null
    Get-ChildItem -LiteralPath $iconsSrc -Force |
        ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination $iconsDst -Recurse -Force }
}
@"
GTK_EXE_PREFIX=.
GSETTINGS_SCHEMA_DIR=share/glib-2.0/schemas
GDK_PIXBUF_MODULEDIR=lib/gdk-pixbuf-2.0/2.10.0/loaders
GSK_RENDERER=cairo
GTK_MEDIA=none
"@ | Set-Content -LiteralPath (Join-Path $OutDir "env.txt") -Encoding utf8

@"
@echo off
setlocal
cd /d "%~dp0"
set GTK_EXE_PREFIX=%~dp0
set GTK_DATA_PREFIX=%~dp0
set GSETTINGS_SCHEMA_DIR=%~dp0share\glib-2.0\schemas
set GDK_PIXBUF_MODULEDIR=%~dp0lib\gdk-pixbuf-2.0\2.10.0\loaders
if exist "%~dp0lib\gdk-pixbuf-2.0\2.10.0\loaders.cache" set GDK_PIXBUF_MODULE_FILE=%~dp0lib\gdk-pixbuf-2.0\2.10.0\loaders.cache
if not defined GSK_RENDERER set GSK_RENDERER=cairo
if not defined GTK_MEDIA set GTK_MEDIA=none
"%~dp0lx-music.exe" %*
set "EC=%ERRORLEVEL%"
endlocal & exit /b %EC%
"@ | Set-Content -LiteralPath (Join-Path $OutDir "run.cmd") -Encoding ascii

$zip = Join-Path $Root "dist\lx-music-windows-x64.zip"
Assert-NoReparsePath $zip
New-Item -ItemType Directory -Path (Split-Path $zip -Parent) -Force | Out-Null
# The private runtime contains only an empty portable directory.
$temporaryZip = Join-Path $DistRoot (".windows-package-" + [guid]::NewGuid().ToString('N') + ".zip")
try {
    Compress-Archive -Path (Join-Path $OutDir "*") -DestinationPath $temporaryZip
    Assert-NoReparsePath $InstallDir
    Assert-NoReparsePath (Join-Path $InstallDir 'portable')
    if (Test-Path -LiteralPath $InstallDir) {
        $runtimeItems = @(Get-ChildItem -LiteralPath $InstallDir -Force | Where-Object { $_.Name -ne 'portable' })
        foreach ($item in $runtimeItems) { Assert-NoReparsePath $item.FullName }
        foreach ($item in $runtimeItems) { Remove-Item -LiteralPath $item.FullName -Recurse -Force }
    } else {
        New-Item -ItemType Directory -Path $InstallDir | Out-Null
    }
    Get-ChildItem -LiteralPath $OutDir -Force |
        Where-Object { $_.Name -ne 'portable' } |
        ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination $InstallDir -Recurse -Force }
    New-Item -ItemType Directory -Path (Join-Path $InstallDir 'portable') -Force | Out-Null
    Assert-NoReparsePath $zip
    Move-Item -LiteralPath $temporaryZip -Destination $zip -Force
} finally {
    if (Test-Path -LiteralPath $temporaryZip) {
        Assert-NoReparsePath $temporaryZip
        Remove-Item -LiteralPath $temporaryZip -Force
    }
}
Write-Host "Windows package: $zip"
Write-Host "Folder: $InstallDir"
$tuiBuilt = Join-Path $Root "target\x86_64-pc-windows-gnu\release\lx-music-tui.exe"
if (Test-Path -LiteralPath $tuiBuilt) {
    $tuiDist = Join-Path $Root "dist\lx-music-tui-windows-x64.exe"
    Assert-NoReparsePath $tuiDist
    Copy-Item -LiteralPath $tuiBuilt -Destination $tuiDist -Force
    Write-Host "Windows TUI: $tuiDist"
}
} finally {
    Assert-NoReparsePath $OutDir
    Remove-Item -LiteralPath $OutDir -Recurse -Force
}
