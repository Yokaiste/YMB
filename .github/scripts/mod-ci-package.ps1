#Requires -Version 7.0
param(
    [Parameter(Mandatory)] [string] $ModId,
    [bool] $Prerelease = $false
)
$ErrorActionPreference = 'Stop'

$releaseArgs = @('release', '--ymb-path', $pwd, '--mod', $ModId, '--json')
if ($Prerelease) {
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    $releaseHelp = (& .\YMB.exe release --help 2>&1 | Out-String)
    $ErrorActionPreference = $prev
    if ($releaseHelp -match '--prerelease') {
        $releaseArgs += '--prerelease'
    }
}

& .\YMB.exe @releaseArgs
exit $LASTEXITCODE
