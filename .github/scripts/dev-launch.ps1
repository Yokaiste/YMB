$ErrorActionPreference = 'Stop'
$devRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$ymbDir = Join-Path $devRoot '.ymb'
$devTarget = Join-Path $ymbDir 'dev-target'
$staleDir = Join-Path $ymbDir 'stale'
$runtime = Join-Path $ymbDir "dev-$([guid]::NewGuid()).exe"
$code = 1
$encoding = $null
$encodingSaved = $false
$devMessages = $null
$launched = $false

function Test-InteractiveConsole {
    try {
        if ($env:CI -or $env:GITHUB_ACTIONS) { return $false }
        return (-not [Console]::IsInputRedirected) -and (-not [Console]::IsErrorRedirected)
    } catch { return $false }
}

function Parse-SemverTriple([string] $Text) {
    if ($Text -match '(\d+)\.(\d+)\.(\d+)') {
        return [version]::new([int]$Matches[1], [int]$Matches[2], [int]$Matches[3])
    }
    return $null
}

function Get-RequiredRustVersion([string] $Root) {
    $manifest = Get-Content -LiteralPath (Join-Path $Root 'Cargo.toml') -Raw -Encoding UTF8
    if ($manifest -match '(?m)^\s*rust-version\s*=\s*"([^"]+)"') { return $Matches[1].Trim() }
    return '1.85.0'
}

function Invoke-NativeQuiet([string] $FilePath, [string[]] $Arguments) {
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $out = & $FilePath @Arguments 2>&1
        $rc = $LASTEXITCODE
        return [pscustomobject]@{ Code = $rc; Lines = @($out | ForEach-Object { $_.ToString() }) }
    } catch {
        return [pscustomobject]@{ Code = 1; Lines = @($_.Exception.Message) }
    } finally {
        $ErrorActionPreference = $prev
    }
}

function Initialize-MsvcEnvironment {
    $existingLink = Get-Command 'link.exe' -ErrorAction SilentlyContinue
    $hasLib = $false
    if ($env:LIB) {
        $libDirs = @($env:LIB -split ';' | Where-Object { $_ -and (Test-Path -LiteralPath $_ -PathType Container) })
        $hasKernel = @($libDirs | Where-Object { Test-Path -LiteralPath (Join-Path $_ 'kernel32.lib') -PathType Leaf }).Count -gt 0
        $hasUcrt = @($libDirs | Where-Object { Test-Path -LiteralPath (Join-Path $_ 'libucrt.lib') -PathType Leaf }).Count -gt 0
        $hasLib = $hasKernel -and $hasUcrt
    }
    if ($existingLink -and $hasLib) { return $true }

    $msvcBin = $null
    $msvcLib = $null
    $vsRoots = [Collections.Generic.List[string]]::new()
    foreach ($pf in @(${env:ProgramFiles(x86)}, $env:ProgramFiles)) {
        if (-not $pf) { continue }
        $vswhere = Join-Path $pf 'Microsoft Visual Studio\Installer\vswhere.exe'
        if (Test-Path -LiteralPath $vswhere -PathType Leaf) {
            $res = Invoke-NativeQuiet $vswhere @('-latest', '-products', '*', '-requires', 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64', '-property', 'installationPath')
            if ($res.Code -eq 0) {
                foreach ($line in $res.Lines) {
                    $p = $line.Trim()
                    if ($p -and (Test-Path -LiteralPath $p -PathType Container)) { [void]$vsRoots.Add($p) }
                }
            }
        }
    }
    foreach ($pf in @($env:ProgramFiles, ${env:ProgramFiles(x86)})) {
        if (-not $pf) { continue }
        $vsBase = Join-Path $pf 'Microsoft Visual Studio'
        if (Test-Path -LiteralPath $vsBase -PathType Container) {
            foreach ($yearDir in (Get-ChildItem -LiteralPath $vsBase -Directory -ErrorAction SilentlyContinue | Sort-Object Name -Descending)) {
                foreach ($editionDir in (Get-ChildItem -LiteralPath $yearDir.FullName -Directory -ErrorAction SilentlyContinue)) {
                    if ($vsRoots -notcontains $editionDir.FullName) { [void]$vsRoots.Add($editionDir.FullName) }
                }
            }
        }
    }
    foreach ($vsRoot in $vsRoots) {
        $toolsRoot = Join-Path $vsRoot 'VC\Tools\MSVC'
        if (-not (Test-Path -LiteralPath $toolsRoot -PathType Container)) { continue }
        $versions = @(Get-ChildItem -LiteralPath $toolsRoot -Directory -ErrorAction SilentlyContinue | Sort-Object Name -Descending)
        foreach ($verDir in $versions) {
            $bin = Join-Path $verDir.FullName 'bin\Hostx64\x64'
            $lib = Join-Path $verDir.FullName 'lib\x64'
            if ((Test-Path -LiteralPath (Join-Path $bin 'link.exe') -PathType Leaf) -and (Test-Path -LiteralPath (Join-Path $lib 'libcmt.lib') -PathType Leaf)) {
                $msvcBin = $bin
                $msvcLib = $lib
                break
            }
        }
        if ($msvcBin) { break }
    }
    if (-not $msvcBin) { return $false }

    $sdkUm = $null
    $sdkUcrt = $null
    foreach ($pf in @(${env:ProgramFiles(x86)}, $env:ProgramFiles)) {
        if (-not $pf) { continue }
        $kitsLib = Join-Path $pf 'Windows Kits\10\Lib'
        if (-not (Test-Path -LiteralPath $kitsLib -PathType Container)) { continue }
        $sdkVersions = @(Get-ChildItem -LiteralPath $kitsLib -Directory -ErrorAction SilentlyContinue | Sort-Object Name -Descending)
        foreach ($sdkVer in $sdkVersions) {
            $um = Join-Path $sdkVer.FullName 'um\x64'
            $ucrt = Join-Path $sdkVer.FullName 'ucrt\x64'
            if ((Test-Path -LiteralPath (Join-Path $um 'kernel32.lib') -PathType Leaf) -and (Test-Path -LiteralPath (Join-Path $ucrt 'libucrt.lib') -PathType Leaf)) {
                $sdkUm = $um
                $sdkUcrt = $ucrt
                break
            }
        }
        if ($sdkUm) { break }
    }
    if (-not $sdkUm) { return $false }

    if (-not (($env:PATH -split ';') -contains $msvcBin)) { $env:PATH = "$msvcBin;$env:PATH" }
    $newLibs = @($msvcLib, $sdkUm, $sdkUcrt)
    $existingLibs = @()
    if ($env:LIB) { $existingLibs = @($env:LIB -split ';' | Where-Object { $_ }) }
    $merged = @($newLibs | Where-Object { $existingLibs -notcontains $_ }) + $existingLibs
    $env:LIB = ($merged -join ';')
    return $true
}

function Set-PortableToolchainEnv([string] $EngineDir, [string] $VersionText) {
    $hostTriple = 'x86_64-pc-windows-gnullvm'
    $sysroot = Join-Path $EngineDir "rustup\toolchains\$VersionText-$hostTriple"
    $bin = Join-Path $sysroot 'bin'
    $cargoExe = Join-Path $bin 'cargo.exe'
    $rustcExe = Join-Path $bin 'rustc.exe'
    if (-not (Test-Path -LiteralPath $cargoExe -PathType Leaf) -or -not (Test-Path -LiteralPath $rustcExe -PathType Leaf)) {
        return $null
    }
    $tools = Join-Path $sysroot "lib\rustlib\$hostTriple\bin"
    $selfContained = Join-Path $tools 'self-contained'
    $lld = Join-Path $tools 'rust-lld.exe'
    $env:CARGO = $cargoExe
    $env:RUSTC = $rustcExe
    $env:RUSTDOC = Join-Path $bin 'rustdoc.exe'
    $env:CARGO_HOME = Join-Path $EngineDir 'cargo'
    $env:RUSTUP_HOME = Join-Path $EngineDir 'rustup'
    $env:RUSTUP_TOOLCHAIN = $sysroot
    $env:PATH = "$bin;$selfContained;$tools;$env:PATH"
    if (Test-Path -LiteralPath $lld -PathType Leaf) {
        $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER = $lld
        $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_RUSTFLAGS = '-C linker-flavor=ld.lld -C link-self-contained=yes'
    }
    return $cargoExe
}

function Install-PortableDevToolchain([string] $Root, [string] $VersionText) {
    $curl = Join-Path $env:SystemRoot 'System32\curl.exe'
    if (-not (Test-Path -LiteralPath $curl -PathType Leaf)) {
        throw 'Windows curl.exe is missing — install Rust manually from https://rust-lang.org/tools/install/.'
    }
    $enginesRoot = Join-Path $Root '.ymb\engine'
    [IO.Directory]::CreateDirectory($enginesRoot) | Out-Null
    $staging = Join-Path $enginesRoot "install-$([guid]::NewGuid().ToString('N'))"
    $finalDir = Join-Path $enginesRoot "$VersionText-windows-x64"
    [IO.Directory]::CreateDirectory($staging) | Out-Null
    try {
        [Console]::Error.WriteLine("Setting up portable Rust $VersionText in .ymb/engine/...")
        $baseUrl = 'https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe'
        $initExe = Join-Path $staging 'rustup-init.exe'
        $shaFile = Join-Path $staging 'rustup-init.exe.sha256'
        $dl1 = Invoke-NativeQuiet $curl @('--fail', '--location', '--silent', '--show-error', '--retry', '3', '--connect-timeout', '20', '--max-time', '300', '--proto', '=https', '--proto-redir', '=https', '--output', $shaFile, "$baseUrl.sha256")
        if ($dl1.Code -ne 0) { throw "Could not download rustup checksum: $($dl1.Lines -join ' ')" }
        $dl2 = Invoke-NativeQuiet $curl @('--fail', '--location', '--silent', '--show-error', '--retry', '3', '--connect-timeout', '20', '--max-time', '600', '--proto', '=https', '--proto-redir', '=https', '--output', $initExe, $baseUrl)
        if ($dl2.Code -ne 0) { throw "Could not download rustup-init.exe: $($dl2.Lines -join ' ')" }
        $expectedHash = ((Get-Content -LiteralPath $shaFile -Raw).Trim() -split '\s+')[0]
        $actualHash = (Get-FileHash -LiteralPath $initExe -Algorithm SHA256).Hash
        if ($expectedHash -notmatch '^[0-9a-fA-F]{64}$' -or $actualHash -ine $expectedHash) {
            throw 'Downloaded rustup-init.exe checksum mismatch.'
        }
        $env:CARGO_HOME = Join-Path $staging 'cargo'
        $env:RUSTUP_HOME = Join-Path $staging 'rustup'
        $inst = Invoke-NativeQuiet $initExe @(
            '-y', '--no-modify-path', '--profile', 'minimal',
            '--default-host', 'x86_64-pc-windows-gnullvm',
            '--default-toolchain', $VersionText,
            '--component', 'rust-mingw',
            '--component', 'clippy',
            '--component', 'rustfmt'
        )
        if ($inst.Code -ne 0) { throw "Portable Rust installation failed: $($inst.Lines | Select-Object -Last 8 | Out-String)" }
        Remove-Item -LiteralPath $initExe, $shaFile -Force -ErrorAction SilentlyContinue
        if (Test-Path -LiteralPath $finalDir) { Remove-Item -LiteralPath $finalDir -Recurse -Force -ErrorAction SilentlyContinue }
        Move-Item -LiteralPath $staging -Destination $finalDir
        return (Set-PortableToolchainEnv $finalDir $VersionText)
    } catch {
        Remove-Item -LiteralPath $staging -Recurse -Force -ErrorAction SilentlyContinue
        throw
    }
}

function Resolve-DevCargo([string] $Root) {
    $msrvText = Get-RequiredRustVersion $Root
    $msrv = Parse-SemverTriple $msrvText

    # 1) Try system Rust (CARGO -> PATH -> CARGO_HOME -> %USERPROFILE%\.cargo\bin)
    $candidates = [Collections.Generic.List[string]]::new()
    if ($env:CARGO -and (Test-Path -LiteralPath $env:CARGO -PathType Leaf)) { [void]$candidates.Add($env:CARGO) }
    $pathCargo = Get-Command 'cargo.exe' -ErrorAction SilentlyContinue
    if ($pathCargo -and $pathCargo.Source) { [void]$candidates.Add($pathCargo.Source) }
    if ($env:CARGO_HOME) {
        $p = Join-Path $env:CARGO_HOME 'bin\cargo.exe'
        if (Test-Path -LiteralPath $p -PathType Leaf) { [void]$candidates.Add($p) }
    }
    if ($env:USERPROFILE) {
        $p = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
        if (Test-Path -LiteralPath $p -PathType Leaf) { [void]$candidates.Add($p) }
    }
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($cargoPath in $candidates) {
        $full = [IO.Path]::GetFullPath($cargoPath)
        if (-not $seen.Add($full)) { continue }
        $binDir = Split-Path -Parent $full
        $rustcPath = Join-Path $binDir 'rustc.exe'
        if (-not (Test-Path -LiteralPath $rustcPath -PathType Leaf)) { continue }
        $probe = Invoke-NativeQuiet $rustcPath @('-vV')
        if ($probe.Code -ne 0) { continue }
        $ver = Parse-SemverTriple ($probe.Lines | Select-Object -First 1)
        $hostLine = ($probe.Lines | Where-Object { $_ -like 'host: *' } | Select-Object -First 1)
        $hostTriple = if ($hostLine) { $hostLine.Substring(6).Trim() } else { '' }
        if ($ver -and $msrv -and $ver -lt $msrv) {
            $rustupPath = Join-Path $binDir 'rustup.exe'
            if ((Test-Path -LiteralPath $rustupPath -PathType Leaf) -and $env:CARGO_NET_OFFLINE -ne 'true') {
                [Console]::Error.WriteLine("Updating Rust ($ver -> $msrvText+)...")
                $upd = Invoke-NativeQuiet $rustupPath @('update', 'stable', '--no-self-update')
                if ($upd.Code -eq 0) {
                    $probe = Invoke-NativeQuiet $rustcPath @('-vV')
                    if ($probe.Code -eq 0) {
                        $ver = Parse-SemverTriple ($probe.Lines | Select-Object -First 1)
                        $hostLine = ($probe.Lines | Where-Object { $_ -like 'host: *' } | Select-Object -First 1)
                        $hostTriple = if ($hostLine) { $hostLine.Substring(6).Trim() } else { $hostTriple }
                    }
                }
            }
        }
        if (-not $ver -or ($msrv -and $ver -lt $msrv)) { continue }
        if ($hostTriple -like '*-windows-msvc') {
            if (-not (Initialize-MsvcEnvironment)) { continue }
        }
        if (-not (($env:PATH -split ';') -contains $binDir)) { $env:PATH = "$binDir;$env:PATH" }
        $env:CARGO = $full
        $env:RUSTC = $rustcPath
        # Ensure clippy & rustfmt are present when rustup is available (fast local sysroot check first).
        $sysProbe = Invoke-NativeQuiet $rustcPath @('--print', 'sysroot')
        if ($sysProbe.Code -eq 0 -and $sysProbe.Lines.Count -gt 0) {
            $sysroot = $sysProbe.Lines[0].Trim()
            $missing = @()
            if (-not (Test-Path -LiteralPath (Join-Path $sysroot 'bin\cargo-clippy.exe') -PathType Leaf)) { $missing += 'clippy' }
            if (-not (Test-Path -LiteralPath (Join-Path $sysroot 'bin\rustfmt.exe') -PathType Leaf)) { $missing += 'rustfmt' }
            $rustupPath = Join-Path $binDir 'rustup.exe'
            if ($missing.Count -gt 0 -and (Test-Path -LiteralPath $rustupPath -PathType Leaf) -and $env:CARGO_NET_OFFLINE -ne 'true') {
                [void](Invoke-NativeQuiet $rustupPath (@('component', 'add') + $missing))
            }
        }
        return $full
    }

    # 2) Fall back to installed portable Rust in YMB/.ymb/engine/<ver>-windows-x64
    $enginesRoot = Join-Path $Root '.ymb\engine'
    if (Test-Path -LiteralPath $enginesRoot -PathType Container) {
        $installed = @(Get-ChildItem -LiteralPath $enginesRoot -Directory -ErrorAction SilentlyContinue | ForEach-Object {
            if ($_.Name -match '^(\d+\.\d+\.\d+)-windows-x64$') {
                $v = Parse-SemverTriple $Matches[1]
                if ($v -and (-not $msrv -or $v -ge $msrv)) { [pscustomobject]@{ Ver = $v; Text = $Matches[1]; Path = $_.FullName } }
            }
        } | Sort-Object Ver -Descending)
        foreach ($eng in $installed) {
            $portableCargo = Set-PortableToolchainEnv $eng.Path $eng.Text
            if ($portableCargo) { return $portableCargo }
        }
    }

    # 3) Auto-bootstrap portable Rust if online
    if ($env:CARGO_NET_OFFLINE -eq 'true') {
        throw "Rust $msrvText+ with a working Windows linker was not found (and CARGO_NET_OFFLINE is enabled). Install Rust + MSVC Build Tools or unset CARGO_NET_OFFLINE."
    }
    return (Install-PortableDevToolchain $Root $msrvText)
}

function Move-LockedFileToStale([string] $LockedPath, [string] $StaleRoot) {
    if (-not $LockedPath -or -not (Test-Path -LiteralPath $LockedPath -PathType Leaf)) { return $false }
    try {
        [IO.Directory]::CreateDirectory($StaleRoot) | Out-Null
        $leaf = [IO.Path]::GetFileName($LockedPath)
        $dest = Join-Path $StaleRoot "$([guid]::NewGuid().ToString('N'))-$leaf"
        Move-Item -LiteralPath $LockedPath -Destination $dest -Force
        return $true
    } catch { return $false }
}

Push-Location -LiteralPath $devRoot
try {
    [IO.Directory]::CreateDirectory($ymbDir) | Out-Null
    # Best-effort prune of stale dev-*.exe copies and quarantined locked DLLs from prior runs.
    Get-ChildItem -LiteralPath $ymbDir -Filter 'dev-*.exe' -File -ErrorAction SilentlyContinue |
        ForEach-Object { Remove-Item -LiteralPath $_.FullName -Force -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $staleDir -PathType Container) {
        Get-ChildItem -LiteralPath $staleDir -Force -ErrorAction SilentlyContinue |
            ForEach-Object { Remove-Item -LiteralPath $_.FullName -Recurse -Force -ErrorAction SilentlyContinue }
        if (@(Get-ChildItem -LiteralPath $staleDir -Force -ErrorAction SilentlyContinue).Count -eq 0) {
            Remove-Item -LiteralPath $staleDir -Force -ErrorAction SilentlyContinue
        }
    }

    # Sanitize inherited Cargo/Rust overrides so Dev.bat always builds cleanly and consistently.
    foreach ($var in @('CARGO_TARGET_DIR', 'CARGO_BUILD_TARGET_DIR', 'CARGO_BUILD_BUILD_DIR', 'RUSTUP_TOOLCHAIN', 'RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS')) {
        Remove-Item -Path "Env:$var" -ErrorAction SilentlyContinue
    }

    $devMessages = (Get-Content -LiteralPath (Join-Path $devRoot 'resources/messages/en/development.json') -Raw -Encoding UTF8 | ConvertFrom-Json).bootstrap
    try {
        $encoding = [Console]::OutputEncoding
        $encodingSaved = $true
        [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
    } catch {}

    $cargoExe = Resolve-DevCargo $devRoot
    if (-not $cargoExe) { throw 'Could not locate or configure Cargo.' }

    # Build xtask in an isolated target directory so rust-analyzer locking .ymb/target can never block Dev.bat.
    $buildArgs = @('build', '--quiet', '--locked', '--package', 'xtask', '--target-dir', $devTarget, '--message-format=json-render-diagnostics')
    $messages = $null
    for ($attempt = 1; $attempt -le 2; $attempt++) {
        $prev = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        $stderrLines = [Collections.Generic.List[string]]::new()
        $stdoutLines = [Collections.Generic.List[string]]::new()
        try {
            $rawOut = & $cargoExe @buildArgs 2>&1
            $code = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $prev
        }
        foreach ($item in @($rawOut)) {
            if ($item -is [Management.Automation.ErrorRecord]) { [void]$stderrLines.Add($item.ToString()) }
            elseif ($null -ne $item) { [void]$stdoutLines.Add([string]$item) }
        }
        if ($code -eq 0) {
            $messages = $stdoutLines.ToArray()
            break
        }
        # Self-heal LNK1104 on locked proc-macro DLLs inside dev-target by quarantining the file and retrying once.
        $joinedErr = ($stderrLines -join "`n")
        $healed = $false
        if ($attempt -eq 1 -and $joinedErr -match "LNK1104:\s+cannot open file '([^']+)'") {
            $lockedPath = $Matches[1]
            if ($lockedPath.StartsWith($devTarget, [StringComparison]::OrdinalIgnoreCase)) {
                $healed = Move-LockedFileToStale $lockedPath $staleDir
            }
        }
        if (-not $healed) {
            if ($joinedErr.Trim()) { [Console]::Error.WriteLine($joinedErr.TrimEnd()) }
            throw "Building Dev.bat launcher failed (exit code $code)."
        }
    }

    $artifact = $null
    foreach ($line in $messages) {
        if (-not $line.TrimStart().StartsWith('{')) { continue }
        try {
            $obj = $line | ConvertFrom-Json
            if ($obj.reason -eq 'compiler-artifact' -and $obj.target.name -eq 'xtask' -and $obj.executable) {
                $artifact = $obj
            }
        } catch {}
    }
    if (-not $artifact) { throw $devMessages.no_executable }

    # Copy outside target so clean commands can remove compiler output cleanly on Windows (retry briefly for Defender).
    for ($i = 1; $i -le 5; $i++) {
        try {
            Copy-Item -LiteralPath $artifact.executable -Destination $runtime -Force
            break
        } catch {
            if ($i -eq 5) { throw }
            Start-Sleep -Milliseconds (100 * $i)
        }
    }

    $launched = $true
    $arguments = @('dev') + @($args)
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & $runtime @arguments
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prev
    }
} catch {
    $reason = $_.Exception.Message
    if ($devMessages) { $reason = $devMessages.cannot_start.Replace('@ERROR@', $reason) }
    [Console]::Error.WriteLine("[E32] $reason")
    $code = 1
} finally {
    if ($encodingSaved -and $null -ne $encoding) {
        try { [Console]::OutputEncoding = $encoding } catch {}
    }
    if (Test-Path -LiteralPath $runtime) { Remove-Item -LiteralPath $runtime -Force -ErrorAction SilentlyContinue }
    if (-not $launched -and $code -ne 0 -and $args.Count -eq 0 -and (Test-InteractiveConsole)) {
        [Console]::Error.Write('Press Enter to close...')
        try { [void][Console]::ReadLine() } catch {}
    }
    Pop-Location
}
exit $code
