<#
.SYNOPSIS
    Builds release lanretro.exe and assembles a self-contained portable folder
    (exe + all packed Libretro cores + empty roms/system/cheats/saves dirs)
    ready to copy/share on LAN.
#>
param(
    [string]$OutDir = (Join-Path $PSScriptRoot "..\dist\lanretro-win64"),
    [switch]$FetchCoresFirst,
    [switch]$IncludeHeavyMame
)

$ErrorActionPreference = "Stop"
$ProjectRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
if ($userPath) { $env:PATH = "$userPath;$env:PATH" }

if ($FetchCoresFirst) {
    $fetchScript = Join-Path $PSScriptRoot "fetch_cores.ps1"
    if ($IncludeHeavyMame) {
        & $fetchScript
    } else {
        & $fetchScript -SkipHeavyMame
    }
}

Write-Host "=== Building Release Binary ===" -ForegroundColor Cyan
Push-Location $ProjectRoot
try {
    cargo +stable-x86_64-pc-windows-gnullvm build --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed" }
} finally {
    Pop-Location
}

Write-Host "`n=== Assembling Portable Package -> $OutDir ===" -ForegroundColor Cyan
New-Item -ItemType Directory -Force -Path "$OutDir\runtime\cores","$OutDir\runtime\system","$OutDir\runtime\roms\arcade","$OutDir\runtime\roms\nes","$OutDir\runtime\roms\snes","$OutDir\runtime\roms\gba","$OutDir\runtime\roms\gb","$OutDir\runtime\roms\md","$OutDir\runtime\roms\pce","$OutDir\runtime\roms\psx","$OutDir\runtime\cheats","$OutDir\runtime\saves" | Out-Null

$running = Get-Process -Name "lanretro" -ErrorAction SilentlyContinue
if ($running) {
    Write-Host "Stopping running lanretro.exe before updating..." -ForegroundColor Yellow
    $running | Stop-Process -Force
    Start-Sleep -Milliseconds 400
}

Copy-Item (Join-Path $ProjectRoot "target\release\lanretro.exe") -Destination (Join-Path $OutDir "lanretro.exe") -Force
Copy-Item (Join-Path $ProjectRoot "runtime\cores\*.dll") -Destination (Join-Path $OutDir "runtime\cores") -Force -ErrorAction SilentlyContinue
Copy-Item (Join-Path $ProjectRoot "README.md") -Destination (Join-Path $OutDir "README.md") -Force -ErrorAction SilentlyContinue
Copy-Item (Join-Path $ProjectRoot "scripts\allow_firewall.bat") -Destination (Join-Path $OutDir "allow_firewall.bat") -Force -ErrorAction SilentlyContinue

$coreCount = (Get-ChildItem (Join-Path $OutDir "runtime\cores\*.dll") -ErrorAction SilentlyContinue).Count
Write-Host "`n=== Done! ===" -ForegroundColor Green
Write-Host "Portable folder: $OutDir"
Write-Host "Packed cores   : $coreCount"
Write-Host "Direct share   : Copy the entire folder to friends on LAN; host puts ROMs in runtime\roms\ and clients auto-pull on join."
