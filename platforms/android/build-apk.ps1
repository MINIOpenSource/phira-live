param(
    [string]$Version = "0.2.2",
    [string]$SdkRoot = "D:\android-sdk",
    [string]$BuildTools = "35.0.0",
    [string]$Platform = "android-35"
)

$ErrorActionPreference = "Stop"
$repoRoot = (Resolve-Path "$PSScriptRoot\..\..").Path
$projDir = $PSScriptRoot
$outDir = "$projDir\build"
$bt = "$SdkRoot\build-tools\$BuildTools"
$androidJar = "$SdkRoot\platforms\$Platform\android.jar"

$deveco = if (Test-Path "D:\Huawei\DevEcoStudio") { "D:\Huawei\DevEcoStudio" } else { "D:\Huawei\DevEco Studio" }
$jbrBin = "$deveco\jbr\bin"
$javac = if (Get-Command javac -ErrorAction SilentlyContinue) { (Get-Command javac).Source } else { "$jbrBin\javac.exe" }
$keytool = if (Get-Command keytool -ErrorAction SilentlyContinue) { (Get-Command keytool).Source } else { "$jbrBin\keytool.exe" }
$javaHome = Split-Path (Split-Path $javac)
$env:JAVA_HOME = $javaHome
$env:PATH = "$javaHome\bin;$env:PATH"

$soSrc = "$repoRoot\target\aarch64-linux-android\release\libphira.so"
if (-not (Test-Path $soSrc)) {
    throw "Missing $soSrc — compile libphira.so for aarch64-linux-android first!"
}

if (Test-Path $outDir) { Remove-Item -Recurse -Force $outDir }
New-Item -ItemType Directory -Force -Path "$outDir\res_flat", "$outDir\classes", "$outDir\dex", "$outDir\stage\lib\arm64-v8a" | Out-Null

# 1. Compile resources with aapt2
& "$bt\aapt2.exe" compile --dir "$projDir\res" -o "$outDir\res_flat\res.zip"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

# 2. Link resources + AndroidManifest.xml into base unsigned APK (assets added in step 5 with POSIX '/' paths)
& "$bt\aapt2.exe" link `
    -I $androidJar `
    --manifest "$projDir\AndroidManifest.xml" `
    -R "$outDir\res_flat\res.zip" `
    --java "$outDir\gen" `
    -o "$outDir\base.apk"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

# 3. Compile Java sources -> .class (target Java 11 bytecode for Android D8)
$javaFiles = @(
    "$projDir\src\moe\mivik\inputbox\InputBox.java",
    "$projDir\src\quad_native\QuadNative.java",
    "$projDir\src\org\minisvc\phiralive\MainActivity.java"
)
& $javac --release 11 -classpath $androidJar -d "$outDir\classes" @javaFiles
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

# 4. Convert .class + libs/*.jar -> classes.dex with D8
$classFiles = Get-ChildItem -Recurse -Filter "*.class" "$outDir\classes" | ForEach-Object { $_.FullName }
$extraJars = Get-ChildItem -Filter "*.jar" "$projDir\libs" -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName }
& "$bt\d8.bat" --lib $androidJar --min-api 26 --output "$outDir\dex" @classFiles @extraJars
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

# 5. Add classes.dex, libc++_shared.so, and lib/arm64-v8a/libphira.so into APK zip
$cxxSrc = "$SdkRoot\ndk\android-ndk-r27c\toolchains\llvm\prebuilt\windows-x86_64\sysroot\usr\lib\aarch64-linux-android\libc++_shared.so"
if (-not (Test-Path $cxxSrc)) {
    throw "Missing $cxxSrc!"
}
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
Copy-Item -Force "$outDir\base.apk" "$outDir\unaligned.apk"
$zip = [System.IO.Compression.ZipFile]::Open("$outDir\unaligned.apk", [System.IO.Compression.ZipArchiveMode]::Update)
try {
    [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, "$outDir\dex\classes.dex", "classes.dex", [System.IO.Compression.CompressionLevel]::Optimal) | Out-Null
    [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $cxxSrc, "lib/arm64-v8a/libc++_shared.so", [System.IO.Compression.CompressionLevel]::NoCompression) | Out-Null
    [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $soSrc, "lib/arm64-v8a/libphira.so", [System.IO.Compression.CompressionLevel]::NoCompression) | Out-Null
    $assetsRoot = (Resolve-Path "$repoRoot\assets").Path.TrimEnd('\')
    Get-ChildItem -Path $assetsRoot -Recurse -File | ForEach-Object {
        $rel = $_.FullName.Substring($assetsRoot.Length + 1).Replace('\', '/')
        $lvl = if ($_.Extension -in @('.ogg', '.png', '.jpg', '.jpeg', '.webp', '.ttf', '.otf')) {
            [System.IO.Compression.CompressionLevel]::NoCompression
        } else {
            [System.IO.Compression.CompressionLevel]::Optimal
        }
        [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $_.FullName, "assets/$rel", $lvl) | Out-Null
    }
} finally {
    $zip.Dispose()
}

# 6. Zipalign (4-byte / 16KB page-aligned for modern Android)
& "$bt\zipalign.exe" -f -p 4 "$outDir\unaligned.apk" "$outDir\aligned.apk"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

# 7. Sign APK with persistent debug keystore
$ks = "$projDir\phira-live-debug.jks"
if (-not (Test-Path $ks)) {
    & $keytool -genkeypair -v -keystore $ks -storepass phiralive -keypass phiralive -alias phiralive -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=Phira Live, OU=MINIOpenSource, O=PhiraLive, L=CN, S=CN, C=CN"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

$releaseDir = "$repoRoot\release"
New-Item -ItemType Directory -Force -Path $releaseDir | Out-Null
$finalApk = "$releaseDir\PLC-$Version.apk"
& "$bt\apksigner.bat" sign --ks $ks --ks-pass pass:phiralive --key-pass pass:phiralive --out $finalApk "$outDir\aligned.apk"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Output "APK_BUILD_OK: $finalApk"
