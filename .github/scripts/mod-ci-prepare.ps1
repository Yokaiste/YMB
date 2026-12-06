#Requires -Version 7.0
param(
    [Parameter(Mandatory)] [string] $ProjectName,
    [string] $ModIdOverride = '',
    [bool] $PreferPrerelease = $false,
    [string] $ManualPublish = 'true'
)
$ErrorActionPreference = 'Stop'

if ($ProjectName -cnotmatch '^[A-Za-z0-9][A-Za-z0-9_.-]*$') { throw 'Invalid project name.' }

. "$PSScriptRoot/mod-release.ps1"
Install-YamlModule
Import-YamlModule

$workspace = $pwd.Path
$project = Join-Path $workspace "YMB/mods/$ProjectName"
$config = Get-ModReleaseConfig $project
$modYaml = ConvertFrom-Yaml (Get-Content -LiteralPath (Join-Path $project 'config/ymb.mod.yaml') -Raw)
$modId = if ($ModIdOverride) { $ModIdOverride } elseif ($modYaml -is [Collections.IDictionary] -and $modYaml.id -is [string]) { $modYaml.id.Trim() } else { '' }
if (-not $modId -or $modId -cnotmatch '^[A-Za-z0-9][A-Za-z0-9_.-]*$') { throw "Invalid or missing mod id: '$modId'." }

$reqText = if ($modYaml -is [Collections.IDictionary] -and $modYaml.requires -is [string]) { $modYaml.requires.Trim() } else { '' }
$verText = if ($modYaml -is [Collections.IDictionary] -and $modYaml.release -is [Collections.IDictionary] -and $modYaml.release.version -is [string]) { $modYaml.release.version.Trim() } else { '' }
$parsedVer = $null
$explicitPre = (Test-RequirementAllowsPrerelease $reqText) -or ([System.Management.Automation.SemanticVersion]::TryParse($verText, [ref] $parsedVer) -and [bool]$parsedVer.PreReleaseLabel)

$publish = $false
$isPrerelease = $false
$preferPre = $PreferPrerelease -or $explicitPre
$canPublishEvent = $env:GITHUB_EVENT_NAME -ne 'pull_request' -and
    ($env:GITHUB_EVENT_NAME -ne 'workflow_dispatch' -or $ManualPublish -ine 'false')
if ($canPublishEvent -and $env:GITHUB_REF_TYPE -ceq 'branch' -and (Get-ReleaseBranch $env:GITHUB_REF_NAME $config)) {
    $plan = @(Get-RepositoryModReleasePlan $env:GITHUB_REPOSITORY $config)
    $release = @($plan | Where-Object branch -CEQ $env:GITHUB_REF_NAME)
    if ($release.Count -eq 1) {
        if ($release[0].sha -cne $env:GITHUB_SHA) { throw 'Release branch moved; re-run the workflow.' }
        $isPrerelease = [bool]$release[0].prerelease
        Set-ModReleaseChannel $project $env:GITHUB_REPOSITORY $release[0].tag ($release[0].latest -and -not $config.draft) $isPrerelease
        $preferPre = $isPrerelease -or $explicitPre
        $publish = $true
    }
}
$usePrereleaseUrls = if ($publish) { $isPrerelease } else { $preferPre }

$projects = @(Get-ModProjects $project (Join-Path $env:RUNNER_TEMP 'mod-dependencies') -PreferPrerelease:$usePrereleaseUrls)
$ymbDir = Join-Path $workspace 'YMB'
$null = Get-CompatibleBuilder $projects $ymbDir $env:RUNNER_TEMP -PreferPrerelease:$preferPre

$prevPref = $ErrorActionPreference
$ErrorActionPreference = 'Continue'
$helpText = (& (Join-Path $ymbDir 'YMB.exe') --help 2>&1 | Out-String)
$ErrorActionPreference = $prevPref

$workspaceDirs = [Collections.Generic.List[string]]::new()
$hasRust = $false
if ($helpText -match '\bgenerators\b') {
    $genOutput = & (Join-Path $ymbDir 'YMB.exe') generators --ymb-path $ymbDir --mod $modId --json
    if ($LASTEXITCODE -ne 0) { throw "Could not prepare generator manifests: $($genOutput -join "`n")" }
    $generators = @((($genOutput -join "`n") | ConvertFrom-Json).data.generators)
    $hasRust = $generators.Count -gt 0
    foreach ($gen in $generators) {
        if (-not [bool]$gen.managed) {
            $manifestPath = [string]$gen.manifest
            $source = [IO.File]::ReadAllText($manifestPath)
            $rewritten = [regex]::Replace($source, '(?<!sdk/)((\.\./)+)src/sdk\b', '$1sdk/src/sdk')
            if ($rewritten -cne $source) {
                [IO.File]::WriteAllText($manifestPath, $rewritten, [Text.UTF8Encoding]::new($false))
            }
        }
        $relDir = [IO.Path]::GetRelativePath($workspace, [string]$gen.directory).Replace('\', '/')
        if ($relDir -cnotin $workspaceDirs) { [void] $workspaceDirs.Add($relDir) }
    }
} else {
    $legacyManifests = @(Get-ChildItem -LiteralPath (Join-Path $project 'config') -Recurse -Filter 'Cargo.toml' -File -ErrorAction SilentlyContinue)
    $hasRust = $legacyManifests.Count -gt 0
    foreach ($file in $legacyManifests) {
        $source = [IO.File]::ReadAllText($file.FullName)
        $rewritten = [regex]::Replace($source, '(?<!sdk/)((\.\./)+)src/sdk\b', '$1sdk/src/sdk')
        if ($rewritten -cne $source) {
            [IO.File]::WriteAllText($file.FullName, $rewritten, [Text.UTF8Encoding]::new($false))
        }
        $relDir = [IO.Path]::GetRelativePath($workspace, $file.DirectoryName).Replace('\', '/')
        if ($relDir -cnotin $workspaceDirs) { [void] $workspaceDirs.Add($relDir) }
    }
}

"publish=$($publish.ToString().ToLowerInvariant())" >> $env:GITHUB_OUTPUT
"prerelease=$($usePrereleaseUrls.ToString().ToLowerInvariant())" >> $env:GITHUB_OUTPUT
"mod_id=$modId" >> $env:GITHUB_OUTPUT
"has_rust=$($hasRust.ToString().ToLowerInvariant())" >> $env:GITHUB_OUTPUT
if ($workspaceDirs.Count -gt 1) {
    $delim = "EOF_$([guid]::NewGuid().ToString('N'))"
    "rust_workspaces<<$delim`n$($workspaceDirs -join "`n")`n$delim" >> $env:GITHUB_OUTPUT
} elseif ($workspaceDirs.Count -eq 1) {
    "rust_workspaces=$($workspaceDirs[0])" >> $env:GITHUB_OUTPUT
}
