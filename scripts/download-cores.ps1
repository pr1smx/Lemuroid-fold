# Download arm64-v8a Libretro cores (1.17.0) and offline PPSSPP assets before building freeBundle APK
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$baseDir = Join-Path $repoRoot "lemuroid-cores\bundled-cores"
$jniDir = Join-Path $baseDir "src\main\jniLibs\arm64-v8a"
$assetsDir = Join-Path $repoRoot "lemuroid-app\src\main\assets"

New-Item -ItemType Directory -Force -Path $jniDir | Out-Null
New-Item -ItemType Directory -Force -Path $assetsDir | Out-Null

Write-Host "Downloading bundled-cores Gradle files..."
curl.exe -sL "https://raw.githubusercontent.com/Swordfish90/LemuroidCores/1.17.0/bundled-cores/build.gradle.kts" -o "$baseDir\build.gradle.kts"
curl.exe -sL "https://raw.githubusercontent.com/Swordfish90/LemuroidCores/1.17.0/bundled-cores/src/main/AndroidManifest.xml" -o "$baseDir\src\main\AndroidManifest.xml"

Write-Host "Downloading PPSSPP offline assets..."
curl.exe -sL --retry 3 "https://github.com/Swordfish90/LemuroidCores/raw/1.15/assets/ppsspp.zip" -o "$assetsDir\ppsspp.zip"

$cores = @(
    "fbneo",
    "mame2003_plus",
    "pcsx_rearmed",
    "ppsspp",
    "genesis_plus_gx",
    "fceumm",
    "snes9x",
    "gambatte",
    "mgba",
    "melonds",
    "mupen64plus_next_gles3",
    "citra",
    "mednafen_pce_fast",
    "mednafen_ngp",
    "mednafen_wswan"
)

foreach ($c in $cores) {
    $so = "lib${c}_libretro_android.so"
    $url = "https://raw.githubusercontent.com/Swordfish90/LemuroidCores/1.17.0/lemuroid_core_${c}/src/main/jniLibs/arm64-v8a/${so}"
    $dest = Join-Path $jniDir $so
    Write-Host "Downloading $so ..."
    curl.exe -sL --retry 3 $url -o $dest
}

Write-Host "Done! Run .\gradlew.bat :lemuroid-app:assembleFreeBundleDebug to build the offline APK."
