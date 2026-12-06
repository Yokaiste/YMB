#Requires -Version 7.0
param(
    [Parameter(Mandatory)] [string] $ProjectName,
    [string] $DistDirectory = 'dist'
)
$ErrorActionPreference = 'Stop'

. "$PSScriptRoot/mod-release.ps1"
Install-YamlModule
Publish-ModRelease `
    -Project (Join-Path $pwd 'project') `
    -Name $ProjectName `
    -Directory (Join-Path $pwd $DistDirectory) `
    -Repository $env:GITHUB_REPOSITORY `
    -Branch $env:GITHUB_REF_NAME `
    -Sha $env:GITHUB_SHA
