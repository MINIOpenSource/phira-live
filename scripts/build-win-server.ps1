param(
    [string]$Version = "0.2.1",
    [switch]$Launch
)
$ErrorActionPreference = "Stop"
$root = (Resolve-Path "$PSScriptRoot\..").Path
$env:PHIRA_LIVE_VERSION = $Version
Set-Location $root

cargo build --release -p phira-live-server
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$releaseDir = "$root\release"
New-Item -ItemType Directory -Force -Path $releaseDir | Out-Null
$out = "$releaseDir\PLS-$Version.exe"
Copy-Item -Force "$root\target\release\phira-live-server.exe" $out
Write-Output "SERVER_BUILD_OK: $out"
if ($Launch) {
    Start-Process -FilePath $out
}
