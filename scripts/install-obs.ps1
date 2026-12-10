param([switch]$Debug)
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)

$profileDir = if ($Debug) { 'debug' } else { 'release' }
if ($Debug) { cargo build -p lantern-obs } else { cargo build -p lantern-obs --release }
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

if (Get-Process obs64 -ErrorAction SilentlyContinue) {
    Write-Error 'Close OBS first; it keeps the plugin loaded.'
}

$target = Join-Path $env:ProgramData 'obs-studio\plugins\lantern'
New-Item -ItemType Directory -Force $target | Out-Null
Copy-Item "target\$profileDir\lantern_obs.dll" (Join-Path $target 'lantern.dll') -Force
Write-Host "Installed to $target"
