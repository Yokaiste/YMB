$ErrorActionPreference = 'Stop'
$devRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$before = @(Get-ChildItem -LiteralPath (Join-Path $devRoot '.ymb') -Filter 'dev-*.exe' -ErrorAction SilentlyContinue | ForEach-Object FullName)

function Invoke-ProcessFixture([string]$FileName, [string]$Arguments, [string]$InputText = '', [string]$Directory = $devRoot) {
    $process = [Diagnostics.Process]::new()
    $process.StartInfo.FileName = $FileName
    $process.StartInfo.Arguments = $Arguments
    $process.StartInfo.WorkingDirectory = $Directory
    $process.StartInfo.UseShellExecute = $false
    $process.StartInfo.RedirectStandardInput = $true
    $process.StartInfo.RedirectStandardOutput = $true
    $process.StartInfo.RedirectStandardError = $true
    $process.StartInfo.StandardOutputEncoding = [Text.Encoding]::UTF8
    $process.StartInfo.StandardErrorEncoding = [Text.Encoding]::UTF8
    try {
        [void]$process.Start()
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        if ($InputText) { $process.StandardInput.Write($InputText) }
        $process.StandardInput.Close()
        if (-not $process.WaitForExit(300000)) {
            try { & "$env:SystemRoot\System32\taskkill.exe" /PID $process.Id /T /F 2>$null | Out-Null } catch {}
            try { $process.Kill() } catch {}
            throw 'Development fixture did not finish.'
        }
        $out = $stdout.GetAwaiter().GetResult()
        $err = $stderr.GetAwaiter().GetResult()
        [pscustomobject]@{ Code = $process.ExitCode; Output = $out + $err; Stderr = $err }
    } finally { $process.Dispose() }
}

function Invoke-DevBatch([string]$Arguments, [string]$InputText = '', [string]$Directory = $devRoot) {
    Invoke-ProcessFixture $env:ComSpec ('/d /c ""' + (Join-Path $devRoot 'Dev.bat') + '" ' + $Arguments + '"') $InputText $Directory
}

# Real Dev.bat bootstrap checks (builds xtask once, verifies stderr banner & temp exe cleanup).
$unknown = Invoke-DevBatch unknown
if ($unknown.Code -ne 2 -or $unknown.Output -notmatch '\[E2\]') { throw "Unknown commands must retain the shared diagnostic and exit code: $($unknown.Output)" }
if ($unknown.Stderr -notmatch '^Starting YMB development\.\.\.\r?\n') { throw 'Dev.bat must show a startup status on stderr before Cargo runs.' }
$help = Invoke-DevBatch help '' ([IO.Path]::GetTempPath())
if ($help.Code -ne 0 -or $help.Output -notmatch 'Development commands' -or $help.Output -notmatch 'dist/YMB.exe') { throw "Development help must work outside the checkout: $($help.Output)" }

$remaining = @(Get-ChildItem -LiteralPath (Join-Path $devRoot '.ymb') -Filter 'dev-*.exe' -ErrorAction SilentlyContinue | Where-Object FullName -NotIn $before)
if ($remaining.Count) { throw 'Development launchers must remove their temporary executable.' }

# Fast CLI & interactive fallback checks directly against the compiled xtask binary.
$xtask = Join-Path $devRoot '.ymb/dev-target/debug/xtask.exe'
if (-not (Test-Path -LiteralPath $xtask -PathType Leaf)) {
    $xtask = Join-Path $devRoot '.ymb/target/debug/xtask.exe'
}
if (-not (Test-Path -LiteralPath $xtask -PathType Leaf)) { throw "Expected compiled xtask binary at $xtask" }
function Invoke-DevFast([string]$Arguments, [string]$InputText = '') {
    $args = if ($Arguments) { "dev $Arguments" } else { 'dev' }
    Invoke-ProcessFixture $xtask $args $InputText $devRoot
}

$menu = Invoke-DevFast '' "unknown`r`n`r`nexit`r`n"
if ($menu.Code -ne 0 -or [regex]::Matches($menu.Output, '(?m)^  YMB development\r?$').Count -lt 2) { throw "The menu must return after a failed command: $($menu.Output)" }
if ($menu.Output -match '\x1b\[') { throw 'Redirected development output must not contain terminal decoration.' }
$clean = Invoke-DevFast clean
if ($clean.Code -ne 2 -or $clean.Output -notmatch '\[E1\]') { throw 'Unattended cleanup must require -Yes before starting work.' }
$invalid = Invoke-DevFast 'build extra'
if ($invalid.Code -ne 2 -or $invalid.Output -notmatch '\[E1\]') { throw 'Invalid arguments must reach the shared parser before work starts.' }
foreach ($arguments in @('--help', '-help', 'help -Yes', 'help -y', 'bu --he', '--ye HELP')) {
    $result = Invoke-DevFast $arguments
    if ($result.Code -ne 0 -or $result.Output -notmatch 'Development commands') { throw "Argument forwarding failed: $arguments" }
}
$batchHelp = Invoke-DevBatch '--help'
if ($batchHelp.Code -ne 0 -or $batchHelp.Output -notmatch 'Development commands') { throw "Dev.bat flag forwarding failed: $($batchHelp.Output)" }
$typo = Invoke-DevFast 'build --yess'
if ($typo.Code -ne 2 -or $typo.Output -notmatch "Did you mean '--yes'") { throw 'Unknown development options must suggest the available matching flag.' }

# Verify every production message code is documented in docs/references/message-codes.md.
$dictionary = [IO.File]::ReadAllText((Join-Path $devRoot 'docs/references/message-codes.md'))
$sources = @(Get-ChildItem -LiteralPath (Join-Path $devRoot 'src') -Recurse -Filter '*.rs' -File |
    Where-Object { $_.FullName -notmatch '[\\/](?:tests|integration)[\\/]|tests\.rs$' }) +
    @(Get-Item -LiteralPath (Join-Path $PSScriptRoot 'dev-launch.ps1'))
function Strip-CfgTestItems([string] $Text) {
    $sb = [Text.StringBuilder]::new($Text.Length)
    $i = 0; $len = $Text.Length
    while ($i -lt $len) {
        $idx = $Text.IndexOf('#[cfg(test)]', $i, [StringComparison]::Ordinal)
        if ($idx -lt 0) { [void]$sb.Append($Text, $i, $len - $i); break }
        [void]$sb.Append($Text, $i, $idx - $i)
        $j = $idx + '#[cfg(test)]'.Length
        # Skip any stacked attributes/whitespace before the guarded item.
        while ($j -lt $len) {
            if ([char]::IsWhiteSpace($Text[$j])) { $j++; continue }
            if ($Text[$j] -eq '#' -and $j + 1 -lt $len -and $Text[$j + 1] -eq '[') {
                $d = 0; while ($j -lt $len) { if ($Text[$j] -eq '[') { $d++ } elseif ($Text[$j] -eq ']') { $d--; if ($d -eq 0) { $j++; break } }; $j++ }
                continue
            }
            break
        }
        # Skip the guarded item up to its matching closing brace or terminating semicolon.
        $depth = 0; $inStr = $false
        while ($j -lt $len) {
            $ch = $Text[$j]
            if ($inStr) {
                if ($ch -eq '\' -and $j + 1 -lt $len) { $j += 2; continue }
                if ($ch -eq '"') { $inStr = $false }
                $j++; continue
            }
            if ($ch -eq '"') { $inStr = $true; $j++; continue }
            if ($ch -eq '{') { $depth++; $j++; continue }
            if ($ch -eq '}') { $depth--; $j++; if ($depth -le 0) { break }; continue }
            if ($depth -eq 0 -and ($ch -eq ';' -or $ch -eq ',')) { $j++; break }
            $j++
        }
        $i = $j
    }
    $sb.ToString()
}
foreach ($source in $sources) {
    $content = Strip-CfgTestItems ([IO.File]::ReadAllText($source.FullName))
    foreach ($match in [regex]::Matches($content, '(?:"|\[)([EWI][0-9]+)(?:"|\])')) {
        if (-not $dictionary.Contains("| $($match.Groups[1].Value) |")) { throw "Undocumented message code $($match.Value) in $($source.FullName)" }
    }
}
$global:LASTEXITCODE = 0
Write-Host 'Shared development frontend checks passed.'
