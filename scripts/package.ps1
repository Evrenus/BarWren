#Requires -Version 5.1
<#
.SYNOPSIS
Builds the installer, the portable ZIP and the checksums into dist/.

.DESCRIPTION
Runs in Windows PowerShell 5.1 and in PowerShell 7. Needs Node.js, rustup and the MSVC build tools.

.PARAMETER SkipTests
Leaves out the tests.
#>
[CmdletBinding()]
param([switch]$SkipTests)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot

# The app does not use Tauri, only its bundler, which wraps a program into an NSIS installer.
# The Tauri CLI comes from npm, because its package holds a ready program, and package-lock.json
# fixes its hash. Its version also fixes the NSIS template that app/installer/hooks.nsh works with,
# so read the changes of that template before an update.
$tauriCli = Join-Path $root 'tools\node_modules\.bin\tauri.cmd'
$dist = Join-Path $root 'dist'
$utf8 = New-Object System.Text.UTF8Encoding $false

function Invoke-Program {
    param([string]$Program, [string[]]$Arguments, [string]$Directory = $root)
    Write-Host "> $Program $($Arguments -join ' ')"
    Push-Location $Directory
    try {
        & $Program @Arguments
        if ($LASTEXITCODE -ne 0) { throw "$Program failed with exit code $LASTEXITCODE" }
    }
    finally {
        Pop-Location
    }
}

function Get-CargoMetadata {
    # cargo writes UTF-8, but Windows PowerShell reads the code page of the console.
    $old = [Console]::OutputEncoding
    [Console]::OutputEncoding = $utf8
    try {
        $json = Invoke-Program 'cargo' @('metadata', '--format-version', '1', '--no-deps', '--locked')
        return ($json -join "`n") | ConvertFrom-Json
    }
    finally {
        [Console]::OutputEncoding = $old
    }
}

function Get-FolderFromEnvironment {
    param([string]$Name, [string]$Default)
    $value = [Environment]::GetEnvironmentVariable($Name)
    if ($value) { return $value.TrimEnd('\', '/') }
    return Join-Path $env:USERPROFILE $Default
}

# Bytes become characters one to one, so a text search also works in a program.
$latin1 = [System.Text.Encoding]::GetEncoding(28591)

function Test-Contains {
    param([string]$Content, [string]$Text)
    foreach ($encoding in $utf8, [System.Text.Encoding]::Unicode) {
        $needle = $latin1.GetString($encoding.GetBytes($Text))
        if ($Content.IndexOf($needle, [StringComparison]::OrdinalIgnoreCase) -ge 0) { return $true }
    }
    return $false
}

function Assert-CleanProgram {
    param([string]$Path)
    $content = $latin1.GetString([System.IO.File]::ReadAllBytes($Path))
    foreach ($folder in $env:USERPROFILE, $root) {
        foreach ($form in $folder, $folder.Replace('\', '/'), $folder.Replace('\', '\\')) {
            if (Test-Contains $content $form) { throw "$Path contains the local path $form" }
        }
    }
    # Not every PC has this DLL.
    if (Test-Contains $content 'VCRUNTIME140.dll') { throw "$Path needs the Visual C++ runtime" }
}

$metadata = Get-CargoMetadata
$version = @($metadata.packages | Where-Object { $_.name -eq 'barwren-app' })[0].version
$target = [System.IO.Path]::GetFullPath($metadata.target_directory)
$release = Join-Path $target 'release'
$app = Join-Path $release 'barwren-app.exe'
$cli = Join-Path $root 'app\staging\barwren.exe'

# npm.cmd and not npm: the npm.ps1 wrapper needs a looser execution policy.
# No package here needs its install script, and such a script could run anything.
Invoke-Program 'npm.cmd' @('ci', '--ignore-scripts', '--no-audit', '--no-fund') (Join-Path $root 'tools')

if (-not $SkipTests) {
    Invoke-Program 'cargo' @('test', '--workspace', '--locked')
}

# The last match wins, so the folders inside another one come later.
# CARGO_ENCODED_RUSTFLAGS and not RUSTFLAGS: cargo splits the latter at spaces, also in a path.
$rustFlags = @(
    '-Ctarget-feature=+crt-static'
    "--remap-path-prefix=$env:USERPROFILE=/home"
    "--remap-path-prefix=$root=/barwren"
    "--remap-path-prefix=$target=/target"
    "--remap-path-prefix=$(Get-FolderFromEnvironment 'RUSTUP_HOME' '.rustup')=/rustup"
    "--remap-path-prefix=$(Get-FolderFromEnvironment 'CARGO_HOME' '.cargo')=/cargo"
)
$oldFlags = $env:CARGO_ENCODED_RUSTFLAGS
$env:CARGO_ENCODED_RUSTFLAGS = $rustFlags -join [string][char]0x1f
try {
    Invoke-Program 'cargo' @('build', '--release', '--locked', '-p', 'barwren-cli', '-p', 'barwren-app')
    # tauri.conf.json expects the command here.
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $cli) | Out-Null
    Copy-Item -LiteralPath (Join-Path $release 'barwren.exe') -Destination $cli -Force
    $bundles = Join-Path $release 'bundle\nsis'
    if (Test-Path -LiteralPath $bundles) { Remove-Item -LiteralPath $bundles -Recurse -Force }
    Invoke-Program $tauriCli @('bundle', '--ci', '--no-sign', '--bundles', 'nsis') (Join-Path $root 'app')
}
finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $oldFlags
}

Assert-CleanProgram $app
Assert-CleanProgram $cli

if (Test-Path -LiteralPath $dist) { Remove-Item -LiteralPath $dist -Recurse -Force }
New-Item -ItemType Directory -Path $dist | Out-Null
$setup = Join-Path $dist "BarWren_${version}_x64-setup.exe"
$portable = Join-Path $dist "BarWren_${version}_x64-portable.zip"
Copy-Item -LiteralPath (Join-Path $bundles "BarWren_${version}_x64-setup.exe") -Destination $setup

$readme = @"
BarWren $version, portable

1. Extract the whole ZIP file to a folder of your choice.
2. Start barwren-app.exe. Its icon appears in the notification area of the taskbar.
3. Open a terminal in the folder and run: .\bin\barwren.exe demo

To use the command "barwren" everywhere, run: .\bin\barwren.exe setup path
Before you delete the folder, undo that: .\bin\barwren.exe setup path --remove

Documentation: https://github.com/Evrenus/BarWren
"@ -replace "`r?`n", "`r`n"

# Compress-Archive of Windows PowerShell writes backslashes into the names of the entries.
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::Open($portable, [System.IO.Compression.ZipArchiveMode]::Create)
try {
    $files = [ordered]@{
        'barwren-app.exe' = $app
        'bin/barwren.exe' = $cli
        'LICENSE'         = Join-Path $root 'LICENSE'
    }
    foreach ($name in $files.Keys) {
        [void][System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $files[$name], $name)
    }
    $writer = New-Object System.IO.StreamWriter ($zip.CreateEntry('README.txt').Open(), $utf8)
    try { $writer.Write($readme) } finally { $writer.Dispose() }
}
finally {
    $zip.Dispose()
}

$sums = foreach ($file in $setup, $portable) {
    $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $(Split-Path -Leaf $file)`n"
}
[System.IO.File]::WriteAllText((Join-Path $dist 'SHA256SUMS.txt'), ($sums -join ''), $utf8)

Get-ChildItem -LiteralPath $dist | Select-Object Name, Length | Format-Table -AutoSize | Out-Host
