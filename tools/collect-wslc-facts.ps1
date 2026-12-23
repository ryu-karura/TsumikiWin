# TsumikiWin: collect facts needed to confirm design assumptions (V-01 .. V-09) on a real Windows 11 + WSL 3.x machine.
# Usage (normal, non-elevated PowerShell):  powershell -NoProfile -ExecutionPolicy Bypass -File tools\collect-wslc-facts.ps1
# Result: tsumikiwin-facts-<timestamp>.txt in the current folder. Paste or upload that file.
# Default mode is READ-ONLY. With -WithContainer, it pulls a tiny image and creates/removes ONE container named tsw-facts-probe (changes the machine; opt-in).
# This script is ASCII only on purpose (Windows PowerShell 5 reads BOM-less files as ANSI).

param([switch]$WithContainer)
$ErrorActionPreference = 'Continue'
$out = Join-Path (Get-Location) ("tsumikiwin-facts-{0:yyyyMMdd-HHmmss}.txt" -f (Get-Date))
$wslc = (Get-Command wslc.exe -ErrorAction SilentlyContinue).Source
if (-not $wslc) { $wslc = Join-Path $env:ProgramFiles 'WSL\wslc.exe' }

function Section($t) { "`r`n===== $t =====" | Out-File $out -Append -Encoding utf8 }
function Log($t) { $t | Out-File $out -Append -Encoding utf8 }

# Run a command with a timeout; save raw stdout/stderr bytes so the encoding can be inspected (V-03).
function Read-Utf8($path) {
    for ($i = 0; $i -lt 10; $i++) {
        try { return [IO.File]::ReadAllBytes($path) } catch { Start-Sleep -Milliseconds 300 }
    }
    return [byte[]]@()
}
function Run-Wslc([string[]]$ArgList, [int]$TimeoutSec = 30) {
    Section ("wslc " + ($ArgList -join ' '))
    $so = New-TemporaryFile; $se = New-TemporaryFile
    $p = Start-Process -FilePath $wslc -ArgumentList $ArgList -NoNewWindow -PassThru -RedirectStandardOutput $so -RedirectStandardError $se
    $h = $p.Handle   # keep the handle so ExitCode is populated
    if (-not $p.WaitForExit($TimeoutSec * 1000)) {
        Log "TIMEOUT after $TimeoutSec s (process killed). Output so far is shown below."
        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        $p.WaitForExit()
        Start-Sleep -Milliseconds 500
        $exit = 'timeout'
    } else {
        $p.WaitForExit()   # parameterless call finalizes ExitCode when output is redirected
        $exit = $p.ExitCode
    }
    $bytes = Read-Utf8 $so
    $ebytes = Read-Utf8 $se
    $head = ($bytes | Select-Object -First 16 | ForEach-Object { '{0:X2}' -f $_ }) -join ' '
    Log "exit code : $exit"
    Log "stdout bytes: $($bytes.Length)  first 16 bytes (hex): $head   stderr bytes: $($ebytes.Length)"
    Log "--- stdout (as UTF-8) ---"
    Log ([Text.Encoding]::UTF8.GetString($bytes))
    Log "--- stderr (as UTF-8) ---"
    Log ([Text.Encoding]::UTF8.GetString($ebytes))
    Remove-Item $so, $se -ErrorAction SilentlyContinue
    return $exit
}

"TsumikiWin facts  $(Get-Date -Format o)  WithContainer=$WithContainer" | Out-File $out -Encoding utf8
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

# V-05: WSL related service names
Section 'V-05 services'
Log (Get-Service | Where-Object { $_.Name -match 'wsl|lxss|hns|vmcompute' -or $_.DisplayName -match 'WSL|Linux' } | Format-Table Name, DisplayName, Status, StartType -AutoSize | Out-String)

if (Test-Path $wslc) {
    $null = Run-Wslc @('version', '--format', 'json')
    $null = Run-Wslc @('system', 'info', '--format', 'json')
    $null = Run-Wslc @('system', 'session', 'list')
    $null = Run-Wslc @('system', 'session', 'list', '--format', 'json')
    $null = Run-Wslc @('container', 'list', '--all', '--format', 'json', '--no-trunc')
    $null = Run-Wslc @('image', 'list', '--format', 'json', '--no-trunc')
    $null = Run-Wslc @('volume', 'list', '--format', 'json')
    $null = Run-Wslc @('network', 'list', '--format', 'json')
    $null = Run-Wslc @('container', 'stats', '--format', 'json', '--no-trunc') 8
    $null = Run-Wslc @('system', 'events', '--format', 'json') 5
    $null = Run-Wslc @('container', 'remove', 'tsumikiwin-no-such-container')
    $null = Run-Wslc @('container', 'remove', '--force', 'tsumikiwin-no-such-container')
    $null = Run-Wslc @('container', 'stop', 'tsumikiwin-no-such-container')

    # Flag compatibility sweep: every subcommand TsumikiWin uses. Output is the help text only (read-only).
    $helps = @(
        @('--help'), @('container','--help'), @('image','--help'), @('volume','--help'), @('network','--help'),
        @('registry','--help'), @('settings','--help'), @('system','--help'), @('system','session','--help'),
        @('container','list','--help'), @('container','run','--help'), @('container','create','--help'),
        @('container','start','--help'), @('container','stop','--help'), @('container','restart','--help'),
        @('container','kill','--help'), @('container','remove','--help'), @('container','logs','--help'),
        @('container','exec','--help'), @('container','inspect','--help'), @('container','stats','--help'),
        @('container','prune','--help'), @('image','list','--help'), @('image','pull','--help'),
        @('image','push','--help'), @('image','build','--help'), @('image','remove','--help'),
        @('image','tag','--help'), @('image','inspect','--help'), @('image','prune','--help'),
        @('volume','create','--help'), @('volume','remove','--help'), @('volume','inspect','--help'),
        @('volume','prune','--help'), @('network','create','--help'), @('network','remove','--help'),
        @('network','inspect','--help'), @('registry','login','--help'), @('registry','logout','--help'),
        @('system','events','--help'), @('system','info','--help'), @('settings','reset','--help'),
        @('system','session','list','--help'), @('system','session','terminate','--help'), @('container','cp','--help'),
        @('image','save','--help'), @('image','load','--help'), @('image','import','--help'), @('network','prune','--help'),
        @('network','connect','--help'), @('network','disconnect','--help')
    )
    foreach ($h in $helps) { $null = Run-Wslc $h 15 }

    if ($WithContainer) {
        Section 'WithContainer: creates one container (tsw-facts-probe) and removes it afterwards'
        $null = Run-Wslc @('image', 'pull', 'alpine:latest') 300
        $null = Run-Wslc @('container', 'run', '--detach', '--name', 'tsw-facts-probe', 'alpine:latest', 'sleep', '120') 120
        $null = Run-Wslc @('container', 'list', '--all', '--format', 'json', '--no-trunc')
        $null = Run-Wslc @('container', 'list', '--all', '--quiet', '--no-trunc')
        $null = Run-Wslc @('container', 'inspect', 'tsw-facts-probe')
        $null = Run-Wslc @('container', 'inspect', '--format', 'json', 'tsw-facts-probe')
        $null = Run-Wslc @('container', 'stats', '--format', 'json', '--no-trunc') 8
                $null = Run-Wslc @('container', 'logs', 'tsw-facts-probe')
        $null = Run-Wslc @('image', 'list', '--format', 'json', '--no-trunc')
        $null = Run-Wslc @('image', 'inspect', 'alpine:latest')
        $null = Run-Wslc @('container', 'stop', 'tsw-facts-probe')
        $null = Run-Wslc @('container', 'remove', '--force', 'tsw-facts-probe')
        # partial failure: one existing name + one missing name
        $null = Run-Wslc @('container', 'run', '--detach', '--name', 'tsw-facts-probe', 'alpine:latest', 'sleep', '60') 60
        $null = Run-Wslc @('container', 'remove', '--force', 'tsw-facts-probe', 'tsumikiwin-no-such-container')
        $null = Run-Wslc @('container', 'remove', '--force', 'tsw-facts-probe')
    }
}
else { Log 'wslc.exe not found. Update WSL (wsl --update) and run again.' }

Write-Host "Done: $out"
