#Requires -Version 5.1
# Installs the locked npm packages and builds the UI into app/ui/dist.
# The app crate embeds that folder, so it must exist before cargo compiles the app.

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

Push-Location (Join-Path (Split-Path -Parent $PSScriptRoot) 'app\ui')
try {
    # npm.cmd and not npm: the npm.ps1 wrapper needs a looser execution policy.
    # No package here needs its install script, and such a script could run anything.
    & npm.cmd ci --ignore-scripts --no-audit --no-fund
    if ($LASTEXITCODE -ne 0) { throw "npm ci failed with exit code $LASTEXITCODE" }
    & npm.cmd run build
    if ($LASTEXITCODE -ne 0) { throw "The UI build failed with exit code $LASTEXITCODE" }
}
finally {
    Pop-Location
}
