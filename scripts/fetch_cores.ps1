<#
.SYNOPSIS
    Downloads prebuilt Windows x86_64 Libretro cores from the official Libretro buildbot
    into runtime/cores/ for LanRetro (Arcade + Retro Consoles).
.EXAMPLE
    .\scripts\fetch_cores.ps1
    .\scripts\fetch_cores.ps1 -IncludeHeavyMame
#>
param(
    [string]$TargetDir = (Join-Path $PSScriptRoot "..\runtime\cores"),
    [switch]$Force,
    [switch]$SkipHeavyMame
)

$ErrorActionPreference = "Stop"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$BaseUrl = "https://buildbot.libretro.com/nightly/windows/x86_64/latest"

# Golden set covering all major arcade systems + classic retro consoles
$Cores = @(
    # --- Arcade (街机全系) ---
    "fbneo",             # CPS1/2/3, NeoGeo, PGM(三国战纪/西游), IGS, Cave, Konami, Capcom...
    "fbalpha2012",       # Legacy FBA arcade ROM compatibility
    "mame2003_plus",     # Classic arcade set with fast deterministic netplay/savestates
    "mame2010",          # MAME 0.139 mid-era arcade compatibility
    # --- Classic Consoles (全系经典主机) ---
    "fceumm",            # NES / Famicom (FC)
    "nestopia",          # NES / Famicom (accurate fallback)
    "snes9x",            # SNES / Super Famicom (SFC)
    "mgba",              # GBA / GB / GBC
    "gambatte",          # GB / GBC
    "genesis_plus_gx",   # Mega Drive / Genesis / Master System / Game Gear / Sega CD
    "picodrive",         # Mega Drive / 32X
    "mednafen_pce_fast", # PC Engine / TurboGrafx-16
    "pcsx_rearmed",      # PlayStation 1 (fast software renderer, great for rollback)
    "mednafen_psx",      # PlayStation 1 (accurate software renderer)
    "mednafen_ngp",      # NeoGeo Pocket / Color
    "mednafen_wswan",    # WonderSwan / Color
    "melonds",           # Nintendo DS (software renderer)
    "stella"             # Atari 2600
)

if (-not $SkipHeavyMame) {
    # Full modern MAME (~100MB+ zip), fallback for exotic arcade hardware
    $Cores += "mame"
}

New-Item -ItemType Directory -Force -Path $TargetDir | Out-Null
$TempDir = Join-Path $env:TEMP "lanretro_core_dl"
New-Item -ItemType Directory -Force -Path $TempDir | Out-Null

Write-Host "=== LanRetro Core Fetcher (Windows x86_64) ===" -ForegroundColor Cyan
Write-Host "Target: $TargetDir"
Write-Host "Total cores queued: $($Cores.Count)`n"

$Succeeded = @()
$Failed = @()

foreach ($core in $Cores) {
    $dllName = "${core}_libretro.dll"
    $dllPath = Join-Path $TargetDir $dllName
    if ((Test-Path $dllPath) -and (-not $Force)) {
        Write-Host "[SKIP] $dllName already exists" -ForegroundColor DarkGray
        $Succeeded += $core
        continue
    }

    $zipName = "${dllName}.zip"
    $url = "$BaseUrl/$zipName"
    $zipPath = Join-Path $TempDir $zipName

    Write-Host "[GET ] $core <- $url" -ForegroundColor Yellow
    $ok = $false
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        try {
            Invoke-WebRequest -Uri $url -OutFile $zipPath -UseBasicParsing -TimeoutSec 120
            Expand-Archive -Path $zipPath -DestinationPath $TargetDir -Force
            Remove-Item -Path $zipPath -Force -ErrorAction SilentlyContinue
            if (Test-Path $dllPath) {
                $sizeMB = [math]::Round((Get-Item $dllPath).Length / 1MB, 2)
                Write-Host "[ OK ] $dllName (${sizeMB} MB)" -ForegroundColor Green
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
        Write-Host "[FAIL] $core" -ForegroundColor Red
        $Failed += $core
    }
}

Write-Host "`n=== Summary ===" -ForegroundColor Cyan
Write-Host "Succeeded: $($Succeeded.Count) / $($Cores.Count)" -ForegroundColor Green
if ($Failed.Count -gt 0) {
    Write-Host "Failed: $($Failed -join ', ')" -ForegroundColor Red
    exit 1
}
