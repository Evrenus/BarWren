#Requires -Version 5.1
<#
.SYNOPSIS
Puts barwren.exe where tauri.conf.json expects it: app/staging/barwren.exe.

.DESCRIPTION
Copies the release build of the CLI. cargo decides where that is, so CARGO_TARGET_DIR works.

.PARAMETER Placeholder
Creates an empty file instead, but only when nothing is staged. The build script of the app stops
when a bundled file is missing, also for `cargo test` and `cargo clippy`. Those need no real CLI.
#>
[CmdletBinding()]
param([switch]$Placeholder)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$staging = Join-Path $root 'app\staging'
$staged = Join-Path $staging 'barwren.exe'
New-Item -ItemType Directory -Force -Path $staging | Out-Null

if ($Placeholder) {
    if (-not (Test-Path -LiteralPath $staged)) {
        New-Item -ItemType File -Path $staged | Out-Null
        Write-Host "Created an empty placeholder: $staged"
    }
    return
}

Push-Location $root
try {
    # cargo writes UTF-8, but Windows PowerShell reads the code page of the console.
    $oldEncoding = [Console]::OutputEncoding
    [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false
    try {
        $metadata = (& cargo metadata --format-version 1 --no-deps --locked) -join "`n"
        if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed with exit code $LASTEXITCODE" }
    }
    finally {
        [Console]::OutputEncoding = $oldEncoding
    }
}
finally {
    Pop-Location
}
$built = Join-Path ($metadata | ConvertFrom-Json).target_directory 'release\barwren.exe'
if (-not (Test-Path -LiteralPath $built)) {
    throw "$built does not exist. Run first: cargo build --release --locked -p barwren-cli"
}
Copy-Item -LiteralPath $built -Destination $staged -Force
Write-Host "Staged $built"
