param(
    [switch]$SkipCargo
)

$ErrorActionPreference = "Stop"

$Root = "C:\code\lanretro"
$AndroidDir = "$Root\android"
$AppDir = "$AndroidDir\app"
$NativeDir = "$AndroidDir\native"
$BuildDir = "$AndroidDir\build"
$CoresDir = "$Root\runtime\cores_android_arm64"
$DistDir = "$Root\dist"
$OutApk = "$DistDir\lanretro-android-arm64.apk"

$SdkRoot = "C:\Users\up\AppData\Local\Android\Sdk"
$BuildTools = "$SdkRoot\build-tools\35.0.0"
$AndroidJar = "$SdkRoot\platforms\android-35\android.jar"
$NdkBin = "$SdkRoot\ndk\27.0.12077973\toolchains\llvm\prebuilt\windows-x86_64\bin"
$JbrBin = "C:\Program Files\Android\Android Studio\jbr\bin"

$Aapt2 = "$BuildTools\aapt2.exe"
$D8 = "$BuildTools\d8.bat"
$ZipAlign = "$BuildTools\zipalign.exe"
$ApkSigner = "$BuildTools\apksigner.bat"
$Javac = "$JbrBin\javac.exe"
$Keytool = "$JbrBin\keytool.exe"

$env:JAVA_HOME = "C:\Program Files\Android\Android Studio\jbr"
$env:PATH = "$JbrBin;$NdkBin;$env:PATH"

if (-not $SkipCargo) {
    Write-Host "[1/6] Building Rust JNI library (aarch64-linux-android)..." -ForegroundColor Cyan
    Push-Location $NativeDir
    try {
        $env:CC_aarch64_linux_android = "$NdkBin\aarch64-linux-android24-clang.cmd"
        $env:AR_aarch64_linux_android = "$NdkBin\llvm-ar.exe"
        cargo build --release --target aarch64-linux-android
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
    } finally {
        Pop-Location
    }
}

$MainSo = "$NativeDir\target\aarch64-linux-android\release\liblanretro_android.so"
if (-not (Test-Path $MainSo)) {
    throw "Missing native library: $MainSo"
}

if (Test-Path $BuildDir) { Remove-Item $BuildDir -Recurse -Force }
New-Item -ItemType Directory -Force "$BuildDir\gen", "$BuildDir\classes", "$BuildDir\dex", $DistDir | Out-Null

Write-Host "[2/6] Compiling Android resources (aapt2)..." -ForegroundColor Cyan
& $Aapt2 compile --dir "$AppDir\res" -o "$BuildDir\res.zip"
if ($LASTEXITCODE -ne 0) { throw "aapt2 compile failed" }

& $Aapt2 link `
    -I $AndroidJar `
    --manifest "$AppDir\AndroidManifest.xml" `
    --java "$BuildDir\gen" `
    --min-sdk-version 24 `
    --target-sdk-version 35 `
    -o "$BuildDir\unsigned-raw.apk" `
    "$BuildDir\res.zip"
if ($LASTEXITCODE -ne 0) { throw "aapt2 link failed" }

Write-Host "[3/6] Compiling Java sources (javac)..." -ForegroundColor Cyan
$JavaFiles = @()
$JavaFiles += Get-ChildItem -Path "$BuildDir\gen" -Filter "*.java" -Recurse | ForEach-Object { $_.FullName }
$JavaFiles += Get-ChildItem -Path "$AppDir\src" -Filter "*.java" -Recurse | ForEach-Object { $_.FullName }

& $Javac -encoding UTF-8 --release 11 -classpath $AndroidJar -d "$BuildDir\classes" @JavaFiles
if ($LASTEXITCODE -ne 0) { throw "javac failed" }

Write-Host "[4/6] Dexing bytecode (d8)..." -ForegroundColor Cyan
$ClassFiles = Get-ChildItem -Path "$BuildDir\classes" -Filter "*.class" -Recurse | ForEach-Object { $_.FullName }
& $D8 --release --min-api 24 --lib $AndroidJar --output "$BuildDir\dex" @ClassFiles
if ($LASTEXITCODE -ne 0) { throw "d8 failed" }

Write-Host "[5/6] Packing classes.dex + liblanretro_android.so + 18 arm64 Libretro cores..." -ForegroundColor Cyan
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$ApkPath = "$BuildDir\unsigned-raw.apk"
$Zip = [System.IO.Compression.ZipFile]::Open($ApkPath, [System.IO.Compression.ZipArchiveMode]::Update)
try {
    function Add-Entry($zipObj, [string]$filePath, [string]$entryName, $level) {
        $existing = $zipObj.GetEntry($entryName)
        if ($existing) { $existing.Delete() }
        [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zipObj, $filePath, $entryName, $level) | Out-Null
    }

    Add-Entry $Zip "$BuildDir\dex\classes.dex" "classes.dex" ([System.IO.Compression.CompressionLevel]::Optimal)
    Add-Entry $Zip $MainSo "lib/arm64-v8a/liblanretro_android.so" ([System.IO.Compression.CompressionLevel]::Optimal)

    $CoreSos = Get-ChildItem -Path $CoresDir -Filter "lib*_libretro.so"
    Write-Host "  Bundling $($CoreSos.Count) Android arm64 Libretro cores..." -ForegroundColor Gray
    foreach ($so in $CoreSos) {
        Add-Entry $Zip $so.FullName "lib/arm64-v8a/$($so.Name)" ([System.IO.Compression.CompressionLevel]::Optimal)
    }

    $PpssppAssetsZip = "$Root\runtime\ppsspp_assets.zip"
    if (Test-Path $PpssppAssetsZip) {
        Write-Host "  Bundling PPSSPP system assets (assets/ppsspp_assets.zip)..." -ForegroundColor Gray
        Add-Entry $Zip $PpssppAssetsZip "assets/ppsspp_assets.zip" ([System.IO.Compression.CompressionLevel]::NoCompression)
    }
} finally {
    $Zip.Dispose()
}

Write-Host "[6/6] Zipalign & APK signing..." -ForegroundColor Cyan
& $ZipAlign -f -p 4 "$BuildDir\unsigned-raw.apk" "$BuildDir\aligned.apk"
if ($LASTEXITCODE -ne 0) { throw "zipalign failed" }

$Keystore = "$AndroidDir\debug.keystore"
if (-not (Test-Path $Keystore)) {
    & $Keytool -genkeypair -v -keystore $Keystore -storepass android -alias lanretro `
        -keypass android -keyalg RSA -keysize 2048 -validity 10000 `
        -dname "CN=LanRetro, OU=Arcade, O=LanRetro, L=CN, S=CN, C=CN"
    if ($LASTEXITCODE -ne 0) { throw "keytool failed" }
}

& $ApkSigner sign `
    --ks $Keystore `
    --ks-key-alias lanretro `
    --ks-pass pass:android `
    --key-pass pass:android `
    --v1-signing-enabled true `
    --v2-signing-enabled true `
    --v3-signing-enabled true `
    --out $OutApk `
    "$BuildDir\aligned.apk"
if ($LASTEXITCODE -ne 0) { throw "apksigner sign failed" }

& $ApkSigner verify --print-certs $OutApk
if ($LASTEXITCODE -ne 0) { throw "apksigner verify failed" }

$SizeMb = [Math]::Round((Get-Item $OutApk).Length / 1MB, 2)
Write-Host ""
Write-Host "SUCCESS! Built Android APK: $OutApk ($SizeMb MB)" -ForegroundColor Green
