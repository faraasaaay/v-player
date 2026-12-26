#Requires -Version 5.1
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# Pinned LGPL baseline x86_64 build from zhongfly/mpv-winbuild (mpv commit af4a2cd749).
# Update Url, Archive, and Sha256 together when bumping libmpv.
$Tag     = '2026-12-25-af4a2cd749'
$Archive = 'mpv-dev-lgpl-x86_64-20261225-git-af4a2cd749.7z'
$Url     = "https://github.com/zhongfly/mpv-winbuild/releases/download/$Tag/$Archive"
$Sha256  = 'f50b754efb9a9dbb86e24c203e4a3bb3aee4fc60968061d75882cf8efdc9db79'

$Root       = Split-Path -Parent $PSScriptRoot
$VendorDir  = Join-Path $Root 'vendor\mpv'
$ArchivePath = Join-Path $VendorDir $Archive
$DllPath    = Join-Path $VendorDir 'libmpv-2.dll'
$StampPath  = Join-Path $VendorDir '.sha256'

New-Item -ItemType Directory -Force -Path $VendorDir | Out-Null

# Fast path when actions/cache restored a verified extraction.
if ((Test-Path $DllPath) -and (Test-Path $StampPath)) {
    $recorded = (Get-Content $StampPath -Raw).Trim().ToLowerInvariant()
    if ($recorded -eq $Sha256) {
        Write-Host "libmpv-2.dll already present and verified ($Sha256)."
        exit 0
    }
    Write-Host "Cached libmpv hash mismatch; re-downloading."
}

if (-not (Test-Path $ArchivePath)) {
    Write-Host "Downloading $Archive..."
    Invoke-WebRequest -Uri $Url -OutFile $ArchivePath -UseBasicParsing
}

$actualHash = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
if ($actualHash -ne $Sha256) {
    Remove-Item -Force -ErrorAction SilentlyContinue $ArchivePath
    throw "SHA-256 mismatch for $Archive. Expected $Sha256, got $actualHash."
}

$sevenZip = Get-Command '7z' -ErrorAction SilentlyContinue
if (-not $sevenZip) {
    $fallback = Join-Path $env:ProgramFiles '7-Zip\7z.exe'
    if (Test-Path $fallback) {
        $sevenZip = $fallback
    } else {
        throw "7z.exe not found. Install 7-Zip to extract $Archive."
    }
} else {
    $sevenZip = $sevenZip.Source
}

Write-Host "Extracting $Archive..."
& $sevenZip x -y "-o$VendorDir" $ArchivePath | Out-Null
if ($LASTEXITCODE -ne 0) {
    throw "7z extraction failed with exit code $LASTEXITCODE."
}

# Upstream archives place libmpv-2.dll either at root or in a nested folder.
if (-not (Test-Path $DllPath)) {
    $found = Get-ChildItem -Path $VendorDir -Recurse -Filter 'libmpv-2.dll' | Select-Object -First 1
    if (-not $found) {
        throw "libmpv-2.dll not found after extracting $Archive."
    }
    Copy-Item -Force $found.FullName $DllPath
}

Set-Content -Path $StampPath -Value $Sha256 -NoNewline
Remove-Item -Force -ErrorAction SilentlyContinue $ArchivePath
Write-Host "Verified libmpv-2.dll ready at $DllPath"
