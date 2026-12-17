# TsuminiWin: collect facts needed to confirm design assumptions (V-01 .. V-09) on a real Windows 11 + WSL 3.x machine.
# Usage (normal, non-elevated PowerShell):  powershell -NoProfile -ExecutionPolicy Bypass -File tools\collect-wslc-facts.ps1
# Result: tsuminiwin-facts-<timestamp>.txt in the current folder. Paste or upload that file.
# Nothing is changed on the machine. Containers are not created, started, stopped or removed.
# This script is ASCII only on purpose (Windows PowerShell 5 reads BOM-less files as ANSI).

$ErrorActionPreference = 'Continue'
$out = Join-Path (Get-Location) ("tsuminiwin-facts-{0:yyyyMMdd-HHmmss}.txt" -f (Get-Date))
$wslc = (Get-Command wslc.exe -ErrorAction SilentlyContinue).Source
if (-not $wslc) { $wslc = Join-Path $env:ProgramFiles 'WSL\wslc.exe' }

function Section($t) { "`r`n===== $t =====" | Out-File $out -Append -Encoding utf8 }
function Log($t) { $t | Out-File $out -Append -Encoding utf8 }

# Run a command with a timeout; save raw stdout bytes to a temp file so the encoding can be inspected (V-03).
function Run-Wslc([string[]]$ArgList, [int]$TimeoutSec = 30) {
    Section ("wslc " + ($ArgList -join ' '))
    $so = New-TemporaryFile; $se = New-TemporaryFile
    $p = Start-Process -FilePath $wslc -ArgumentList $ArgList -NoNewWindow -PassThru -RedirectStandardOutput $so -RedirectStandardError $se
    if (-not $p.WaitForExit($TimeoutSec * 1000)) {
        Log "TIMEOUT after $TimeoutSec s (process killed). Output so far is shown below."
        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        $exit = 'timeout'
    } else { $exit = $p.ExitCode }
    $bytes = [IO.File]::ReadAllBytes($so)
    $head = ($bytes | Select-Object -First 16 | ForEach-Object { '{0:X2}' -f $_ }) -join ' '
    Log "exit code : $exit"
    Log "stdout bytes: $($bytes.Length)  first 16 bytes (hex): $head"
    Log "--- stdout (as UTF-8) ---"
    Log ([Text.Encoding]::UTF8.GetString($bytes))
    Log "--- stderr ---"
    Log (Get-Content $se -Raw)
    Remove-Item $so, $se -ErrorAction SilentlyContinue
}

"TsuminiWin facts  $(Get-Date -Format o)" | Out-File $out -Encoding utf8
Section 'environment'
Log "wslc path : $wslc (exists: $(Test-Path $wslc))"
Log "OS        : $((Get-CimInstance Win32_OperatingSystem).Caption) $([Environment]::OSVersion.Version)"
Log "user      : $([Security.Principal.WindowsIdentity]::GetCurrent().Name)"

# V-01: elevation state of this token (run once normally and once as administrator, and compare the two files)
Section 'V-01 token elevation / groups'
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
$pr = New-Object Security.Principal.WindowsPrincipal($id)
Log "IsInRole(Administrators) : $($pr.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator))"
Log (whoami /groups | Out-String)
Log (whoami /priv | Out-String)

# V-05: WSL related service names (dependency setting for the TsuminiWin service)
Section 'V-05 services'
Log (Get-Service | Where-Object { $_.Name -match 'wsl|lxss|hns|vmcompute' -or $_.DisplayName -match 'WSL|Linux' } | Format-Table Name, DisplayName, Status, StartType -AutoSize | Out-String)
Log (sc.exe query type= service state= all | Select-String -Pattern 'wsl|lxss' -Context 0,3 | Out-String)

# V-06: where wslc keeps its settings / session storage
Section 'V-06 settings.yaml / storage candidates'
foreach ($root in @("$env:LOCALAPPDATA\Microsoft\WSL", "$env:LOCALAPPDATA\wsl", "$env:USERPROFILE\.wslc", "$env:LOCALAPPDATA\Packages")) {
    if (Test-Path $root) {
        Log "-- $root"
        Log (Get-ChildItem $root -Recurse -Depth 3 -ErrorAction SilentlyContinue | Where-Object { $_.Name -match 'settings|wslc|session' } | Select-Object -First 30 FullName, Length | Format-Table -AutoSize | Out-String)
    }
}

if (Test-Path $wslc) {
    # Read-only commands only. Each writes exit code, raw head bytes (V-03) and text.
    Run-Wslc @('version')
    Run-Wslc @('version', '--format', 'json')
    Run-Wslc @('--help')
    Run-Wslc @('container', '--help')
    Run-Wslc @('system', 'info', '--format', 'json')
    Run-Wslc @('system', 'session', 'list')
    # V-04: output shapes
    Run-Wslc @('container', 'list', '--all', '--format', 'json', '--no-trunc')
    Run-Wslc @('image', 'list', '--format', 'json', '--no-trunc')
    Run-Wslc @('volume', 'list', '--format', 'json')
    Run-Wslc @('network', 'list', '--format', 'json')
    # V-07: does stats stream or print once? (killed after 8 s if it streams)
    Run-Wslc @('container', 'stats', '--format', 'json', '--no-trunc') 8
    # events is a stream; 5 s is enough to see the format of the first lines (may be empty if nothing happens)
    Run-Wslc @('system', 'events', '--format', 'json') 5
    # V-04 inspect shape, only if at least one container / image exists
    $first = (& $wslc container list --all --quiet --no-trunc 2>$null | Select-Object -First 1)
    if ($first) { Run-Wslc @('container', 'inspect', '--format', 'json', $first) }
    $img = (& $wslc image list --quiet 2>$null | Select-Object -First 1)
    if ($img) { Run-Wslc @('image', 'inspect', '--format', 'json', $img) }
    # confirmation prompt behaviour (design 7.4): rm with a name that does not exist, stdin closed -> exit code?
    Run-Wslc @('container', 'remove', 'tsuminiwin-no-such-container') 
}
else { Log 'wslc.exe not found. Update WSL (wsl --update) and run again.' }

Write-Host "Done: $out"
