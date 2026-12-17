# Build the NSIS installer (Tauri). Run trunk build, cargo build --release -p tsuminiwin-svc and cargo about first.
$ErrorActionPreference = 'Stop'
$root = Resolve-Path "$PSScriptRoot\.."
foreach ($f in @('target\release\tsuminiwin-svc.exe', 'THIRD-PARTY-NOTICES.html')) {
    if (-not (Test-Path (Join-Path $root $f))) { throw "$f is missing" }
}
# Bundle the service binary and third-party notices into the installer
$cfg = @{ bundle = @{ resources = @{
    '../../target/release/tsuminiwin-svc.exe' = 'tsuminiwin-svc.exe'
    '../../THIRD-PARTY-NOTICES.html'          = 'THIRD-PARTY-NOTICES.html'
} } } | ConvertTo-Json -Depth 5
$cfgPath = Join-Path $env:TEMP 'tsuminiwin-tauri-release.json'
Set-Content -Path $cfgPath -Value $cfg -Encoding UTF8
Push-Location (Join-Path $root 'crates\tsuminiwin-desktop')
try { cargo tauri build --config $cfgPath --bundles nsis --ci } finally { Pop-Location }
New-Item -ItemType Directory -Force (Join-Path $root 'dist') | Out-Null
Copy-Item (Join-Path $root 'target\release\bundle\nsis\*.exe') (Join-Path $root 'dist')
