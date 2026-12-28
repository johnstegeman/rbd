param(
    [string]$Dir = '',
    [switch]$Help
)

# rbd installer for Windows (PowerShell 5.1+).
#
# The repository owner/name placeholder; the owner value comes from bead rbd-kt5.
$ErrorActionPreference = 'Stop'

$RbdRepo = "OWNER/REPO"
$RbdVersion = if ($env:RBD_VERSION) { $env:RBD_VERSION } else { '0.1.0' }
$RbdReleaseBase = if ($env:RBD_RELEASE_BASE) { $env:RBD_RELEASE_BASE } else { "https://github.com/$RbdRepo/releases/download" }

function Show-Usage {
    Write-Output 'Install rbd.'
    Write-Output ''
    Write-Output 'Usage: install.ps1 [-Dir <path>] [-Help]'
    Write-Output ''
    Write-Output 'Options:'
    Write-Output '  -Dir <path>  install into <path> (default: %LOCALAPPDATA%\rbd\bin)'
    Write-Output '  -Help        show this help and exit'
    Write-Output ''
    Write-Output 'Environment:'
    Write-Output "  RBD_VERSION       version to install (default: $RbdVersion)"
    Write-Output "  RBD_RELEASE_BASE  release download base (default: https://github.com/$RbdRepo/releases/download)"
}

if ($Help) {
    Show-Usage
    exit 0
}

if (-not $Dir) {
    $localAppData = $env:LOCALAPPDATA
    if (-not $localAppData) {
        Write-Error 'LOCALAPPDATA is not set; pass -Dir <path>'
    }
    $Dir = Join-Path (Join-Path $localAppData 'rbd') 'bin'
}

# OSArchitecture needs .NET 4.7.1; on a host where that type is unavailable fall back
# to PROCESSOR_ARCHITECTURE. Every refusal is a Write-Error, which terminates the
# script under $ErrorActionPreference = 'Stop' with a non-zero exit code, so none of
# them needs an `exit 1` after it.
$arch = $null
try {
    $arch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
} catch {
    $arch = $null
}
if (-not $arch) {
    $arch = if ($env:PROCESSOR_ARCHITECTURE -eq 'AMD64') { 'X64' } else { $env:PROCESSOR_ARCHITECTURE }
}
if ($arch -ne 'X64') {
    $archLabel = if ($arch) { $arch } else { 'unknown' }
    Write-Error "unsupported architecture: $archLabel for rbd v$RbdVersion"
}
$target = 'x86_64-pc-windows-msvc'
$archive = "rbd-$RbdVersion-$target.zip"

$localBase = $null
if ($RbdReleaseBase -match '^file://') {
    $localBase = $RbdReleaseBase.Substring(7)
    if ($localBase -match '^/[A-Za-z]:/') {
        $localBase = $localBase.Substring(1)
    }
} elseif (Test-Path -LiteralPath $RbdReleaseBase -PathType Container) {
    $localBase = $RbdReleaseBase
}

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("rbd-install-" + [System.Guid]::NewGuid().ToString('N'))
[System.IO.Directory]::CreateDirectory($tmp) | Out-Null
try {
    $archivePath = Join-Path $tmp $archive
    $sumsPath = Join-Path $tmp 'SHA256SUMS'
    $releaseDir = "v$RbdVersion"
    if ($localBase) {
        $localReleaseDir = Join-Path $localBase $releaseDir
        Copy-Item -LiteralPath (Join-Path $localReleaseDir $archive) -Destination $archivePath
        Copy-Item -LiteralPath (Join-Path $localReleaseDir 'SHA256SUMS') -Destination $sumsPath
    } else {
        $baseUrl = $RbdReleaseBase.TrimEnd('/')
        Invoke-WebRequest -UseBasicParsing -Uri "$baseUrl/$releaseDir/$archive" -OutFile $archivePath
        Invoke-WebRequest -UseBasicParsing -Uri "$baseUrl/$releaseDir/SHA256SUMS" -OutFile $sumsPath
    }

    $expected = $null
    foreach ($line in @(Get-Content -LiteralPath $sumsPath)) {
        $parts = $line -split '\s+', 2
        if ($parts.Count -eq 2 -and $parts[1].Trim() -eq $archive) {
            $expected = $parts[0].Trim().ToLowerInvariant()
        }
    }
    if (-not $expected) {
        Write-Error "no checksum for $archive in SHA256SUMS"
    }
    $actual = (Get-FileHash -LiteralPath $archivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {
        Write-Error "checksum mismatch for $archive"
    }

    Expand-Archive -LiteralPath $archivePath -DestinationPath $tmp -Force
    $source = Join-Path (Join-Path $tmp "rbd-$RbdVersion-$target") 'rbd.exe'
    if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
        Write-Error "archive did not contain rbd-$RbdVersion-$target/rbd.exe"
    }
    [System.IO.Directory]::CreateDirectory($Dir) | Out-Null
    $destFile = Join-Path $Dir 'rbd.exe'
    Copy-Item -LiteralPath $source -Destination $destFile -Force
    Write-Output "installed rbd $RbdVersion to $destFile"

    $onPath = $false
    $separators = [char[]]@('\', '/')
    foreach ($entry in ($env:PATH -split [System.IO.Path]::PathSeparator)) {
        if ($entry -and ($entry.TrimEnd($separators) -ieq $Dir.TrimEnd($separators))) {
            $onPath = $true
        }
    }
    if (-not $onPath) {
        Write-Output "note: $Dir is not on your PATH"
        Write-Output "  for this session: `$env:PATH = `"$Dir;`$env:PATH`""
        Write-Output "  permanently: setx PATH `"$Dir;%PATH%`""
    }
} finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
