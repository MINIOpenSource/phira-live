param(
    [string]$Version = "0.2.2",
    [string]$SdkRoot = "D:\android-sdk",
    [switch]$Install
)
$ErrorActionPreference = "Stop"
$root = (Resolve-Path "$PSScriptRoot\..").Path
$env:PHIRA_LIVE_VERSION = $Version

$ndk = "$SdkRoot\ndk\android-ndk-r27c"
$ndkBin = "$ndk\toolchains\llvm\prebuilt\windows-x86_64\bin"
$env:ANDROID_NDK = $ndk
$env:ANDROID_NDK_HOME = $ndk
$env:CC_aarch64_linux_android = "$ndkBin\aarch64-linux-android26-clang.cmd"
$env:CXX_aarch64_linux_android = "$ndkBin\aarch64-linux-android26-clang++.cmd"
$env:AR_aarch64_linux_android = "$ndkBin\llvm-ar.exe"
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = "$ndkBin\aarch64-linux-android26-clang.cmd"

Set-Location $root
cargo build --release --target aarch64-linux-android -p phira --lib
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

powershell -ExecutionPolicy Bypass -File "$root\platforms\android\build-apk.ps1" -Version $Version -SdkRoot $SdkRoot
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

if ($Install) {
    $adb = "$SdkRoot\platform-tools\adb.exe"
    & $adb install -r "$root\release\PLC-$Version.apk"
}
