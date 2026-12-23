param(
    [switch]$SkipBinarySmoke,
    [switch]$StartLiveProxy,
    [string]$Listen = "127.0.0.1:29583",
    [string]$Target = "127.0.0.1:29483",
    [int]$LatencyMs = 40,
    [int]$JitterMs = 30,
    [int]$LossPct = 15,
    [int]$StallMs = 240,
    [int]$BandwidthKbps = 512,
    [int]$ChunkBytes = 256,
    [int]$DropEveryMs = 0,
    [int]$BlackoutMs = 2000,
    [int]$DurationSec = 0
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $RepoRoot

if ($StartLiveProxy) {
    cargo run -p prpr --example net_chaos_proxy -- `
        --listen $Listen `
        --target $Target `
        --latency-ms $LatencyMs `
        --jitter-ms $JitterMs `
        --loss-pct $LossPct `
        --stall-ms $StallMs `
        --bandwidth-kbps $BandwidthKbps `
        --chunk-bytes $ChunkBytes `
        --drop-every-ms $DropEveryMs `
        --blackout-ms $BlackoutMs `
        --duration-sec $DurationSec
    exit $LASTEXITCODE
}

$SandboxDir = Join-Path $env:TEMP ("phira-live-qa-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $SandboxDir | Out-Null
$PrevDataDir = $env:PHIRA_LIVE_DATA_DIR
$env:PHIRA_LIVE_DATA_DIR = $SandboxDir

try {
    Write-Host "==> [1/3] Compiling Network Chaos Proxy utility..." -ForegroundColor Cyan
    cargo build -p prpr --example net_chaos_proxy
    if ($LASTEXITCODE -ne 0) { throw "Failed to build net_chaos_proxy" }

    Write-Host "==> [2/3] Running Automated Weak-Network & Disconnect Stability Suite..." -ForegroundColor Cyan
    cargo test -p prpr --features "server client" --test network_stability -- --nocapture
    if ($LASTEXITCODE -ne 0) { throw "network_stability suite failed" }

    if (-not $SkipBinarySmoke) {
        Write-Host "==> [3/3] Running Windows Single-File Binary Smoke Check..." -ForegroundColor Cyan
        $ReleaseDir = Join-Path $RepoRoot "release"
        $PlsExe = Get-ChildItem -Path $ReleaseDir -Filter "PLS-*.exe" -ErrorAction SilentlyContinue |
            Sort-Object LastWriteTime -Descending | Select-Object -First 1
        $PlcExe = Get-ChildItem -Path $ReleaseDir -Filter "PLC-*.exe" -ErrorAction SilentlyContinue |
            Sort-Object LastWriteTime -Descending | Select-Object -First 1

        foreach ($Bin in @($PlsExe, $PlcExe)) {
            if ($null -eq $Bin) { continue }
            Write-Host "    Verifying startup health: $($Bin.Name)" -ForegroundColor Gray
            $Proc = Start-Process -FilePath $Bin.FullName -WorkingDirectory $SandboxDir -PassThru
            Start-Sleep -Milliseconds 2500
            if ($Proc.HasExited) {
                throw "$($Bin.Name) exited prematurely with code $($Proc.ExitCode)"
            }
            Stop-Process -Id $Proc.Id -Force -ErrorAction SilentlyContinue
            $Proc.WaitForExit(3000) | Out-Null
            Write-Host "    PASS: $($Bin.Name) stayed healthy with 0 startup crashes" -ForegroundColor Green
        }
    }

    Write-Host "==> All Phira Live stability & weak-network checks PASSED." -ForegroundColor Green
} finally {
    $env:PHIRA_LIVE_DATA_DIR = $PrevDataDir
    Remove-Item -Recurse -Force $SandboxDir -ErrorAction SilentlyContinue
}
