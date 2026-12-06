<#
.SYNOPSIS
    Downloads prebuilt Android arm64-v8a Libretro cores from the official Libretro buildbot
    and names them lib<core>_libretro.so so Android can bundle them cleanly in jniLibs/arm64-v8a/.
#>
param(
    [string]$TargetDir = (Join-Path $PSScriptRoot "..\runtime\cores_android_arm64"),
    [switch]$Force
)

$ErrorActionPreference = "Stop"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$BaseUrl = "https://buildbot.libretro.com/nightly/android/latest/arm64-v8a"

$Cores = @(
    "fbneo",
    "fbalpha2012",
    "mame2003_plus",
    "mame2010",
    "fceumm",
    "nestopia",
    "snes9x",
    "mgba",
    "gambatte",
    "genesis_plus_gx",
    "picodrive",
    "mednafen_pce_fast",
    "pcsx_rearmed",
    "mednafen_psx",
    "mednafen_ngp",
    "mednafen_wswan",
    "melonds",
    "stella"
)

New-Item -ItemType Directory -Force -Path $TargetDir | Out-Null
$TempDir = Join-Path $env:TEMP "lanretro_android_core_dl"
New-Item -ItemType Directory -Force -Path $TempDir | Out-Null

Write-Host "=== LanRetro Android Core Fetcher (arm64-v8a) ===" -ForegroundColor Cyan
Write-Host "Target: $TargetDir`n"

$Succeeded = @()
$Failed = @()

foreach ($core in $Cores) {
    # Android APK nativeLibraryDir requires `lib*.so` naming for automatic extraction
    $finalSo = Join-Path $TargetDir "lib${core}_libretro.so"
    if ((Test-Path $finalSo) -and (-not $Force)) {
        Write-Host "[SKIP] lib${core}_libretro.so" -ForegroundColor DarkGray
        $Succeeded += $core
        continue
    }

    $remoteSo = "${core}_libretro_android.so"
    $zipName = "${remoteSo}.zip"
    $url = "$BaseUrl/$zipName"
    $zipPath = Join-Path $TempDir $zipName
    $extractDir = Join-Path $TempDir $core

    Write-Host "[GET ] $core <- $url" -ForegroundColor Yellow
    $ok = $false
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        try {
            if (Test-Path $extractDir) { Remove-Item -Recurse -Force $extractDir }
            Invoke-WebRequest -Uri $url -OutFile $zipPath -UseBasicParsing -TimeoutSec 120
            Expand-Archive -Path $zipPath -DestinationPath $extractDir -Force
            $extracted = Get-ChildItem $extractDir -Filter "*.so" | Select-Object -First 1
            if ($extracted) {
                Move-Item -Path $extracted.FullName -Destination $finalSo -Force
                $sizeMB = [math]::Round((Get-Item $finalSo).Length / 1MB, 2)
                Write-Host "[ OK ] lib${core}_libretro.so (${sizeMB} MB)" -ForegroundColor Green
                $Succeeded += $core
                $ok = $true
                break
            }
        } catch {
            Write-Host "       Attempt $attempt failed: $($_.Exception.Message)" -ForegroundColor DarkYellow
            Start-Sleep -Seconds 2
        }
    }

    if (-not $ok) {
        Write-Host "[WARN] $core unavailable on Android arm64-v8a" -ForegroundColor Red
        $Failed += $core
    }
}

Write-Host "`n=== Summary: $($Succeeded.Count) / $($Cores.Count) succeeded ===" -ForegroundColor Cyan
if ($Failed.Count -gt 0) {
    Write-Host "Unavailable: $($Failed -join ', ')" -ForegroundColor Yellow
}
