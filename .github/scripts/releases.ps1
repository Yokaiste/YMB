#Requires -Version 7.0
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/release-config.ps1"

function Get-YmbReleaseConfig {
    Read-ReleaseConfig "$PSScriptRoot/../../resources/release/config.json"
}

function Get-CargoVersion([string] $Source) {
    if ($Source -match '(?ms)^\[workspace\.package\]\s*\r?\n(?:(?!^\[).)*?^version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?)"') { $Matches[1] }
}

function Add-YmbArtifactNames([object[]] $Plan) {
    foreach ($release in $Plan) {
        $digest = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($release.tag))).ToLowerInvariant()
        $release | Add-Member -NotePropertyName artifact -NotePropertyValue "YMB-$digest" -PassThru
    }
}

function Get-RepositoryYmbReleasePlan([string] $Repository, $Config = (Get-YmbReleaseConfig)) {
    $branches = @(foreach ($branch in (Get-GitHubItems "repos/$Repository/branches")) {
        $rule = Get-ReleaseBranch $branch.name $Config
        if (-not $rule) { continue }
        $files = Invoke-Gh api "repos/$Repository/contents?ref=$($branch.commit.sha)" | ConvertFrom-Json
        if ('Cargo.toml' -cnotin $files.name) { continue }
        $version = ''
        if (-not $rule.pattern -or -not (New-ReleaseRegex $rule.pattern).Match($branch.name).Groups['version'].Success) {
            $file = Invoke-Gh api "repos/$Repository/contents/Cargo.toml?ref=$($branch.commit.sha)" | ConvertFrom-Json
            $version = Get-CargoVersion ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($file.content)))
        }
        [pscustomobject]@{ name = $branch.name; commit = $branch.commit; version = $version }
    })
    Add-YmbArtifactNames @(Get-ReleasePlan $branches $Config)
}

function Get-YmbBuildPlan([object[]] $Plan, [string] $Repository, $Config = (Get-YmbReleaseConfig), [string] $EventName = '', [string] $RefName = '', [switch] $ForceRebuild) {
    if ($ForceRebuild) { return @($Plan) }
    if ($EventName -ceq 'push' -and $RefName) {
        return @($Plan | Where-Object branch -CEQ $RefName)
    }
    $remoteReleases = @(Get-GitHubItems "repos/$Repository/releases")
    $remoteTags = @(Get-GitHubItems "repos/$Repository/tags")
    $tagMap = @{}
    foreach ($t in $remoteTags) { $tagMap[[string]$t.name] = [string]$t.commit.sha }
    $wantDraft = [bool]$Config.draft
    @(foreach ($entry in $Plan) {
        $hasTag = $tagMap.ContainsKey($entry.tag) -and $tagMap[$entry.tag] -ceq $entry.sha
        $hasRel = @($remoteReleases | Where-Object { $_.tag_name -ceq $entry.tag -and [bool]$_.draft -eq $wantDraft }).Count -eq 1
        if (-not ($hasTag -and $hasRel)) { $entry }
    })
}

function Test-SameReleaseEntry($Left, $Right) {
    $Left.branch -ceq $Right.branch -and
        $Left.sha -ceq $Right.sha -and
        $Left.version -ceq $Right.version -and
        $Left.tag -ceq $Right.tag -and
        [bool]$Left.prerelease -eq [bool]$Right.prerelease -and
        [bool]$Left.latest -eq [bool]$Right.latest -and
        $Left.artifact -ceq $Right.artifact
}

function Publish-YmbReleases([object[]] $Plan, [string] $Directory, [string] $Repository, $Config = (Get-YmbReleaseConfig), [object[]] $BuildPlan = $null) {
    $partial = $PSBoundParameters.ContainsKey('BuildPlan')
    $targets = if ($partial) { @($BuildPlan) } else { @($Plan) }
    $checked = @(foreach ($release in $targets) {
        if ($release.artifact -cnotmatch '^YMB-[0-9a-f]{64}$') { throw 'Invalid release artifact name.' }
        $folder = Join-Path $Directory $release.artifact
        $archives = @(Get-ChildItem -LiteralPath $folder -Filter 'YMB-*-windows-x64.zip' -File)
        if ($archives.Count -ne 1) { throw 'Each release must have exactly one checked portable archive.' }
        $archive = $archives[0].FullName
        $version = Get-CheckedArchiveVersion $archive
        Assert-ReleaseVersion $version $release.version $release.prerelease
        $assets = @(Get-ReleaseAssets $folder $Config)
        if ($archive -notin $assets) { throw 'release.assets must include the checked portable archive.' }
        $presentation = Get-ReleasePresentation $Config $release $version $assets
        [pscustomobject]@{ release = $release; assets = $assets; presentation = $presentation }
    })
    $current = @(Get-RepositoryYmbReleasePlan $Repository $Config)
    if (-not $partial) {
        $samePlan = $Plan.Count -eq $current.Count
        if ($samePlan) {
            for ($i = 0; $i -lt $Plan.Count; $i++) {
                if (-not (Test-SameReleaseEntry $Plan[$i] $current[$i])) { $samePlan = $false; break }
            }
        }
        if (-not $samePlan) { throw 'The release branches changed while artifacts were being checked. Run the workflow again.' }
    } else {
        foreach ($release in $targets) {
            $match = @($current | Where-Object { $_.branch -ceq $release.branch -and $_.tag -ceq $release.tag })
            if ($match.Count -ne 1 -or -not (Test-SameReleaseEntry $release $match[0])) {
                throw 'The release branches changed while artifacts were being checked. Run the workflow again.'
            }
        }
    }
    foreach ($item in $checked) {
        $notes = [IO.Path]::GetTempFileName()
        try {
            [IO.File]::WriteAllText($notes, $item.presentation.description, [Text.UTF8Encoding]::new($false))
            $release = $item.release
            Publish-CheckedRelease $Repository $release.tag $release.sha $item.assets $item.presentation.title $release.prerelease $release.latest $notes $Config 'ymb'
        } finally { Remove-Item -LiteralPath $notes -Force }
    }
    $keepTags = [Collections.Generic.List[string]]::new()
    foreach ($entry in $current) { [void] $keepTags.Add([string]$entry.tag) }
    if ($partial -and $targets.Count -lt $current.Count) {
        $builtTags = @($targets | ForEach-Object tag)
        $builtLatest = @($targets | Where-Object { [bool]$_.latest }).Count -gt 0
        $remoteReleases = @(Get-GitHubItems "repos/$Repository/releases")
        $remoteTags = @(Get-GitHubItems "repos/$Repository/tags")
        $tagMap = @{}
        foreach ($t in $remoteTags) { $tagMap[[string]$t.name] = [string]$t.commit.sha }
        foreach ($entry in $current) {
            if ($entry.tag -cin $builtTags) { continue }
            $rel = @($remoteReleases | Where-Object { $_.tag_name -ceq $entry.tag -and -not $_.draft })
            if ($rel.Count -eq 1 -and $tagMap.ContainsKey($entry.tag) -and $tagMap[$entry.tag] -ceq $entry.sha) {
                $wantPre = [bool]$entry.prerelease
                $wantLatest = [bool]$entry.latest -and -not [bool]$Config.draft
                $curPre = [bool]$rel[0].prerelease
                if ($curPre -ne $wantPre -or ($wantLatest -and -not $builtLatest -and $targets.Count -eq 0)) {
                    Invoke-Gh release edit $entry.tag --repo $Repository "--prerelease=$($wantPre.ToString().ToLowerInvariant())" "--latest=$($wantLatest.ToString().ToLowerInvariant())" | Out-Null
                }
            } else {
                # Preserve any existing live release still pointing at this untouched branch's exact SHA until reconciled.
                foreach ($existing in $remoteReleases) {
                    if (-not $existing.draft -and $tagMap.ContainsKey($existing.tag_name) -and $tagMap[$existing.tag_name] -ceq $entry.sha) {
                        if ($existing.tag_name -cnotin $keepTags) { [void] $keepTags.Add([string]$existing.tag_name) }
                    }
                }
            }
        }
    }
    Remove-ObsoleteReleases $Repository $keepTags.ToArray() @() $Config 'ymb'
}
