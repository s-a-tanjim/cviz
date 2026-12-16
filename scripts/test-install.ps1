# End-to-end test of install.ps1 against the archive in dist/, before it is
# published: upgrades an older cviz.exe in place, checks a repeat run is a no-op,
# then installs into a new directory and uninstalls, checking the user PATH.
# Run with Windows PowerShell 5.1, the oldest PowerShell the installer supports.
# Usage: powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test-install.ps1 -Target RUST_TARGET
param([Parameter(Mandatory = $true)][string]$Target)
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$version = (Select-String -LiteralPath (Join-Path $root 'Cargo.toml') -Pattern '^version = "(.*)"' |
    Select-Object -First 1).Matches[0].Groups[1].Value
$global:CvizTestDist = Join-Path $root 'dist'
if (-not (Test-Path -LiteralPath (Join-Path $global:CvizTestDist "cviz-$Target.zip"))) {
    throw 'run scripts/package-release.sh first'
}

function Assert([bool]$Condition, [string]$Message) { if (-not $Condition) { throw "FAILED: $Message" } }

# Functions take precedence over cmdlets: serve release assets from dist/ instead of GitHub.
function global:Invoke-WebRequest {
    param([string]$Uri, [string]$OutFile, [switch]$UseBasicParsing)
    Copy-Item -LiteralPath (Join-Path $global:CvizTestDist ($Uri -split '/')[-1]) -Destination $OutFile
}

function Invoke-Installer {
    $output = & (Join-Path $root 'install.ps1') -Version "v$version" @args 6>&1 | Out-String
    Write-Host $output
    $output
}

function Get-UserPath {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
    try { [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames') } finally { $key.Close() }
}

$work = Join-Path ([IO.Path]::GetTempPath()) "cviz-install-test-$([guid]::NewGuid())"
$oldDir = Join-Path $work 'opt\bin'
$freshDir = Join-Path $work 'fresh'
New-Item -ItemType Directory -Path $oldDir | Out-Null
$savedPath = $env:Path
$savedLocalAppData = $env:LOCALAPPDATA
try {
    # An older cviz outside the default directory must be updated where it lives.
    Add-Type -OutputType ConsoleApplication -OutputAssembly (Join-Path $oldDir 'cviz.exe') -TypeDefinition @'
public static class Program { public static void Main() { System.Console.WriteLine("cviz 0.0.0"); } }
'@
    $env:Path = "$oldDir;$env:Path"
    $env:LOCALAPPDATA = Join-Path $work 'localappdata'

    Write-Host '--- upgrade'
    $out = Invoke-Installer
    Assert ($out -match [regex]::Escape("updating cviz v0.0.0 -> v$version")) 'upgrade message'
    Assert ((& (Join-Path $oldDir 'cviz.exe') --version) -ceq "cviz $version") 'upgraded in place'
    Assert (-not (Test-Path -LiteralPath $env:LOCALAPPDATA)) 'default directory left alone'

    Write-Host '--- repeat run'
    $out = Invoke-Installer
    Assert ($out -match 'already up to date') 'repeat run is a no-op'

    Write-Host '--- installed binary works'
    $summary = & (Join-Path $oldDir 'cviz.exe') summary --demo --no-color | Out-String
    Assert ($LASTEXITCODE -eq 0 -and $summary -match 'CVIZ') 'demo summary renders'

    Write-Host '--- fresh install adds the directory to the user PATH'
    $out = Invoke-Installer -Dir $freshDir
    Assert ($out -match 'installing cviz') 'fresh install message'
    Assert ((& (Join-Path $freshDir 'cviz.exe') --version) -ceq "cviz $version") 'fresh install works'
    Assert ((Get-UserPath) -split ';' -contains $freshDir) 'user PATH entry added'

    Write-Host '--- uninstall removes the binary, directory and PATH entry'
    Invoke-Installer -Dir $freshDir -Uninstall | Out-Null
    Assert (-not (Test-Path -LiteralPath $freshDir)) 'fresh directory removed'
    Assert (-not ((Get-UserPath) -split ';' -contains $freshDir)) 'user PATH entry removed'

    Invoke-Installer -Uninstall | Out-Null
    Assert (-not (Test-Path -LiteralPath (Join-Path $oldDir 'cviz.exe'))) 'upgraded copy removed'
    Write-Host 'install.ps1 upgrade test passed'
} finally {
    $env:Path = $savedPath
    $env:LOCALAPPDATA = $savedLocalAppData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
