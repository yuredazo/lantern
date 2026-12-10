Set-Location $PSScriptRoot
$failed = @()

function Step([string]$name, [scriptblock]$body) {
    Write-Host "== $name"
    $global:LASTEXITCODE = 0
    & $body
    if ($LASTEXITCODE -ne 0) { $script:failed += $name }
}

Step 'rustfmt' { cargo fmt --all --check }
Step 'clippy' { cargo clippy --workspace --all-targets --locked -- -D warnings }
Step 'tests' { cargo test --workspace --locked }

if ($failed) {
    Write-Host "FAILED: $($failed -join ', ')"
    exit 1
}
Write-Host 'all checks passed'
