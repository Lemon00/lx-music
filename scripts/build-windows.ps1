#Requires -Version 7
param(
    [switch]$SkipBuild,
    [switch]$NoLld,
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

    # Point PKG_CONFIG directly at the MSYS2 pkgconf/pkg-config binary in place
    # rather than copying it into target/. No shim copy is needed: PKG_CONFIG pins
    # the cargo pkg-config crate and prepending $bin covers by-name lookups.
    $shim = $pkgConfig
    $env:Path = "$bin;$env:Path"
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

    # Link with LLVM LLD instead of GNU ld.bfd via MSYS2 gcc (-fuse-ld=lld).
    # LLD merges import descriptors into one per DLL (ld.bfd leaves duplicate
    # kernel32.dll/ntdll.dll descriptors that look like rebuilt import tables),
    # emits a Load Configuration Directory, and stamps linker 14.0 / subsystem
    # 6.0 instead of XP-era subsystem 4.0/5.2 — all closer to normal Windows
    # GUI executables in 360/QVM static heuristics.
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = Join-Path $prefix "bin\gcc.exe"
    if (-not $NoLld) {
        $sysroot = (& rustc --print sysroot).Trim()
        # ld.lld.exe runs on the host and ships inside lib/rustlib/<host-triple>/bin/gcc-ld
        # (CI uses an MSVC host toolchain cross-compiling to x86_64-pc-windows-gnu).
        $hostTriple = (& rustc -vV | Select-String '^host:\s+(\S+)' | ForEach-Object { $_.Matches[0].Groups[1].Value }).Trim()
        $candidates = @(
            (Join-Path $sysroot "lib\rustlib\$hostTriple\bin\gcc-ld\ld.lld.exe"),
            (Join-Path $sysroot "lib\rustlib\x86_64-pc-windows-gnu\bin\gcc-ld\ld.lld.exe")
        )
        $ldLld = $candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
        if (-not $ldLld) {
            throw "rust-lld not found (tried: $($candidates -join ', ')); pass -NoLld to use GNU ld"
        }
        $gccLdSlash = ((Split-Path $ldLld -Parent) -replace '\\', '/') + '/'
        $lldFlags = "-C link-arg=-fuse-ld=lld -C link-arg=-B$gccLdSlash"
        # Scope to x86_64-pc-windows-gnu via target-specific flags so MSVC host
        # build scripts / proc-macros never receive MinGW lld link args. (Only fall
        # back to RUSTFLAGS if the caller already set RUSTFLAGS, which overrides
        # Cargo target-specific rustflags by precedence.)
        if ($env:RUSTFLAGS) {
            $env:RUSTFLAGS = "$env:RUSTFLAGS $lldFlags"
        } elseif ($env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS) {
            $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS = "$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS $lldFlags"
        } else {
            $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS = $lldFlags
        }
        Write-Host "Using LLD linker: $ldLld (host=$hostTriple)"
    }

    cargo build --release --locked --target x86_64-pc-windows-gnu --bin lx-music
    if ($LASTEXITCODE -ne 0) { throw "cargo build (desktop) failed with exit code $LASTEXITCODE" }
    cargo build --release --locked --target x86_64-pc-windows-gnu -p lx-music-tui
    if ($LASTEXITCODE -ne 0) { throw "cargo build (tui) failed with exit code $LASTEXITCODE" }
}

$TargetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root "target" }
$built = Join-Path $TargetRoot "x86_64-pc-windows-gnu\release\$ExeName"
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

# Pack the transitive static PE import closure of lx-music.exe. Every DLL in
# that closure is resolved by the Windows loader before main() runs, so all of
# them must sit next to lx-music.exe (note: MSYS2's libgtk-4-1.dll statically
# imports GStreamer, Vulkan and libepoxy even with GTK_MEDIA=none / cairo GSK;
# those modules' plugins are never loaded because GTK_MEDIA=none and GDK_DISABLE
# disable the GPU backends, and no GStreamer plugin directory is shipped).
#
# GDK Pixbuf on MSYS2 has PNG/JPEG/TIFF/BMP/GIF/ICO built into
# libgdk_pixbuf-2.0-0.dll, so external PNG/JPEG loader DLLs are redundant.
# SVG (Adwaita symbolic icons) is an external g_module plugin: MSYS2 names it
# pixbufloader_svg.dll (older/other builds may use libpixbufloader-svg.dll).
$pixbufLoaderDir = Join-Path $prefix "lib\gdk-pixbuf-2.0\2.10.0\loaders"
$pixbufLoaderCandidates = @(
    "pixbufloader_svg.dll",
    "libpixbufloader-svg.dll"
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

# Walk imports of the shipped exe first; every DLL it links is pulled in.
$queue.Enqueue((Join-Path $OutDir $ExeName))
Expand-PeDependencyQueue $queue $binDir $OutDir $copiedNames $objdump
Write-Host "After exe imports: $($copiedNames.Count) runtime DLLs"

# Copy only the SVG pixbuf loader (PNG/JPEG are built into libgdk_pixbuf-2.0-0.dll)
# into the bundle root next to lx-music.exe and walk its PE imports (librsvg /
# libxml2 also land in root). Keeping the single loader in root makes bare-name
# resolution in loaders.cache unambiguous and avoids shipping a lib/ subtree.
if (-not (Test-Path -LiteralPath $pixbufLoaderDir -PathType Container)) {
    throw "gdk-pixbuf loaders directory not found: $pixbufLoaderDir"
}
$loaderSourceFiles = @()
foreach ($name in $pixbufLoaderCandidates) {
    $src = Join-Path $pixbufLoaderDir $name
    if (-not (Test-Path -LiteralPath $src -PathType Leaf)) { continue }
    if ($copiedNames.Add($name)) {
        Copy-Item -LiteralPath $src -Destination (Join-Path $OutDir $name) -Force
    }
    $loaderSourceFiles += $src
    $queue.Enqueue($src)
}
if ($loaderSourceFiles.Count -eq 0) {
    $sample = Get-ChildItem -LiteralPath $pixbufLoaderDir -Filter "*.dll" -File -ErrorAction SilentlyContinue |
        Select-Object -First 20 -ExpandProperty Name
    throw @"
Required SVG gdk-pixbuf loader missing under $pixbufLoaderDir (Adwaita icons need it).
Available: $($sample -join ', ')
"@
}
Expand-PeDependencyQueue $queue $binDir $OutDir $copiedNames $objdump
Write-Host "Root runtime DLLs (incl. SVG loader): $($loaderSourceFiles.Count) loader(s), closure files=$($copiedNames.Count)"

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

# GSettings: GTK only reads gschemas.compiled at runtime; do not ship XML sources.
$compile = Join-Path $prefix "bin\glib-compile-schemas.exe"
$schemaSrc = Join-Path $prefix "share\glib-2.0\schemas"
$schemaDir = Join-Path $OutDir "share\glib-2.0\schemas"
if (-not (Test-Path -LiteralPath $compile -PathType Leaf) -or -not (Test-Path -LiteralPath $schemaSrc -PathType Container)) {
    throw "GTK schema compiler or schema directory missing"
}
New-Item -ItemType Directory -Path $schemaDir -Force | Out-Null
Get-ChildItem -LiteralPath $schemaSrc -Filter "*.xml" -File | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $schemaDir $_.Name) -Force
}
& $compile $schemaDir
if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath (Join-Path $schemaDir 'gschemas.compiled') -PathType Leaf)) {
    throw "glib-compile-schemas failed or produced no compiled schema"
}
Get-ChildItem -LiteralPath $schemaDir -Filter "*.xml" -File | ForEach-Object {
    Remove-Item -LiteralPath $_.FullName -Force
}

# Adwaita icons for GTK: skip the `cursors` subtree (X11 mouse cursors unused by
# GTK4 on Windows, ~3.9 MB) and only copy icon theme directories/files.
$adwaitaSrc = Join-Path $prefix "share\icons\Adwaita"
$adwaitaDst = Join-Path $OutDir "share\icons\Adwaita"
if (Test-Path -LiteralPath $adwaitaSrc -PathType Container) {
    New-Item -ItemType Directory -Path $adwaitaDst -Force | Out-Null
    Get-ChildItem -LiteralPath $adwaitaSrc -Force | Where-Object { $_.Name -ne 'cursors' } | ForEach-Object {
        Copy-Item -LiteralPath $_.FullName -Destination $adwaitaDst -Recurse -Force
    }
}

# loaders.cache sits in root alongside the SVG loader DLL and references it by
# bare filename. GDK Pixbuf resolves bare module names into the bundle root,
# and dependencies (librsvg/libxml2) are also in root, so this works portably
# from any extraction path without embedding build-machine absolute paths.
$cacheFile = Join-Path $OutDir "loaders.cache"
$srcCache = Join-Path $pixbufLoaderDir "..\loaders.cache"
$srcCache = (Resolve-Path -LiteralPath $srcCache).Path
$srcBlocks = (Get-Content -LiteralPath $srcCache -Raw) -split '(\r?\n){2,}'
$outLines = @(
    '# GdkPixbuf Image Loader Modules file',
    '# Generated by build-windows.ps1 (portable entries relative to this file)',
    '#'
)
foreach ($block in $srcBlocks) {
    $blockLines = @($block -split "`r?`n" | Where-Object { $_.Trim() -ne '' -and -not $_.Trim().StartsWith('#') })
    if ($blockLines.Count -eq 0) { continue }
    $firstLower = $blockLines[0].Trim().ToLowerInvariant()
    $matchedLeaf = $null
    foreach ($loaderSrc in $loaderSourceFiles) {
        $leaf = Split-Path $loaderSrc -Leaf
        if ($firstLower.EndsWith($leaf.ToLowerInvariant() + '"')) {
            $matchedLeaf = $leaf
            break
        }
    }
    if (-not $matchedLeaf) { continue }
    $outLines += ('"' + $matchedLeaf + '"')
    if ($blockLines.Count -gt 1) {
        $outLines += $blockLines[1..($blockLines.Count - 1)]
    }
    $outLines += ''
}
if ($outLines.Count -le 4) {
    throw "SVG loader block not found in MSYS2 loaders.cache: $srcCache"
}
Set-Content -LiteralPath $cacheFile -Value $outLines -Encoding utf8
Write-Host "Wrote portable loaders.cache in bundle root"

New-Item -ItemType Directory -Path (Join-Path $OutDir "portable") -Force | Out-Null

# App icons are also embedded via icons.gresource (src/ui/icon.rs); place the
# hicolor theme subtree at the proper location rather than dumping raw
# icon.ico / icons.gresource files into share/icons root.
$hicolorSrc = Join-Path $Root "resources\icons\hicolor"
if (Test-Path -LiteralPath $hicolorSrc -PathType Container) {
    Copy-Item -LiteralPath $hicolorSrc -Destination (Join-Path $OutDir "share\icons\hicolor") -Recurse -Force
}
# Runtime environment (GTK prefixes, schema dir, pixbuf loaders, Cairo renderer)
# is configured inside lx-music.exe by src/runtime_env.rs. Do not ship a
# wrapper .cmd: a batch launcher next to an unsigned exe looks like a loader to
# security software and is unnecessary.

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
$tuiBuilt = Join-Path $TargetRoot "x86_64-pc-windows-gnu\release\lx-music-tui.exe"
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
