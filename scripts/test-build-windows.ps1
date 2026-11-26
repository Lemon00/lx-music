#Requires -Version 7
# Exercise packaging validation without compiling or touching the user's dist.
$ErrorActionPreference = 'Stop'
$source = Join-Path $PSScriptRoot 'build-windows.ps1'
$tokens = $null
$parseErrors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($source, [ref]$tokens, [ref]$parseErrors)
if ($parseErrors.Count) { throw ($parseErrors | Out-String) }
$functions = @('Assert-NoReparsePath', 'Get-PeDllImports', 'Copy-DllIfPresent', 'Expand-PeDependencyQueue')
foreach ($name in $functions) {
    $definition = $ast.Find({ param($node)
        $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq $name
    }.GetNewClosure(), $true)
    if (-not $definition) { throw "Function not found: $name" }
    . ([scriptblock]::Create($definition.Extent.Text))
}
$Root = Join-Path ([System.IO.Path]::GetTempPath()) ('lx-package-test-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $Root | Out-Null
function Expect-Failure([scriptblock]$Action) {
    $failed = $false
    try { & $Action } catch { $failed = $true }
    if (-not $failed) { throw 'Expected validation failure' }
}
try {
    $search = New-Item -ItemType Directory -Path (Join-Path $Root 'bin')
    $dest = New-Item -ItemType Directory -Path (Join-Path $Root 'out')
    $copied = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $queue = [System.Collections.Generic.Queue[string]]::new()
    Assert-NoReparsePath $dest.FullName
    Expect-Failure { Assert-NoReparsePath ([System.IO.Path]::GetTempPath()) }
    Expect-Failure { Copy-DllIfPresent 'lx-deliberately-missing.dll' $search.FullName $dest.FullName $copied $queue }
    Copy-DllIfPresent 'kernel32.dll' $search.FullName $dest.FullName $copied $queue
    Copy-DllIfPresent 'api-ms-win-core-file-l1-1-0.dll' $search.FullName $dest.FullName $copied $queue
    if ($queue.Count -ne 0) { throw 'System DLLs should not be packaged' }
    [System.IO.File]::WriteAllText((Join-Path $search 'fixture.dll'), 'fixture')
    Copy-DllIfPresent 'fixture.dll' $search.FullName $dest.FullName $copied $queue
    Copy-DllIfPresent 'fixture.dll' $search.FullName $dest.FullName $copied $queue
    if ($queue.Count -ne 1 -or -not (Test-Path -LiteralPath (Join-Path $dest 'fixture.dll'))) { throw 'Dependency copy/dedup failed' }
    Expect-Failure { Get-PeDllImports (Join-Path $dest 'fixture.dll') (Join-Path $Root 'no-objdump.exe') }
    Write-Host 'Windows packaging fixtures: 7 checks passed (no full package build)'
} finally {
    $resolved = [System.IO.Path]::GetFullPath($Root)
    $tempRoot = [System.IO.Path]::GetFullPath([System.IO.Path]::GetTempPath()).TrimEnd([System.IO.Path]::DirectorySeparatorChar)
    if (-not $resolved.StartsWith($tempRoot + [System.IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase) -or
        (Split-Path -Leaf $resolved) -notlike 'lx-package-test-*') { throw 'Unsafe fixture cleanup path' }
    Remove-Item -LiteralPath $resolved -Recurse -Force
}
