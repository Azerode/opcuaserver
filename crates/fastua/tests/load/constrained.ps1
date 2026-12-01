# Soak scenarios on one Windows machine, with the server's resources limited
# or contended (docs/load-testing.md). Each scenario starts a fresh fastua,
# runs `soak run` against it for -Duration and appends a row to
# <Out>\report.md. Same scenarios as constrained.sh; the limits use a job
# object (`soak limit`): CPU rate hard cap, and a limit on the committed
# memory of the process (not its working set).
#
# usage: constrained.ps1 -Fastua <fastua.exe> -Soak <soak.exe> -Out <dir> [-Scenarios a,b] [-Duration 2m]
#        [-Warmup 20s] [-MemoryMb 32] [-SoakArgs @('--readers', '2')]
# Exit status 1 if a scenario fails its checks.
param(
    [Parameter(Mandatory)] [string] $Fastua,
    [Parameter(Mandatory)] [string] $Soak,
    [Parameter(Mandatory)] [string] $Out,
    [string[]] $Scenarios = @('reference', 'cpu-1', 'cpu-quarter', 'cpu-1-busypoll', 'memory', 'noisy', 'noisy-busypoll'),
    [string] $Duration = '2m',
    [string] $Warmup = '20s',
    [int] $MemoryMb = 32,
    [string[]] $SoakArgs = @()
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$report = Join-Path $Out 'report.md'
$config = Join-Path $PSScriptRoot '..\compare\config'
$work = Join-Path ([IO.Path]::GetTempPath()) ("fastua-load-" + [guid]::NewGuid())
$cores = [Environment]::ProcessorCount
# Below the ephemeral port range (49152+): the soak clients' own
# connections cannot hold the next server's port.
$port = 24700
$failed = $false

function Wait-Port([int] $p) {
    foreach ($i in 1..200) {
        try { $c = [Net.Sockets.TcpClient]::new('127.0.0.1', $p); $c.Close(); return $true } catch { Start-Sleep -Milliseconds 50 }
    }
    return $false
}

foreach ($s in $Scenarios) {
    $busy = '0'; $limit = @(); $hogs = 0
    switch ($s) {
        'reference' { $label = 'reference (no limit)' }
        'cpu-1' { $label = '1 core'; $limit = @('--cpus', '1') }
        'cpu-quarter' { $label = '0.25 core'; $limit = @('--cpus', '0.25') }
        'cpu-1-busypoll' { $label = '1 core, --busy-poll 50'; $limit = @('--cpus', '1'); $busy = '50' }
        'memory' { $label = "$MemoryMb MB of committed memory"; $limit = @('--memory-mb', "$MemoryMb") }
        'noisy' { $label = "$cores CPU-burning threads"; $hogs = $cores }
        'noisy-busypoll' { $label = "$cores CPU-burning threads, --busy-poll 50"; $hogs = $cores; $busy = '50' }
        default { throw "unknown scenario $s" }
    }
    $port++
    Write-Host "=== ${s}: $label"
    $fastuaArgs = @('--config', $config, '--pki', (Join-Path $work 'pki'), '--listen', "127.0.0.1:$port",
        '--endpoint', "opc.tcp://127.0.0.1:$port", '--trust-all-clients', '--anonymous', 'write',
        '--endpoints', 'none,basic256sha256-encrypt,ecc-nistp256-aesgcm-encrypt', '--busy-poll', $busy)
    $server = Start-Process -FilePath $Fastua -ArgumentList $fastuaArgs -NoNewWindow -PassThru `
        -RedirectStandardError (Join-Path $Out "$s-server.log") -RedirectStandardOutput (Join-Path $Out "$s-server.out")
    $hog = $null
    try {
        if (-not (Wait-Port $port)) {
            Get-Content (Join-Path $Out "$s-server.log")
            "| $label | | | | | | | | | | | FAIL: the server did not start |" | Add-Content $report
            $failed = $true
            continue
        }
        # A job object limits the committed memory of the process as it is,
        # so it can be applied after start.
        if ($limit.Count -gt 0) {
            & $Soak limit $server.Id @limit
            if ($LASTEXITCODE -ne 0) { throw "soak limit failed ($LASTEXITCODE)" }
        }
        if ($hogs -gt 0) {
            $hog = Start-Process -FilePath $Soak -ArgumentList @('hog', "$hogs") -NoNewWindow -PassThru `
                -RedirectStandardOutput (Join-Path $Out "$s-hog.out")
        }
        & $Soak run "127.0.0.1:$port" --duration $Duration --warmup $Warmup --interval 5s --server-pid $server.Id `
            --out (Join-Path $Out "$s.csv") --label $label --report $report --check @SoakArgs |
            Tee-Object -FilePath (Join-Path $Out "$s.txt")
        if ($LASTEXITCODE -ne 0) { $failed = $true }
    } finally {
        foreach ($p in @($hog, $server)) { if ($p -and -not $p.HasExited) { Stop-Process -Id $p.Id -Force } }
    }
}
Write-Host ''
Get-Content $report
Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
if ($failed) { exit 1 }
