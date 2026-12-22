param(
    [string]$Version = "0.2.1",
    [string]$HdcTarget = ""
)
$ErrorActionPreference = "Stop"
$root = (Resolve-Path "$PSScriptRoot\..").Path
$env:PHIRA_LIVE_VERSION = $Version

$env:OHOS_NDK_HOME = "D:\Huawei\DevEcoStudio\sdk\default\openharmony"
$env:DEVECO_SDK_HOME = "D:\Huawei\DevEcoStudio\sdk"
$env:JAVA_HOME = "D:\Huawei\DevEcoStudio\jbr"
$env:CMAKE = "$root\.cargo\cmake-wrapper.cmd"
$env:CMAKE_TOOLCHAIN_FILE_aarch64_unknown_linux_ohos = "D:/Huawei/DevEcoStudio/sdk/default/openharmony/native/build/cmake/ohos.toolchain.cmake"
$env:CMAKE_GENERATOR = "Ninja"
$env:CMAKE_MAKE_PROGRAM = "D:/Huawei/DevEcoStudio/sdk/default/openharmony/native/build-tools/cmake/bin/ninja.exe"
$env:PATH = "$env:JAVA_HOME\bin;D:\Huawei\DevEcoStudio\tools\node;D:\Huawei\DevEcoStudio\tools\hvigor\bin;D:\Huawei\DevEcoStudio\sdk\default\openharmony\toolchains;$env:PATH"

Set-Location "$root\apps\client-core"
ohrs build --release --arch arm64
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$ohosLibs = "$root\platforms\ohos\entry\libs\arm64-v8a"
$ohosAssets = "$root\platforms\ohos\entry\src\main\resources\resfile\assets"
New-Item -ItemType Directory -Force -Path $ohosLibs,$ohosAssets | Out-Null
Copy-Item -Force "$root\apps\client-core\dist\arm64-v8a\libphira.so" "$ohosLibs\libphira.so"
robocopy "$root\assets" $ohosAssets /MIR /XF icon.ico *.bak /NFL /NDL /NJH /NJS /NC /NS | Out-Null

Set-Location "$root\platforms\ohos"
hvigorw assembleHap --no-daemon
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$releaseDir = "$root\release"
New-Item -ItemType Directory -Force -Path $releaseDir | Out-Null
$hap = "$releaseDir\PLC-$Version.hap"
Copy-Item -Force "$root\platforms\ohos\entry\build\default\outputs\default\entry-default-unsigned.hap" $hap
Write-Output "OHOS_BUILD_OK: $hap"

if ($HdcTarget) {
    $hdc = "D:\Huawei\DevEcoStudio\sdk\default\openharmony\toolchains\hdc.exe"
    & $hdc tconn $HdcTarget
    & $hdc -t $HdcTarget file send $hap "/storage/media/100/local/files/Docs/Download/PLC-$Version.hap"
}
