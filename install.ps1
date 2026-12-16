# cviz installer / updater for Windows (Windows PowerShell 5.1 or PowerShell 7)
#
#   irm https://raw.githubusercontent.com/s-a-tanjim/cviz/main/install.ps1 | iex
#
# Installs cviz if it is missing; otherwise updates the existing cviz.exe on
# your PATH in place (wherever it lives). No administrator rights are needed for
# the default directory. To pass options, run it as a script block:
#
#   & ([scriptblock]::Create((irm https://raw.githubusercontent.com/s-a-tanjim/cviz/main/install.ps1))) -Version v0.2.0
#
#   -Version <tag>  install a specific release, e.g. v0.2.0 (default: latest)
#   -Dir <path>     install directory (default: $env:CVIZ_INSTALL_DIR, the directory
#                   of an existing cviz.exe on PATH, or %LOCALAPPDATA%\Programs\cviz)
#   -Force          reinstall even if the requested version is already installed
#   -Uninstall      remove cviz, and its user PATH entry once the directory is empty
#
# Environment: CVIZ_VERSION, CVIZ_INSTALL_DIR

param(
    [string]$Version = $env:CVIZ_VERSION,
    [string]$Dir = $env:CVIZ_INSTALL_DIR,
    [switch]$Force,
    [switch]$Uninstall
)

# Everything runs inside a function so that `irm | iex`, which runs this text in
# the caller's session, does not leave preferences or helpers behind there.
function Install-Cviz {
    param([string]$Version, [string]$Dir, [switch]$Force, [switch]$Uninstall)

    $ErrorActionPreference = 'Stop'
    # The progress bar makes Invoke-WebRequest many times slower in Windows PowerShell.
    $ProgressPreference = 'SilentlyContinue'
    $repo = 's-a-tanjim/cviz'
    $target = 'x86_64-pc-windows-msvc'
    $exe = 'cviz.exe'

    function Say([string]$Message) { Write-Host "cviz-install: $Message" }

    function Test-PathEntry([string]$PathList, [string]$Entry) {
        $want = $Entry.TrimEnd('\')
        foreach ($item in ($PathList -split ';')) {
            if ($item -and [Environment]::ExpandEnvironmentVariables($item).TrimEnd('\') -eq $want) { return $true }
        }
        $false
    }

    # Read and write the user PATH through the registry so entries such as
    # %USERPROFILE%\bin stay unexpanded (REG_EXPAND_SZ).
    function Get-UserPath {
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
        try { [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames') } finally { $key.Close() }
    }

    function Set-UserPath([string]$Value) {
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
        try { $key.SetValue('Path', $Value, 'ExpandString') } finally { $key.Close() }
        # Setting a variable through .NET broadcasts WM_SETTINGCHANGE, so terminals
        # opened from now on see the new PATH.
        [Environment]::SetEnvironmentVariable('CVIZ_INSTALL_REFRESH', '1', 'User')
        [Environment]::SetEnvironmentVariable('CVIZ_INSTALL_REFRESH', $null, 'User')
    }

    function Get-LatestTag {
        # Follow the /releases/latest redirect instead of the API (no rate limit).
        Add-Type -AssemblyName System.Net.Http
        $handler = New-Object System.Net.Http.HttpClientHandler
        $handler.AllowAutoRedirect = $false
        $client = New-Object System.Net.Http.HttpClient($handler)
        try {
            $response = $client.GetAsync("https://github.com/$repo/releases/latest").GetAwaiter().GetResult()
            $location = $response.Headers.Location
        } catch {
            throw "cannot reach https://github.com/$repo/releases/latest ($($_.Exception.Message))"
        } finally {
            $client.Dispose()
        }
        $tag = if ($location) { ($location.OriginalString -split '/')[-1] } else { '' }
        if ($tag -notmatch '^v\d') { throw 'could not determine the latest release (is one published?)' }
        $tag
    }

    function Get-Core([string]$Tag) {
        if ($Tag -match '^v?(\d+)\.(\d+)\.(\d+)') { [version]"$($Matches[1]).$($Matches[2]).$($Matches[3])" }
    }

    if ($env:OS -ne 'Windows_NT') { throw 'install.ps1 is for Windows; on Linux and macOS use install.sh.' }
    # Report the OS architecture even from a 32-bit PowerShell. Windows 11 on ARM
    # runs the x64 build under emulation.
    $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    if ($arch -notin 'AMD64', 'ARM64') {
        throw "unsupported architecture: $arch (build from source: cargo install --git https://github.com/$repo)"
    }
    # Windows PowerShell 5.1 may not offer TLS 1.2, which GitHub requires, by default.
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    # No explicit directory: reuse an existing install so updates replace it
    # instead of leaving a second, shadowed copy behind.
    if (-not $Dir) {
        $existing = Get-Command $exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
        $Dir = if ($existing) { Split-Path -Parent $existing.Source } else { Join-Path $env:LOCALAPPDATA 'Programs\cviz' }
    }
    $Dir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Dir).TrimEnd('\')
    $dest = Join-Path $Dir $exe
    $old = "$dest.old"

    if ($Uninstall) {
        if (Test-Path -LiteralPath $dest) {
            try { Remove-Item -LiteralPath $dest -Force } catch { throw "cannot remove ${dest}: is cviz still running? ($($_.Exception.Message))" }
            Say "removed $dest"
        } else {
            Say "nothing to remove at $dest"
        }
        Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
        if ((Test-Path -LiteralPath $Dir) -and -not (Get-ChildItem -LiteralPath $Dir -Force | Select-Object -First 1)) {
            Remove-Item -LiteralPath $Dir -Force
            $userPath = Get-UserPath
            if (Test-PathEntry $userPath $Dir) {
                $keep = $userPath -split ';' | Where-Object { $_ -and -not (Test-PathEntry $_ $Dir) }
                Set-UserPath ($keep -join ';')
                Say "removed $Dir from your user PATH"
            }
        }
        return
    }

    $pinned = $Version -and $Version -ne 'latest'
    if (-not $pinned) { $Version = Get-LatestTag }
    if (-not $Version.StartsWith('v')) { $Version = "v$Version" }

    $exists = Test-Path -LiteralPath $dest -PathType Leaf
    $current = ''
    if ($exists) {
        try {
            $reported = & $dest --version 2>$null | Select-Object -First 1
            if ($reported -match '^cviz (\S+)$') { $current = "v$($Matches[1])" }
        } catch {}
    }
    $shown = if ($current) { $current } else { '(unknown version)' }

    if ($exists -and -not $Force) {
        if ($current -ceq $Version) {
            Say "cviz $Version is already up to date at $dest"
            return
        }
        # Following "latest" never downgrades a newer build (e.g. from source).
        if (-not $pinned -and $current -and (Get-Core $current) -gt (Get-Core $Version)) {
            Say "installed cviz $current is newer than the latest release $Version; leaving it (use -Version to change)"
            return
        }
        Say "updating cviz $shown -> $Version at $dest"
        $action = 'updated'
    } elseif ($exists) {
        Say "reinstalling cviz $Version at $dest"
        $action = 'reinstalled'
    } else {
        Say "installing cviz $Version to $dest"
        $action = 'installed'
    }

    $asset = "cviz-$target.zip"
    $base = "https://github.com/$repo/releases/download/$Version"
    $work = Join-Path ([IO.Path]::GetTempPath()) "cviz-install-$([guid]::NewGuid())"
    New-Item -ItemType Directory -Path $work | Out-Null
    try {
        $zip = Join-Path $work $asset
        Say "downloading $asset"
        try {
            Invoke-WebRequest -UseBasicParsing -Uri "$base/$asset" -OutFile $zip
            Invoke-WebRequest -UseBasicParsing -Uri "$base/$asset.sha256" -OutFile "$zip.sha256"
        } catch {
            throw "download failed: $base/$asset ($($_.Exception.Message))"
        }
        $expected = ((Get-Content -LiteralPath "$zip.sha256" -Raw).Trim() -split '\s+')[0]
        if ((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ne $expected) {
            throw "checksum mismatch for $asset"
        }

        $unpacked = Join-Path $work 'unpacked'
        Expand-Archive -LiteralPath $zip -DestinationPath $unpacked
        $new = Join-Path $unpacked "cviz-$target\$exe"
        if (-not (Test-Path -LiteralPath $new -PathType Leaf)) { throw "archive is missing $exe" }
        $got = & $new --version | Select-Object -First 1
        $want = "cviz $($Version.Substring(1))"
        if ($got -cne $want) { throw "downloaded binary reports '$got', expected '$want'" }

        try {
            New-Item -ItemType Directory -Force -Path $Dir | Out-Null
            $probe = Join-Path $Dir '.cviz-install-probe'
            [IO.File]::WriteAllText($probe, '')
            Remove-Item -LiteralPath $probe -Force
        } catch {
            throw "$Dir is not writable: run PowerShell as administrator or pass -Dir"
        }
        # A running cviz.exe cannot be overwritten but can be renamed, so move the
        # old one aside first. If it is still running, its .old copy is removed
        # on the next run.
        Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
        if (Test-Path -LiteralPath $dest) { Move-Item -LiteralPath $dest -Destination $old -Force }
        try {
            Copy-Item -LiteralPath $new -Destination $dest
        } catch {
            if (Test-Path -LiteralPath $old) { Move-Item -LiteralPath $old -Destination $dest -Force }
            throw
        }
        Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
    } finally {
        Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    }

    Say "$action $(& $dest --version | Select-Object -First 1) at $dest"

    if (-not (Test-PathEntry $env:Path $Dir)) {
        $userPath = Get-UserPath
        if (-not (Test-PathEntry $userPath $Dir)) {
            Set-UserPath ((@($userPath -split ';' | Where-Object { $_ }) + $Dir) -join ';')
            Say "added $Dir to your user PATH; new terminals will find cviz"
        }
        $env:Path = "$env:Path;$Dir"
    }
}

Install-Cviz -Version $Version -Dir $Dir -Force:$Force -Uninstall:$Uninstall
