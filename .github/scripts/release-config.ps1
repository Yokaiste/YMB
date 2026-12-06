#Requires -Version 7.0
$ErrorActionPreference = 'Stop'
# Shared publishing rules. Keep local packaging and verification independent of GitHub.
function New-ReleaseRegex([string] $Pattern) {
    if (-not $Pattern.StartsWith('^') -or -not $Pattern.EndsWith('$')) { throw 'Release patterns must be anchored with ^ and $.' }
    [regex]::new($Pattern, [Text.RegularExpressions.RegexOptions]::CultureInvariant, [timespan]::FromSeconds(1))
}

function Read-ReleaseConfig([string] $Path, [System.Collections.IDictionary] $Overrides = @{}) {
    $keys = @('title', 'description', 'assets', 'draft', 'generateNotes', 'discussionCategory', 'managedTags', 'branches')
    $config = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json -AsHashtable
    foreach ($key in $Overrides.Keys) {
        if ($key -cnotin $keys) { throw "Unknown release setting: $key" }
        $config[$key] = $Overrides[$key]
    }
    foreach ($key in $config.Keys) { if ($key -cnotin $keys) { throw "Unknown release setting: $key" } }
    foreach ($key in @('title', 'description', 'discussionCategory', 'managedTags')) {
        if ($config[$key] -isnot [string]) { throw "release.$key must be text." }
    }
    if (-not $config.title.Trim() -or $config.title -match '[\r\n\x00-\x1f]') { throw 'Release titles must be nonempty single lines.' }
    if ($config.discussionCategory -match '[\r\n\x00-\x1f]') { throw 'release.discussionCategory must be a single line.' }
    foreach ($key in @('draft', 'generateNotes')) { if ($config[$key] -isnot [bool]) { throw "release.$key must be true or false." } }
    if ($config.assets -isnot [Collections.IList] -or -not $config.assets.Count) { throw 'release.assets must contain filename patterns.' }
    foreach ($asset in $config.assets) {
        if ($asset -isnot [string] -or -not $asset -or $asset -match '[/\\:\x00-\x1f]' -or $asset -in @('.', '..') -or $asset.StartsWith('-')) { throw 'release.assets accepts filename patterns inside dist, without paths.' }
    }
    if ($config.managedTags) { $null = New-ReleaseRegex $config.managedTags }
    if ($config.branches -isnot [Collections.IList]) { throw 'release.branches must be a list of rules.' }
    foreach ($rule in $config.branches) {
        if ($rule -isnot [System.Collections.IDictionary]) { throw 'Each release branch rule must be an object.' }
        foreach ($key in $rule.Keys) { if ($key -cnotin @('name', 'pattern', 'tag', 'prerelease', 'latest')) { throw "Unknown release branch setting: $key" } }
        if ([bool]$rule.name -eq [bool]$rule.pattern -or $rule.tag -isnot [string] -or -not $rule.tag) { throw 'Each release branch rule needs either name or pattern, and a tag.' }
        foreach ($key in @('name', 'pattern', 'tag')) {
            if ($rule.Contains($key) -and ($rule[$key] -isnot [string] -or $rule[$key] -match '[\r\n\x00-\x1f]')) { throw "Invalid release branch $key." }
        }
        if ($rule.pattern) { $null = New-ReleaseRegex $rule.pattern }
        foreach ($key in @('prerelease', 'latest')) {
            if (-not $rule.Contains($key)) { $rule[$key] = $false }
            if ($rule[$key] -isnot [bool] -and $rule[$key] -cne 'auto') { throw "Branch $key must be true, false, or auto." }
        }
    }
    $config
}

function Get-ReleaseBranch([string] $Name, $Config) {
    $found = @($Config.branches | Where-Object { if ($_.name) { $_.name -ceq $Name } else { (New-ReleaseRegex $_.pattern).IsMatch($Name) } })
    if ($found.Count -gt 1) { throw "More than one release rule matches branch $Name." }
    if ($found.Count) { $found[0] }
}

function Expand-ReleaseText([string] $Text, [hashtable] $Values) {
    [regex]::Replace($Text, '\{\{([^{}\r\n]+)\}\}', [Text.RegularExpressions.MatchEvaluator] {
        param($match)
        $key = $match.Groups[1].Value
        if (-not $Values.ContainsKey($key)) { throw "Unknown release placeholder: {{$key}}" }
        [string]$Values[$key]
    })
}

function Get-PreviewSuffix([bool] $Prerelease, [string] $PreLabel = '', [string] $PreviewCapture = '') {
    if (-not $Prerelease) { return '' }
    $label = if ($PreLabel) { $PreLabel } else { $PreviewCapture.TrimStart('-') }
    if ($label -match '^(?i:alpha)(?:\.|$)') { return '-alpha' }
    if ($label -match '^(?i:beta)(?:\.|$)') { return '-beta' }
    if ($label -match '^(?i:rc)(?:\.|$)') { return '-rc' }
    '-pre'
}

function Test-PreviewTag([string] $Tag) {
    $lower = $Tag.ToLowerInvariant()
    if ($lower -in @('preview', 'beta', 'alpha', 'rc', 'dev')) { return $true }
    $lower -match '(?:^|-)(?:pre|preview|beta|alpha|rc|dev)(?:\.|$)'
}

function Test-RequirementAllowsPrerelease([string] $Requirement) {
    if (-not $Requirement -or $Requirement.Trim() -eq '*') { return $false }
    foreach ($part in ($Requirement -split ',')) {
        if ($part.Trim() -match '-[0-9A-Za-z.-]+') { return $true }
    }
    $false
}

function Test-SemverRequirement([System.Management.Automation.SemanticVersion] $Version, [string] $Requirement, [bool] $AllowPrerelease = $true) {
    $text = if ($null -eq $Requirement) { '' } else { $Requirement.Trim() }
    if (-not $text -or $text -eq '*') {
        return (-not $Version.PreReleaseLabel) -or $AllowPrerelease
    }
    $isPre = [bool]$Version.PreReleaseLabel
    if ($isPre -and -not $AllowPrerelease -and -not (Test-RequirementAllowsPrerelease $text)) {
        return $false
    }
    $clean = [System.Management.Automation.SemanticVersion]::new($Version.Major, $Version.Minor, $Version.Patch, $Version.PreReleaseLabel, $null)
    foreach ($raw in ($text -split ',')) {
        $clause = $raw.Trim()
        if (-not $clause -or $clause -eq '*') { continue }
        if ($clause -notmatch '^(?<op>>=|<=|>|<|=|\^|~)?\s*(?<maj>0|[1-9][0-9]*|[*xX])(?:\.(?<min>0|[1-9][0-9]*|[*xX])(?:\.(?<pat>0|[1-9][0-9]*|[*xX])(?:-(?<pre>[0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?)?)?$') {
            throw "Invalid version requirement comparator: $clause"
        }
        $op = if ($Matches['op']) { $Matches['op'] } else { '^' }
        $majRaw = $Matches['maj']
        $minRaw = $Matches['min']
        $patRaw = $Matches['pat']
        $preRaw = $Matches['pre']
        $isWild = { param($s) $s -eq '*' -or $s -eq 'x' -or $s -eq 'X' }
        if (& $isWild $majRaw) { continue }
        $maj = [int]$majRaw
        $hasMin = [bool]$minRaw -and -not (& $isWild $minRaw)
        $hasPat = [bool]$patRaw -and -not (& $isWild $patRaw)
        $min = if ($hasMin) { [int]$minRaw } else { 0 }
        $pat = if ($hasPat) { [int]$patRaw } else { 0 }
        $bound = [System.Management.Automation.SemanticVersion]::new($maj, $min, $pat, $(if ($preRaw) { $preRaw } else { $null }), $null)
        if ((& $isWild $minRaw) -or (& $isWild $patRaw)) {
            if ($Version.Major -ne $maj) { return $false }
            if ($hasMin -and $Version.Minor -ne $min) { return $false }
            continue
        }
        $ok = switch ($op) {
            '=' {
                if ($hasPat) { $clean -eq $bound }
                elseif ($hasMin) { $Version.Major -eq $maj -and $Version.Minor -eq $min -and $clean -ge $bound }
                else { $Version.Major -eq $maj -and $clean -ge $bound }
            }
            '>' {
                if ($hasPat) { $clean -gt $bound }
                elseif ($hasMin) { $clean -ge ([System.Management.Automation.SemanticVersion]::new($maj, $min + 1, 0)) }
                else { $clean -ge ([System.Management.Automation.SemanticVersion]::new($maj + 1, 0, 0)) }
            }
            '>=' { $clean -ge $bound }
            '<' {
                if ($preRaw) { $clean -lt $bound }
                else {
                    ($Version.Major -lt $maj) -or
                    ($Version.Major -eq $maj -and $Version.Minor -lt $min) -or
                    ($Version.Major -eq $maj -and $Version.Minor -eq $min -and $Version.Patch -lt $pat)
                }
            }
            '<=' {
                if ($hasPat) { $clean -le $bound }
                elseif ($hasMin) { ($Version.Major -lt $maj) -or ($Version.Major -eq $maj -and $Version.Minor -le $min) }
                else { $Version.Major -le $maj }
            }
            '~' {
                $clean -ge $bound -and $Version.Major -eq $maj -and (-not $hasMin -or $Version.Minor -eq $min)
            }
            '^' {
                $upperOk = if ($maj -gt 0) { $Version.Major -eq $maj }
                    elseif ($hasMin -and $min -gt 0) { $Version.Major -eq 0 -and $Version.Minor -eq $min }
                    elseif ($hasMin -and $hasPat) { $Version.Major -eq 0 -and $Version.Minor -eq 0 -and $Version.Patch -eq $pat }
                    elseif ($hasMin) { $Version.Major -eq 0 -and $Version.Minor -eq 0 }
                    else { $Version.Major -eq 0 }
                $clean -ge $bound -and $upperOk
            }
            default { $false }
        }
        if (-not $ok) { return $false }
    }
    $true
}

function Resolve-MatchingYmbReleases([object[]] $Releases, [object[]] $Tags, [string[]] $Requirements, [bool] $PreferPrerelease = $false) {
    $tagMap = @{}
    foreach ($t in $Tags) {
        if ($t -is [string]) { $tagMap[$t] = $t }
        elseif ($t.name) { $tagMap[[string]$t.name] = if ($t.commit -and $t.commit.sha) { [string]$t.commit.sha } else { [string]$t.name } }
    }
    $wantPre = $PreferPrerelease
    foreach ($req in $Requirements) {
        if (Test-RequirementAllowsPrerelease $req) { $wantPre = $true }
    }
    $candidates = @(foreach ($release in $Releases) {
        if ($release.draft -or -not $tagMap.ContainsKey([string]$release.tag_name)) { continue }
        $assets = @($release.assets | Where-Object name -Like 'YMB-*-windows-x64.zip')
        if ($assets.Count -ne 1) { continue }
        $asset = $assets[0]
        if ($asset.name -notmatch '^YMB-v?([0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?)-windows-x64\.zip$') { continue }
        $parsed = $null
        if (-not [System.Management.Automation.SemanticVersion]::TryParse($Matches[1], [ref] $parsed)) { continue }
        if ($asset.digest -notmatch '^sha256:[0-9a-fA-F]{64}$' -or -not ([string]$asset.browser_download_url).StartsWith('https://github.com/Yokaiste/YMB/releases/download/')) { continue }
        $isPre = [bool]$release.prerelease -or (Test-PreviewTag ([string]$release.tag_name)) -or [bool]$parsed.PreReleaseLabel
        $matchesAll = $true
        foreach ($req in $Requirements) {
            if (-not (Test-SemverRequirement $parsed $req $true)) { $matchesAll = $false; break }
        }
        if (-not $matchesAll) { continue }
        [pscustomobject]@{
            tag        = [string]$release.tag_name
            sha        = $tagMap[[string]$release.tag_name]
            version    = $parsed
            prerelease = $isPre
            asset      = $asset
        }
    })
    if ($wantPre) {
        @($candidates | Sort-Object @{ Expression = 'version'; Descending = $true }, @{ Expression = 'prerelease'; Ascending = $true })
    } else {
        @($candidates | Sort-Object @{ Expression = 'prerelease'; Ascending = $true }, @{ Expression = 'version'; Descending = $true })
    }
}

function Get-ReleasePlan([object[]] $Branches, $Config) {
    $candidates = @(foreach ($branch in $Branches) {
        $rule = Get-ReleaseBranch $branch.name $Config
        if (-not $rule) { continue }
        $version = $branch.version
        $previewCapture = ''
        if ($rule.pattern) {
            $match = (New-ReleaseRegex $rule.pattern).Match($branch.name)
            if ($match.Groups['version'].Success) {
                $version = $match.Groups['version'].Value
                if (-not $version) { throw "The version capture is empty for branch $($branch.name). Fix its release pattern." }
            }
            $previewCapture = $match.Groups['preview'].Value
        }
        if (-not $version) { continue }
        $parsed = [System.Management.Automation.SemanticVersion]$version
        $sortParsed = $parsed
        if (-not $parsed.PreReleaseLabel -and $previewCapture) {
            try { $sortParsed = [System.Management.Automation.SemanticVersion]"$version$previewCapture" } catch {}
        }
        [pscustomobject]@{ branch = $branch.name; sha = $branch.commit.sha; version = [string]$version; parsed = $parsed; sortParsed = $sortParsed; previewCapture = $previewCapture; preview = [bool]$previewCapture -or [bool]$parsed.PreReleaseLabel; rule = $rule }
    })
    $stable = $candidates | Where-Object { $_.rule.latest -is [bool] -and $_.rule.latest -and -not ($_.rule.prerelease -is [bool] -and $_.rule.prerelease) } | Sort-Object parsed -Descending | Select-Object -First 1
    $plan = @(foreach ($candidate in $candidates) {
        $rule = $candidate.rule
        $pre = if ($rule.prerelease -is [string]) { $candidate.preview -or ($stable -and $candidate.parsed -gt $stable.parsed) } else { $rule.prerelease }
        if ($candidate.parsed.PreReleaseLabel -and -not $pre) { throw 'A semantic prerelease needs prerelease: true or auto in its branch rule.' }
        $suffix = Get-PreviewSuffix ([bool]$pre) $candidate.parsed.PreReleaseLabel $candidate.previewCapture
        $values = @{ version = $candidate.version; major = $candidate.parsed.Major; minor = $candidate.parsed.Minor; patch = $candidate.parsed.Patch; branch = $candidate.branch; previewSuffix = $suffix }
        $tag = Expand-ReleaseText $rule.tag $values
        if ($tag -match '[\s\x00-\x1f~^:?*\[\\]' -or $tag -match '\.\.|@\{|//|^/|(?:^|/)\.|\.lock(?:/|$)|[/.]$' -or $tag -in @('@', '') -or $tag.StartsWith('-')) { throw "Invalid release tag: $tag" }
        if ($Config.managedTags -and -not (New-ReleaseRegex $Config.managedTags).IsMatch($tag)) { throw "Tag $tag is outside release.managedTags. Update the cleanup pattern with your branch rules." }
        $sortParsed = $candidate.sortParsed
        if ($pre -and -not $sortParsed.PreReleaseLabel) {
            $sortSuffix = if ($tag -match '-(alpha|beta|rc|pre)$') { "-$($Matches[1].ToLowerInvariant())" } elseif ($candidate.branch -match '^(?i:alpha|beta|rc)$') { "-$($candidate.branch.ToLowerInvariant())" } else { $suffix }
            $baseVer = "$($candidate.parsed.Major).$($candidate.parsed.Minor).$($candidate.parsed.Patch)"
            $synthesized = $null
            if ($sortSuffix -and [System.Management.Automation.SemanticVersion]::TryParse("$baseVer$sortSuffix", [ref] $synthesized)) {
                $sortParsed = $synthesized
            }
        }
        [pscustomobject]@{ branch = $candidate.branch; sha = $candidate.sha; version = $candidate.version; tag = $tag; prerelease = [bool]$pre; latest = ($rule.latest -is [bool] -and $rule.latest); automaticLatest = ($rule.latest -is [string]); parsed = $candidate.parsed; sortParsed = $sortParsed }
    })
    $plan = @($plan | Group-Object -CaseSensitive tag | ForEach-Object { $_.Group | Sort-Object @{Expression='latest';Descending=$true}, @{Expression='sortParsed';Descending=$true}, branch | Select-Object -First 1 })
    if (@($plan | Where-Object latest).Count -gt 1) { throw 'Only one active release may set latest to true.' }
    if (@($plan | Where-Object { $_.latest -and $_.prerelease }).Count) { throw 'A preview cannot be the latest stable release.' }
    if (-not ($plan | Where-Object latest)) {
        $latest = $plan | Where-Object { $_.automaticLatest -and -not $_.prerelease } | Sort-Object sortParsed -Descending | Select-Object -First 1
        if ($latest) { $latest.latest = $true }
    }
    $plan | Sort-Object sortParsed, branch | Select-Object branch, sha, version, tag, prerelease, latest
}

function Get-ReleaseAssets([string] $Directory, $Config) {
    $assets = @(Get-ChildItem -LiteralPath $Directory -File | Where-Object {
        $file = $_
        $file.Extension -ine '.sha256' -and @($Config.assets | Where-Object { $file.Name -like $_ }).Count -gt 0
    } | Sort-Object Name)
    if (-not $assets.Count) { throw 'No release assets match release.assets.' }
    foreach ($asset in $assets) {
        if ($asset.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Release assets cannot be links: $($asset.Name)" }
        if ($asset.Name.Contains('#')) { throw "Rename release asset $($asset.Name): GitHub CLI treats # as an asset label." }
        if ($asset.Extension -in @('.zip', '.exe') -or (Test-Path -LiteralPath "$($asset.FullName).sha256")) { Assert-ReleaseChecksum $asset.FullName }
    }
    $assets.FullName
}

function Assert-ReleaseChecksum([string] $Path) {
    $expected = ((Get-Content -LiteralPath "$Path.sha256" -Raw).Trim() -split '\s+')[0]
    if ($expected -notmatch '^[0-9a-fA-F]{64}$' -or (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ine $expected) { throw 'Release checksum mismatch.' }
}

function Get-CheckedArchiveVersion([string] $Archive, [string[]] $ManifestNames = @('YMB/release-manifest.json', 'release-manifest.json')) {
    Assert-ReleaseChecksum $Archive
    $zip = [IO.Compression.ZipFile]::OpenRead($Archive)
    try {
        $entry = $null
        foreach ($name in $ManifestNames) {
            foreach ($candidate in @($name, "./$name")) {
                $entry = $zip.GetEntry($candidate)
                if ($entry) { break }
            }
            if ($entry) { break }
        }
        if (-not $entry -or $entry.Length -gt 16MB) { throw 'Missing or oversized package manifest.' }
        $reader = [IO.StreamReader]::new($entry.Open())
        try { $version = ($reader.ReadToEnd() | ConvertFrom-Json).version } finally { $reader.Dispose() }
    } finally { $zip.Dispose() }
    if (-not $version) { throw 'The package manifest has no version.' }
    $version
}

function Assert-ReleaseVersion([string] $Actual, [string] $Expected, [bool] $Prerelease) {
    $actualVersion = [System.Management.Automation.SemanticVersion]$Actual
    $expectedVersion = [System.Management.Automation.SemanticVersion]$Expected
    if ($actualVersion.Major -ne $expectedVersion.Major -or $actualVersion.Minor -ne $expectedVersion.Minor -or $actualVersion.Patch -ne $expectedVersion.Patch -or (-not $Prerelease -and $actualVersion.PreReleaseLabel)) { throw 'The checked archive version does not match its release branch.' }
}

function Get-ReleasePresentation($Config, $Release, [string] $Version, [string[]] $Assets, [hashtable] $Values = @{}) {
    $parsed = [System.Management.Automation.SemanticVersion]$Version
    $Values.version = $Version
    $Values.major = $parsed.Major; $Values.minor = $parsed.Minor; $Values.patch = $parsed.Patch
    $Values.branch = $Release.branch; $Values.tag = $Release.tag
    $Values.previewSuffix = Get-PreviewSuffix ([bool]$Release.prerelease) $parsed.PreReleaseLabel ''
    $sums = @($Assets | ForEach-Object { "$((Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash.ToLowerInvariant())  $([IO.Path]::GetFileName($_))" })
    $Values.checksums = "SHA-256`n`n``````text`n$($sums -join "`n")`n``````"
    $title = Expand-ReleaseText $Config.title $Values
    $body = Expand-ReleaseText $Config.description $Values
    if (-not $Config.description.Contains('{{checksums}}')) { $body = "$($body.TrimEnd())`n`n$($Values.checksums)" }
    if (-not $title.Trim() -or $title -match '[\r\n\x00-\x1f]') { throw 'The rendered release title must be a nonempty single line.' }
    [pscustomobject]@{ title = $title; description = $body }
}

function Invoke-Gh {
    param([Parameter(ValueFromRemainingArguments)] [string[]] $Arguments)
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $raw = & gh @Arguments 2>&1
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prev
    }
    $stdout = [Collections.Generic.List[string]]::new()
    $stderr = [Collections.Generic.List[string]]::new()
    foreach ($item in @($raw)) {
        if ($item -is [Management.Automation.ErrorRecord]) {
            [void] $stderr.Add($item.ToString())
        } elseif ($null -ne $item) {
            [void] $stdout.Add([string]$item)
        }
    }
    if ($code) {
        $detail = ($stderr -join "`n").Trim()
        if (-not $detail) { $detail = ($stdout -join "`n").Trim() }
        $hint = ''
        if ($detail -match 'Resource not accessible by integration|HTTP 403') {
            $hint = ' If this commit modifies .github/workflows/ relative to the default branch, or a tag ruleset restricts github-actions[bot], configure a YMB_RELEASE_TOKEN secret (Contents: write + Workflows: write) or sync .github/workflows/ on the default branch.'
        }
        $message = "GitHub command failed: gh $($Arguments -join ' ')"
        if ($detail) { $message += " ($detail)" }
        throw "$message$hint"
    }
    if ($stdout.Count -eq 1) { $stdout[0] }
    elseif ($stdout.Count -gt 1) { $stdout.ToArray() }
}

function Get-GitHubItems([string] $Endpoint) {
    $pages = (Invoke-Gh api --paginate --slurp "$Endpoint`?per_page=100") | ConvertFrom-Json -NoEnumerate
    foreach ($page in $pages) { foreach ($item in $page) { $item } }
}

function Get-ReleaseCleanup([object[]] $Releases, [object[]] $Tags, [string[]] $Keep, [string[]] $Replace) {
    [pscustomobject]@{
        releases = @($Releases | Where-Object { $_.tag_name -cnotin $Keep -or $_.tag_name -cin $Replace } | ForEach-Object id)
        tags = @($Tags | Where-Object { $_.name -cnotin $Keep -or $_.name -cin $Replace } | ForEach-Object name)
    }
}

function Remove-ObsoleteReleases([string] $Repository, [string[]] $Keep, [string[]] $Replace, $Config, [string] $Prefix, [switch] $TemporaryOnly) {
    $managed = if (-not $TemporaryOnly -and $Config.managedTags) { New-ReleaseRegex $Config.managedTags }
    $escapedPrefix = [regex]::Escape($Prefix)
    $temporary = New-ReleaseRegex "^$escapedPrefix-(?:staged|previous)-[0-9a-f]+$"
    $backups = New-ReleaseRegex "^$escapedPrefix-previous-[0-9a-f]+$"
    $releases = @(Get-GitHubItems "repos/$Repository/releases")
    $publishedBackups = @($releases | Where-Object { $Config.draft -and -not $_.draft -and $backups.IsMatch($_.tag_name) } | ForEach-Object tag_name)
    $releases = @($releases | Where-Object { $_.tag_name -cnotin $publishedBackups -and ($temporary.IsMatch($_.tag_name) -or ($managed -and $managed.IsMatch($_.tag_name))) })
    $tags = @(Get-GitHubItems "repos/$Repository/tags" | Where-Object { $_.name -cnotin $publishedBackups -and ($temporary.IsMatch($_.name) -or ($managed -and $managed.IsMatch($_.name))) })
    $cleanup = Get-ReleaseCleanup $releases $tags $Keep $Replace
    foreach ($id in $cleanup.releases) {
        try { Invoke-Gh api --method DELETE "repos/$Repository/releases/$id" | Out-Null }
        catch { if ($_.Exception.Message -notmatch 'HTTP 404|Not Found') { throw } }
    }
    foreach ($tag in $cleanup.tags) {
        $escaped = [uri]::EscapeDataString($tag)
        try { Invoke-Gh api --method DELETE "repos/$Repository/git/refs/tags/$escaped" | Out-Null }
        catch { if ($_.Exception.Message -notmatch 'HTTP 404|HTTP 422|Reference does not exist|Not Found') { throw } }
    }
}

function Publish-CheckedRelease([string] $Repository, [string] $Tag, [string] $Sha, [string[]] $Assets, [string] $Title, [bool] $Prerelease, [bool] $Latest, [string] $NotesFile = '', $Config = @{}, [string] $Prefix = 'mod') {
    if (@($Assets | Where-Object { [IO.Path]::GetExtension($_) -ieq '.sha256' }).Count) { throw 'Checksum sidecars belong in local dist only. Put checksums in the release description.' }
    $draft = [bool]$Config.draft
    $old = @(Get-GitHubItems "repos/$Repository/releases" | Where-Object tag_name -CEQ $Tag)
    $publishedOld = @($old | Where-Object { -not $_.draft })
    $draftOld = @($old | Where-Object { $_.draft })
    $tags = @(Get-GitHubItems "repos/$Repository/tags")
    $reference = @($tags | Where-Object name -CEQ $Tag)

    # Updating an existing live release in-place avoids creating temporary backup git refs (which fail with HTTP 403
    # when GITHUB_TOKEN references a workflow-modifying commit) while keeping existing assets live until replaced.
    if ($publishedOld.Count -eq 1 -and -not $draft) {
        $existing = $publishedOld[0]
        $uploadArgs = @('release', 'upload', $Tag) + $Assets + @('--repo', $Repository, '--clobber')
        Invoke-Gh @uploadArgs | Out-Null
        if ($reference.Count -eq 1 -and $reference[0].commit.sha -cne $Sha) {
            $escaped = [uri]::EscapeDataString($Tag)
            Invoke-Gh api --method PATCH "repos/$Repository/git/refs/tags/$escaped" -f "sha=$Sha" -F force=true | Out-Null
        } elseif ($reference.Count -eq 0) {
            Invoke-Gh api --method POST "repos/$Repository/git/refs" -f "ref=refs/tags/$Tag" -f "sha=$Sha" | Out-Null
        }
        $editArgs = @(
            'release', 'edit', $Tag, '--repo', $Repository,
            '--title', $Title,
            '--draft=false',
            "--prerelease=$($Prerelease.ToString().ToLowerInvariant())",
            "--latest=$($Latest.ToString().ToLowerInvariant())"
        )
        if ($NotesFile) { $editArgs += @('--notes-file', $NotesFile) }
        if ($Config.discussionCategory) { $editArgs += @('--discussion-category', $Config.discussionCategory) }
        Invoke-Gh @editArgs | Out-Null
        $keepNames = @($Assets | ForEach-Object { [IO.Path]::GetFileName($_) })
        foreach ($oldAsset in @($existing.assets)) {
            if ($oldAsset -and $oldAsset.id -and $oldAsset.name -and ($oldAsset.name -cnotin $keepNames)) {
                try { Invoke-Gh api --method DELETE "repos/$Repository/releases/assets/$($oldAsset.id)" | Out-Null }
                catch { if ($_.Exception.Message -notmatch 'HTTP 404|Not Found') { throw } }
            }
        }
        foreach ($staleDraft in $draftOld) {
            try { Invoke-Gh api --method DELETE "repos/$Repository/releases/$($staleDraft.id)" | Out-Null }
            catch { if ($_.Exception.Message -notmatch 'HTTP 404|Not Found') { throw } }
        }
        return
    }

    # Creating a brand-new release (or publishing as draft): stage uploads into a draft, then promote without backup git tags.
    $staged = "$Prefix-staged-$([guid]::NewGuid().ToString('N'))"
    $arguments = @('release', 'create', $staged) + $Assets + @('--repo', $Repository, '--target', $Sha, '--title', $Title, '--draft', '--latest=false')
    if ($Prerelease) { $arguments += '--prerelease' }
    if ($NotesFile) { $arguments += @('--notes-file', $NotesFile) }
    if ($Config.generateNotes) { $arguments += '--generate-notes' }
    Invoke-Gh @arguments | Out-Null
    foreach ($staleDraft in $draftOld) {
        $draftBackup = "$Prefix-previous-$([guid]::NewGuid().ToString('N'))"
        Invoke-Gh api --method PATCH "repos/$Repository/releases/$($staleDraft.id)" -f "tag_name=$draftBackup" | Out-Null
    }
    try {
        if (-not $draft -and $reference.Count -gt 0 -and $reference[0].commit.sha -cne $Sha) {
            $escaped = [uri]::EscapeDataString($Tag)
            Invoke-Gh api --method PATCH "repos/$Repository/git/refs/tags/$escaped" -f "sha=$Sha" -F force=true | Out-Null
        }
        $promotion = @('release', 'edit', $staged, '--repo', $Repository, '--tag', $Tag, '--target', $Sha, "--draft=$($draft.ToString().ToLowerInvariant())", "--latest=$(($Latest -and -not $draft).ToString().ToLowerInvariant())")
        if (-not $draft -and $Config.discussionCategory) { $promotion += @('--discussion-category', $Config.discussionCategory) }
        Invoke-Gh @promotion | Out-Null
    } catch {
        # Best-effort cleanup of the unpublished staged draft so failed runs don't leak drafts.
        try {
            $leaked = @(Get-GitHubItems "repos/$Repository/releases" | Where-Object { $_.draft -and $_.tag_name -ceq $staged })
            foreach ($d in $leaked) { Invoke-Gh api --method DELETE "repos/$Repository/releases/$($d.id)" | Out-Null }
        } catch {}
        throw "Release promotion failed. The previous release remains untouched when one existed. $($_.Exception.Message)"
    }
}
