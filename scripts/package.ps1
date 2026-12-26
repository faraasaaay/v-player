#Requires -Version 5.1
param(
    [switch]$Installer,
    [switch]$UseExistingDist,
    [string]$Version
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Root    = Split-Path -Parent $PSScriptRoot
$DistDir = Join-Path $Root 'dist'
$RelDir  = Join-Path $Root 'release'
$ExePath = Join-Path $Root 'target\release\v-player.exe'
$DllPath = Join-Path $Root 'vendor\mpv\libmpv-2.dll'

if (-not $UseExistingDist) {
    if (-not (Test-Path $ExePath)) {
        throw "Missing $ExePath. Run 'cargo build --release --locked' first."
    }
    if (-not (Test-Path $DllPath)) {
        throw "Missing $DllPath. Run './scripts/fetch-libmpv.ps1' first."
    }

    if (Test-Path $DistDir) {
        Remove-Item -Recurse -Force $DistDir
    }
    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null

    Copy-Item -Force $ExePath $DistDir
    Copy-Item -Force $DllPath $DistDir
    Copy-Item -Force (Join-Path $Root 'LICENSE-MIT') $DistDir
    Copy-Item -Force (Join-Path $Root 'LICENSE-APACHE') $DistDir
    Copy-Item -Force (Join-Path $Root 'THIRD_PARTY_NOTICES.md') $DistDir
} elseif (-not (Test-Path (Join-Path $DistDir 'v-player.exe'))) {
    throw "Missing dist\v-player.exe for -UseExistingDist."
}

if ($Installer) {
    if (Test-Path $RelDir) {
        Remove-Item -Recurse -Force $RelDir
    }
    New-Item -ItemType Directory -Force -Path $RelDir | Out-Null

    if (-not $Version) {
        $meta = cargo metadata --no-deps --format-version 1 | ConvertFrom-Json
        $Version = ($meta.packages | Where-Object name -eq 'app').version
    }

    # Portable zip
    $zipPath = Join-Path $RelDir "v-player-$Version-windows-x64.zip"
    Compress-Archive -Path (Join-Path $DistDir '*') -DestinationPath $zipPath -Force

    # Velopack installer + delta/full packages + releases.win.json update feed
    $vpk = Get-Command 'vpk' -ErrorAction SilentlyContinue
    if ($vpk) {
        Write-Host "Packing Velopack release v$Version..."
        & $vpk.Source pack `
            --packId 'v-player' `
            --packTitle 'v-player' `
            --packVersion $Version `
            --packDir $DistDir `
            --mainExe 'v-player.exe' `
            --outputDir $RelDir `
            --channel 'win'
        if ($LASTEXITCODE -ne 0) {
            throw "vpk pack failed with exit code $LASTEXITCODE."
        }
    } else {
        Write-Warning "vpk CLI not found; skipping Velopack installer packaging."
    }

    $checksums = Get-ChildItem -Path $RelDir -File | Sort-Object Name | ForEach-Object {
        $hash = (Get-FileHash -Path $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        "$hash  $($_.Name)"
    }
    Set-Content -Path (Join-Path $RelDir 'SHA256SUMS.txt') -Value $checksums -Encoding ASCII
    Write-Host "Release artifacts written to $RelDir"
} else {
    Write-Host "Portable bundle written to $DistDir"
}
