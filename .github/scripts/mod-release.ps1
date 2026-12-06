#Requires -Version 7.0
$ErrorActionPreference = 'Stop'

. "$PSScriptRoot/release-config.ps1"

function Assert-HttpsArchiveUrl([string] $Url) {
    $address = $null
    if ($Url.Length -gt 16384 -or -not [uri]::TryCreate($Url, [UriKind]::Absolute, [ref] $address) -or $address.Scheme -cne 'https' -or $address.Fragment) { throw 'Dependency downloads require a direct HTTPS archive URL.' }
}

function Receive-Archive([string] $Url, [string] $Destination) {
    Assert-HttpsArchiveUrl $Url
    $curl = if ($IsWindows) { "$env:SystemRoot/System32/curl.exe" } else { 'curl' }
    & $curl --fail --location --silent --show-error --retry 3 --connect-timeout 20 --max-time 600 --max-filesize 1073741824 --proto '=https' --proto-redir '=https' --output $Destination $Url
    if ($LASTEXITCODE) { throw "Could not download archive: $($Url.Split('?')[0])" }
}

function Install-YamlModule {
    if (Get-Module -ListAvailable -Name powershell-yaml | Where-Object { $_.Version -eq [version]'0.4.12' }) { return }
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        try {
            Install-Module powershell-yaml -RequiredVersion 0.4.12 -Scope CurrentUser -Repository PSGallery -Force -ErrorAction Stop
            return
        } catch {
            if ($attempt -eq 3) { throw }
            Start-Sleep -Seconds (5 * $attempt)
        }
    }
}

function Import-YamlModule {
    Import-Module powershell-yaml -RequiredVersion 0.4.12 -ErrorAction Stop
}

function Expand-CheckedZip([string] $Archive, [string] $Destination) {
    $prefix = [IO.Path]::GetFullPath($Destination).TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar
    $zip = [IO.Compression.ZipFile]::OpenRead($Archive)
    try {
        $names = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        $spellings = [Collections.Generic.Dictionary[string,string]]::new([StringComparer]::OrdinalIgnoreCase)
        $bytes = 0L
        if ($zip.Entries.Count -gt 200000) { throw 'The archive contains too many entries.' }
        foreach ($entry in $zip.Entries) {
            $name = $entry.FullName.Replace('\', '/').TrimEnd('/')
            $parts = $name.Split('/')
            if (-not $name -or @($parts | Where-Object { $_ -in @('', '.', '..') -or $_.IndexOfAny([IO.Path]::GetInvalidFileNameChars()) -ge 0 -or $_ -match '[. ]$|^(?i:CON|CONIN\$|CONOUT\$|PRN|AUX|NUL|COM[0-9¹²³]|LPT[0-9¹²³])(?:\.|$)' }).Count) { throw 'Unsafe archive path.' }
            $parent = ''
            foreach ($part in $parts) {
                $parent += "/$part"
                $existing = $null
                if ($spellings.TryGetValue($parent, [ref] $existing) -and $existing -cne $parent) { throw 'Aliased archive directory.' }
                $spellings[$parent] = $parent
            }
            $target = [IO.Path]::GetFullPath((Join-Path $Destination $name))
            if (-not $target.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase) -or -not $names.Add($target) -or (($entry.ExternalAttributes -shr 16) -band 0xF000) -eq 0xA000 -or ($entry.ExternalAttributes -band 0x400)) { throw 'Aliased or linked archive path.' }
            $bytes += $entry.Length
            if ($bytes -gt 1GB) { throw 'The archive exceeds the 1 GiB extraction limit.' }
        }
    } finally { $zip.Dispose() }
    [IO.Compression.ZipFile]::ExtractToDirectory($Archive, $Destination)
}

function Expand-ModArchive([string] $Archive, [string] $Destination) {
    Expand-CheckedZip $Archive $Destination
    $roots = @(Get-ChildItem -LiteralPath $Destination -Force)
    if ($roots.Count -ne 1 -or -not $roots[0].PSIsContainer -or $roots[0].Name -cnotmatch '^[A-Za-z0-9][A-Za-z0-9_.-]*$') { throw 'A dependency archive must contain one project folder.' }
    $root = $roots[0].FullName
    $manifestPath = Join-Path $root 'package-manifest.json'
    if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
        throw "Dependency '$($roots[0].Name)' has no package manifest. Rebuild and publish it with current YMB, then rerun this workflow."
    }
    if ((Get-Item -LiteralPath $manifestPath).Length -gt 16MB) { throw "Dependency '$($roots[0].Name)' has a package manifest larger than 16 MiB. Reduce its packaged files, then rebuild and publish it." }
    $manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json -AsHashtable
    if (-not $manifest.files -or $manifest.files -isnot [Collections.IDictionary]) { throw 'The dependency manifest has no checksums.' }
    $files = @(Get-ChildItem -LiteralPath $root -Recurse -Force -File | Where-Object FullName -CNE $manifestPath)
    if ($files.Count -ne $manifest.files.Count) { throw 'Dependency archive files differ from its manifest.' }
    foreach ($file in $files) {
        $relative = [IO.Path]::GetRelativePath($root, $file.FullName).Replace('\', '/')
        $digest = $manifest.files[$relative]
        if ($relative -cnotin $manifest.files.Keys -or $digest -notmatch '^[0-9a-fA-F]{64}$' -or (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash -ine $digest) { throw "Dependency checksum mismatch: $relative" }
    }
    $root
}

function Get-ModProjects([string] $Project, [string] $Work, [switch] $PreferPrerelease) {
    Import-YamlModule
    [IO.Directory]::CreateDirectory($Work) | Out-Null
    $projects = [Collections.Generic.List[object]]::new()
    $active = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $ids = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $folders = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $done = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $mods = Split-Path -Parent $Project
    function Visit-Project([string] $Root) {
        $configPath = Join-Path $Root 'config/ymb.mod.yaml'
        if ((Get-Item -LiteralPath $configPath).Length -gt 16MB) { throw 'Mod configuration exceeds the 16 MiB limit.' }
        $config = ConvertFrom-Yaml (Get-Content -LiteralPath $configPath -Raw)
        $name = Split-Path -Leaf $Root
        if ($config -isnot [Collections.IDictionary] -or $config.id -isnot [string] -or -not $config.id) { throw 'A project must declare its id in config/ymb.mod.yaml.' }
        if (-not $active.Add($config.id)) { throw 'Download dependencies contain a cycle.' }
        if (-not $ids.Add($config.id) -or -not $folders.Add($name)) { throw 'Different dependency URLs name the same project id or folder.' }
        if ($ids.Count -gt 64) { throw 'A release may contain at most 64 projects.' }
        if ($null -ne $config.dependencies -and $config.dependencies -isnot [Collections.IList]) { throw 'dependencies must be a list of archive URLs.' }
        foreach ($dependency in $config.dependencies) {
            if ($dependency.url -isnot [string]) { throw 'Each dependency needs a direct HTTPS archive URL.' }
            Assert-HttpsArchiveUrl $dependency.url
            $prereleaseUrl = $null
            if ($null -ne $dependency.prereleaseUrl) {
                if ($dependency.prereleaseUrl -isnot [string]) { throw 'Dependency prereleaseUrl must be a direct HTTPS archive URL.' }
                Assert-HttpsArchiveUrl $dependency.prereleaseUrl
                $prereleaseUrl = $dependency.prereleaseUrl
            }
            if ($done.Contains($dependency.url)) { continue }
            $source = $null
            if ($PreferPrerelease -and $prereleaseUrl -and $prereleaseUrl -cne $dependency.url) {
                $preAttempt = Join-Path $Work ([guid]::NewGuid().ToString('N'))
                [IO.Directory]::CreateDirectory($preAttempt) | Out-Null
                $preArchive = Join-Path $preAttempt 'project.zip'
                try {
                    Receive-Archive $prereleaseUrl $preArchive
                    $source = Expand-ModArchive $preArchive (Join-Path $preAttempt 'unpacked')
                    Write-Host "Using prerelease dependency '$($prereleaseUrl.Split('?')[0])'."
                } catch {
                    Write-Host "Prerelease dependency '$($prereleaseUrl.Split('?')[0])' unavailable ($($_.Exception.Message)); falling back to stable URL."
                    $source = $null
                }
            }
            if (-not $source) {
                $attempt = Join-Path $Work ([guid]::NewGuid().ToString('N'))
                [IO.Directory]::CreateDirectory($attempt) | Out-Null
                $archive = Join-Path $attempt 'project.zip'
                Receive-Archive $dependency.url $archive
                try { $source = Expand-ModArchive $archive (Join-Path $attempt 'unpacked') }
                catch { throw "Could not prepare dependency '$($dependency.url.Split('?')[0])': $($_.Exception.Message)" }
            }
            Visit-Project $source
            $destination = Join-Path $mods (Split-Path -Leaf $source)
            if (Test-Path -LiteralPath $destination) { throw "A dependency would overwrite an existing project: $destination" }
            Copy-Item -LiteralPath $source -Destination $destination -Recurse
            $projects[-1].root = $destination
            [void] $done.Add($dependency.url)
        }
        [void] $active.Remove($config.id)
        $projects.Add([pscustomobject]@{ name = $name; root = $Root })
    }
    Visit-Project ([IO.Path]::GetFullPath($Project))
    $projects.ToArray()
}

function Get-ModReleaseConfig([string] $Project) {
    Import-YamlModule
    $mod = ConvertFrom-Yaml (Get-Content -LiteralPath (Join-Path $Project 'config/ymb.mod.yaml') -Raw)
    $overrides = @{}
    if ($mod -is [Collections.IDictionary] -and $null -ne $mod.release) {
        if ($mod.release -isnot [Collections.IDictionary]) { throw 'release must be a mapping in config/ymb.mod.yaml.' }
        foreach ($key in $mod.release.Keys) {
            if ($key -cnotin @('version', 'url', 'prereleaseUrl', 'include')) { $overrides[$key] = $mod.release[$key] }
        }
    }
    Read-ReleaseConfig (Join-Path $PSScriptRoot 'mod-release-defaults.json') $overrides
}

function Get-RepositoryModReleasePlan([string] $Repository, $Config) {
    Import-YamlModule
    $branches = @(foreach ($branch in (Get-GitHubItems "repos/$Repository/branches")) {
        if (-not (Get-ReleaseBranch $branch.name $Config)) { continue }
        $rootEntries = @(Invoke-Gh api "repos/$Repository/contents?ref=$($branch.commit.sha)" | ConvertFrom-Json)
        if (-not @($rootEntries | Where-Object { $_.name -ceq 'config' -and $_.type -ceq 'dir' }).Count) { continue }
        $configEntries = @(Invoke-Gh api "repos/$Repository/contents/config?ref=$($branch.commit.sha)" | ConvertFrom-Json)
        if (-not @($configEntries | Where-Object { $_.name -ceq 'ymb.mod.yaml' -and $_.type -ceq 'file' }).Count) { continue }
        $file = Invoke-Gh api "repos/$Repository/contents/config/ymb.mod.yaml?ref=$($branch.commit.sha)" | ConvertFrom-Json
        $mod = ConvertFrom-Yaml ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($file.content)))
        $version = if ($mod -is [Collections.IDictionary] -and $mod.release -is [Collections.IDictionary] -and $mod.release.version) { [string]$mod.release.version } else { '' }
        [pscustomobject]@{ name = $branch.name; commit = $branch.commit; version = $version }
    })
    Get-ReleasePlan $branches $Config
}

function Set-ModReleaseChannel([string] $Project, [string] $Repository, [string] $Tag, [bool] $Latest = ($Tag -ceq 'stable'), [bool] $Prerelease = (-not $Latest -and (Test-PreviewTag $Tag))) {
    Import-YamlModule
    $path = Join-Path $Project 'config/ymb.mod.yaml'
    $source = [IO.File]::ReadAllText($path)
    $mod = ConvertFrom-Yaml $source
    $base = "https://github.com/$Repository/releases"
    $targetField = 'url'
    $url = $null
    if ($Prerelease -and $mod -is [Collections.IDictionary] -and $mod.release -is [Collections.IDictionary] -and $mod.release.prereleaseUrl -is [string] -and $mod.release.prereleaseUrl.Trim()) {
        # Keep authored stable release.url as fallback; if release.prereleaseUrl points to this same repo,
        # align its tag with the active prerelease channel (e.g. beta vs preview); otherwise keep custom URL verbatim.
        $targetField = 'prereleaseUrl'
        $url = $mod.release.prereleaseUrl
    } elseif ($mod -is [Collections.IDictionary] -and $mod.release -is [Collections.IDictionary]) {
        $url = $mod.release.url
    }
    if (-not $url -or -not $url.StartsWith("$base/", [StringComparison]::OrdinalIgnoreCase)) { return }
    $destination = if ($Latest -and $targetField -ceq 'url') { "$base/latest/download/" } else { "$base/download/$([uri]::EscapeDataString($Tag))/" }
    $updatedUrl = $destination + [uri]::EscapeDataString([uri]::UnescapeDataString(([uri]$url).AbsolutePath.Split('/')[-1]))
    if ($url -ceq $updatedUrl) { return }
    # Only the targeted release field changes; other release fields and dependency URLs keep their authored channels.
    if ($source.TrimStart().StartsWith('{')) {
        $mod.release[$targetField] = $updatedUrl
        $updated = $mod | ConvertTo-Json -Depth 100
    } else {
        $escapedUrl = [regex]::Escape($url)
        $escapedField = [regex]::Escape($targetField)
        $updated = [regex]::Replace($source, '(?ms)(^release:[ \t]*(?:#[^\r\n]*)?\r?\n)(.*?)(?=^[A-Za-z_][A-Za-z0-9_-]*:|\z)', [Text.RegularExpressions.MatchEvaluator] {
            param($match)
            $body = [regex]::Replace($match.Groups[2].Value, "(?m)^([ \t]*$escapedField\s*:\s*['""]?)$escapedUrl(['""]?[ \t]*(?:#[^\r\n]*)?\r?)$", {
                param($fieldMatch)
                $fieldMatch.Groups[1].Value + $updatedUrl + $fieldMatch.Groups[2].Value
            })
            $match.Groups[1].Value + $body
        })
        if ($source -ceq $updated) {
            $mod.release[$targetField] = $updatedUrl
            $updated = ConvertTo-Yaml $mod
        }
    }
    if ($source -cne $updated) { [IO.File]::WriteAllText($path, $updated, [Text.UTF8Encoding]::new($false)) }
}

function Get-ModReleasePresentation([string] $Project, $Config, $Release, [string] $Version, [string[]] $Assets, [string] $Name = '') {
    Import-YamlModule
    $mod = ConvertFrom-Yaml (Get-Content -LiteralPath (Join-Path $Project 'config/ymb.mod.yaml') -Raw)
    if (-not $Name) { $Name = Split-Path -Leaf ([IO.Path]::GetFullPath($Project).TrimEnd('\', '/')) }
    $installer = @($Assets | Where-Object { [IO.Path]::GetFileName($_) -ceq "Deploy-$name.exe" }).Count -gt 0
    $manual = "extract $name-config.zip into YMB/mods/. Open YMB/YMB.exe, select this project, then build and sync."
    $instructions = if ($installer) {
        "For automatic setup, save Deploy-$name.exe beside GameData and CommonData in a WARNO mod folder and run it. Or, with YMB already installed, $manual"
    } else { "With YMB installed, $manual" }
    $instructions += ' After setup, run GenerateMod.bat and enable the mod in WARNO.'
    if ($installer) { $instructions += ' Before an installer update, back up settings, identities, source edits, and other projects outside YMB.' }
    Get-ReleasePresentation $Config $Release $Version $Assets @{ modName = $mod.name; modDescription = $mod.description; project = $name; instructions = $instructions }
}

function Publish-ModRelease([string] $Project, [string] $Directory, [string] $Repository, [string] $Branch, [string] $Sha, [bool] $Deleted = $false, [string] $Name = '') {
    # Removing a source branch must not break published download URLs.
    if ($Deleted) { return }
    $config = Get-ModReleaseConfig $Project
    if (-not (Get-ReleaseBranch $Branch $config)) { return }
    $plan = @(Get-RepositoryModReleasePlan $Repository $config)
    $release = @($plan | Where-Object branch -CEQ $Branch)
    if ($release.Count -ne 1 -or $release[0].sha -cne $Sha) { throw 'The release branch changed while artifacts were being checked. Run the workflow again.' }
    $release = $release[0]
    if (-not $Name) { $Name = Split-Path -Leaf ([IO.Path]::GetFullPath($Project).TrimEnd('\', '/')) }
    $archive = Join-Path $Directory "$name-config.zip"
    $version = Get-CheckedArchiveVersion $archive "$name/package-manifest.json"
    $mod = ConvertFrom-Yaml (Get-Content -LiteralPath (Join-Path $Project 'config/ymb.mod.yaml') -Raw)
    if ($version -cne [string]$mod.release.version) { throw 'The checked archive version differs from config/ymb.mod.yaml.' }
    Assert-ReleaseVersion $version $release.version $release.prerelease
    $assets = @(Get-ReleaseAssets $Directory $config)
    if ($archive -notin $assets) { throw 'release.assets must include the checked config archive.' }
    $presentation = Get-ModReleasePresentation $Project $config $release $version $assets $Name
    $channel = 'mod-' + [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($release.tag))).ToLowerInvariant()
    $notes = [IO.Path]::GetTempFileName()
    try {
        [IO.File]::WriteAllText($notes, $presentation.description, [Text.UTF8Encoding]::new($false))
        Publish-CheckedRelease $Repository $release.tag $Sha $assets $presentation.title $release.prerelease $release.latest $notes $config $channel
    } finally { Remove-Item -LiteralPath $notes -Force }
    Remove-ObsoleteReleases $Repository @($release.tag) @() $config $channel -TemporaryOnly
}

function Get-CompatibleBuilder([object[]] $Projects, [string] $Destination, [string] $Work, [switch] $PreferPrerelease) {
    $PSNativeCommandUseErrorActionPreference = $false
    Import-YamlModule
    $requirements = [Collections.Generic.List[string]]::new()
    $wantPre = $PreferPrerelease.IsPresent
    foreach ($project in $Projects) {
        $mod = ConvertFrom-Yaml (Get-Content -LiteralPath (Join-Path $project.root 'config/ymb.mod.yaml') -Raw)
        if ($mod -is [Collections.IDictionary]) {
            if ($mod.requires -is [string] -and $mod.requires.Trim()) {
                $requirements.Add($mod.requires.Trim())
                if (Test-RequirementAllowsPrerelease $mod.requires) { $wantPre = $true }
            }
            if ($mod.release -is [Collections.IDictionary]) {
                $parsedRelVer = $null
                if ($mod.release.version -is [string] -and [System.Management.Automation.SemanticVersion]::TryParse($mod.release.version, [ref] $parsedRelVer) -and $parsedRelVer.PreReleaseLabel) {
                    $wantPre = $true
                }
                if ($mod.release.url -is [string] -and $mod.release.url -match '/releases/download/([^/?#]+)/') {
                    if (Test-PreviewTag ([uri]::UnescapeDataString($Matches[1]))) { $wantPre = $true }
                }
            }
        }
    }
    $tags = @(Get-GitHubItems 'repos/Yokaiste/YMB/tags')
    $releases = @(Get-GitHubItems 'repos/Yokaiste/YMB/releases')
    $candidates = @(Resolve-MatchingYmbReleases $releases $tags $requirements.ToArray() $wantPre)
    foreach ($candidate in $candidates) {
        $asset = $candidate.asset
        $attempt = [guid]::NewGuid().ToString('N')
        $archive = Join-Path $Work "YMB-$attempt.zip"
        Receive-Archive $asset.browser_download_url $archive
        if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ine $asset.digest.Substring(7)) { throw 'YMB checksum mismatch.' }
        $unpacked = Join-Path $Work "portable-$attempt"
        Expand-CheckedZip $archive $unpacked
        $portable = $unpacked
        if (-not (Test-Path -LiteralPath (Join-Path $portable 'release-manifest.json') -PathType Leaf)) {
            $portable = Join-Path $unpacked 'YMB'
            if (-not (Test-Path -LiteralPath (Join-Path $portable 'release-manifest.json') -PathType Leaf) -or @(Get-ChildItem -LiteralPath $unpacked -Force).Count -ne 1) { continue }
        }
        $manifestPath = Join-Path $portable 'release-manifest.json'
        if ((Get-Item -LiteralPath $manifestPath).Length -gt 16MB) { throw 'Oversized YMB release manifest.' }
        $manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
        if ([System.Management.Automation.SemanticVersion] $manifest.version -ne $candidate.version) { throw 'The YMB archive version differs from its release asset name.' }
        $fixture = Join-Path $Work "builder-$attempt"
        foreach ($name in @('GameData', 'CommonData')) { [IO.Directory]::CreateDirectory((Join-Path $fixture $name)) | Out-Null }
        $probe = Join-Path $fixture 'YMB'
        [IO.Directory]::CreateDirectory($probe) | Out-Null
        Get-ChildItem -LiteralPath $portable -Force | Copy-Item -Destination $probe -Recurse -Force
        foreach ($project in $Projects) {
            $config = Join-Path $probe "mods/$($project.name)/config"
            [IO.Directory]::CreateDirectory($config) | Out-Null
            Copy-Item -LiteralPath (Join-Path $project.root 'config/ymb.mod.yaml') -Destination $config
        }
        # The candidate's own parser checks its version against requires, without running generators.
        $output = & (Join-Path $probe 'YMB.exe') list --ymb-path $probe --json
        $parsedList = $null
        try { $parsedList = ($output -join "`n") | ConvertFrom-Json } catch {}
        if ($LASTEXITCODE -eq 0 -and $parsedList -and $parsedList.status -eq 'ok') {
            [IO.Directory]::CreateDirectory($Destination) | Out-Null
            Get-ChildItem -LiteralPath $portable -Force | Copy-Item -Destination $Destination -Recurse -Force
            Write-Host "Using supported YMB $($candidate.version) ($($candidate.tag))."
            return $archive
        }
        Write-Host "Skipping YMB $($candidate.version) ($($candidate.tag)): rejected project configuration (exit=$LASTEXITCODE)."
    }
    throw 'No matching YMB release supports these projects. Review requires in config/ymb.mod.yaml. Visit https://github.com/Yokaiste/YMB for releases and setup instructions.'
}
