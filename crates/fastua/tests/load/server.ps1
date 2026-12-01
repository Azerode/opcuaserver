# Starts fastua for the network benchmark and the soak test run from another
# machine (docs/load-testing.md): the 100 Int32 variables of
# tests/compare/config (namespace 2), None + Basic256Sha256 + ECC nistP256
# SignAndEncrypt, any client certificate accepted, anonymous writes allowed.
#
# usage: server.ps1 -Fastua <fastua.exe> [-Mode blocking|busy-poll] [-Port 4840] [-Monitor server.csv]
#
# With -Monitor, `soak monitor` (soak.exe beside fastua.exe or in
# examples\, or -Soak) samples the server's memory, handles and CPU into that
# CSV file. Stop with Ctrl-C. Allow the port in Windows Defender Firewall
# (New-NetFirewallRule -DisplayName fastua -Direction Inbound -Protocol TCP -LocalPort 4840 -Action Allow).
param(
    [Parameter(Mandatory)] [string] $Fastua,
    [ValidateSet('blocking', 'busy-poll')] [string] $Mode = 'blocking',
    [int] $Port = 4840,
    [string] $Monitor = '',
    [string] $Soak = ''
)
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$work = Join-Path ([IO.Path]::GetTempPath()) ("fastua-load-" + [guid]::NewGuid())
New-Item -ItemType Directory -Force $work | Out-Null
$busy = if ($Mode -eq 'busy-poll') { '50' } else { '0' }
$fastuaArgs = @('--config', (Join-Path $here '..\compare\config'), '--pki', (Join-Path $work 'pki'),
    '--listen', "0.0.0.0:$Port", '--endpoint', "opc.tcp://$($env:COMPUTERNAME):$Port", '--trust-all-clients',
    '--anonymous', 'write', '--endpoints', 'none,basic256sha256-encrypt,ecc-nistp256-aesgcm-encrypt',
    '--busy-poll', $busy)
$server = Start-Process -FilePath $Fastua -ArgumentList $fastuaArgs -NoNewWindow -PassThru
Write-Host "fastua pid $($server.Id), $Mode, port $Port, work dir $work"
$mon = $null
try {
    if ($Monitor) {
        if (-not $Soak) {
            $dir = Split-Path $Fastua
            $Soak = @((Join-Path $dir 'soak.exe'), (Join-Path $dir 'examples\soak.exe')) |
                Where-Object { Test-Path $_ } | Select-Object -First 1
        }
        $mon = Start-Process -FilePath $Soak -ArgumentList @('monitor', $server.Id, '--interval', '10s', '--out', $Monitor) -NoNewWindow -PassThru
    }
    $server.WaitForExit()
} finally {
    foreach ($p in @($server, $mon)) { if ($p -and -not $p.HasExited) { Stop-Process -Id $p.Id -Force } }
}
