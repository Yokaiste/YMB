#Requires -Version 7.0
param(
    [Parameter(Mandatory)] [string] $ModId
)
$ErrorActionPreference = 'Stop'

$prevPref = $ErrorActionPreference
$ErrorActionPreference = 'Continue'
$helpText = (& .\YMB.exe --help 2>&1 | Out-String)
$ErrorActionPreference = $prevPref

$generators = @()
if ($helpText -match '\bgenerators\b') {
    $genOutput = & .\YMB.exe generators --ymb-path $pwd --mod $ModId --json
    if ($LASTEXITCODE -ne 0) { throw "Could not prepare generator manifests: $($genOutput -join "`n")" }
    $generators = @((($genOutput -join "`n") | ConvertFrom-Json).data.generators)
} else {
    $generators = @(Get-ChildItem -LiteralPath (Join-Path $pwd 'mods') -Recurse -Filter 'Cargo.toml' -File -ErrorAction SilentlyContinue |
        ForEach-Object { [pscustomobject]@{ manifest = $_.FullName; managed = $false } })
}

foreach ($gen in $generators) {
    $manifest = [string]$gen.manifest
    $lockPath = Join-Path (Split-Path -Parent $manifest) 'Cargo.lock'
    $hasLock = Test-Path -LiteralPath $lockPath -PathType Leaf

    cargo +stable fmt --manifest-path $manifest --check
    if ($LASTEXITCODE) { exit $LASTEXITCODE }

    $lockArgs = @()
    if ($hasLock) {
        if ([bool]$gen.managed) {
            # If the resolved YMB SDK bumped within the mod's requires range (e.g. 2.1.0 -> 2.1.1),
            # refresh only local path crates (ymb-sdk/ymb-core) before running locked checks.
            $prev = $ErrorActionPreference
            $ErrorActionPreference = 'Continue'
            $null = cargo +stable metadata --manifest-path $manifest --format-version 1 --locked --offline 2>&1
            $lockedOk = ($LASTEXITCODE -eq 0)
            $ErrorActionPreference = $prev
            if (-not $lockedOk) {
                $prev = $ErrorActionPreference
                $ErrorActionPreference = 'Continue'
                $null = cargo +stable update --manifest-path $manifest -p ymb-sdk -p ymb-core --offline 2>&1
                $ErrorActionPreference = $prev
            }
        }
        $lockArgs = @('--locked')
    }

    cargo +stable clippy --manifest-path $manifest --all-targets @lockArgs -- -D warnings
    if ($LASTEXITCODE) { exit $LASTEXITCODE }

    cargo +stable test --manifest-path $manifest @lockArgs
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
}
