param(
    [string]$Version = "0.2.2",
    [switch]$Launch
)
$ErrorActionPreference = "Stop"
$root = (Resolve-Path "$PSScriptRoot\..").Path
$env:PHIRA_LIVE_VERSION = $Version
Set-Location $root

cargo build --release -p phira-live-client
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$releaseDir = "$root\release"
New-Item -ItemType Directory -Force -Path $releaseDir | Out-Null
$out = "$releaseDir\PLC-$Version.exe"
Copy-Item -Force "$root\target\release\phira-live-client.exe" $out
Write-Output "CLIENT_BUILD_OK: $out"
if ($Launch) {
    Start-Process -FilePath $out
}
