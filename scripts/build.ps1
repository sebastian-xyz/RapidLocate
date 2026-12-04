<#
.SYNOPSIS
  Builds RapidLocate for release on Windows: the installer of the desktop app, the
  `rapidlocate` command line and a SHA256SUMS file over them. The release workflow runs it too.

.DESCRIPTION
  Prerequisites: Node.js (version in .nvmrc), rustup (installs the Rust of rust-toolchain.toml)
  with the MSVC build tools, and the WebView2 runtime (part of Windows 10 and 11). Dependencies
  come from the lockfiles only (npm ci, cargo --locked); npm runs no install scripts (.npmrc).
  Tauri fetches NSIS itself on the first build.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts\build.ps1
  powershell -ExecutionPolicy Bypass -File scripts\build.ps1 -CliOnly -Out C:\builds
#>
[CmdletBinding()]
param(
  # Only the desktop app.
  [switch]$AppOnly,
  # Only the command line.
  [switch]$CliOnly,
  # Package types, comma-separated (nsis, msi).
  [string]$Bundles = 'nsis',
  # Where the results go.
  [string]$Out = 'release',
  # Do not check the prerequisites first.
  [switch]$SkipChecks
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

function Fail([string]$Message) {
  Write-Host "x $Message" -ForegroundColor Red
  exit 1
}

# Runs a program and stops when it fails (PowerShell does not for native programs).
function Invoke-Step([string]$Program, [string[]]$Arguments) {
  Write-Host "-> $Program $($Arguments -join ' ')"
  & $Program @Arguments
  if ($LASTEXITCODE -ne 0) { Fail "$Program failed with exit code $LASTEXITCODE" }
}

$app = -not $CliOnly
$cli = -not $AppOnly
$version = (Get-Content package.json -Raw | ConvertFrom-Json).version
Write-Host "RapidLocate $version - Windows"

if (-not $SkipChecks) {
  if (-not (Get-Command node -ErrorAction SilentlyContinue)) {
    Fail "Node.js is missing (version $(Get-Content .nvmrc), from nodejs.org)"
  }
  $wantNode = [int](Get-Content .nvmrc)
  $haveNode = [int](node -p "process.versions.node.split('.')[0]")
  if ($haveNode -lt $wantNode) { Fail "Node.js $wantNode or newer is needed, found $(node -v)" }
  if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Fail 'Rust is missing: install rustup from https://rustup.rs (with the MSVC build tools)'
  }
}

New-Item -ItemType Directory -Force -Path $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$built = New-Object System.Collections.Generic.List[string]

if ($app) {
  Invoke-Step 'npm' @('ci', '--no-audit', '--no-fund')
  $bundleDir = Join-Path $Root 'target\release\bundle'
  # Installers of an earlier build must not slip into this one.
  if (Test-Path $bundleDir) { Remove-Item -Recurse -Force $bundleDir }
  Invoke-Step 'npx' @('tauri', 'build', '--bundles', $Bundles, '--', '--locked')
  foreach ($kind in @('nsis', 'msi')) {
    $dir = Join-Path $bundleDir $kind
    if (Test-Path $dir) {
      Get-ChildItem $dir -File | Where-Object { $_.Extension -in '.exe', '.msi' } | ForEach-Object {
        Copy-Item $_.FullName $Out
        $built.Add($_.Name)
      }
    }
  }
  if ($built.Count -eq 0) { Fail "tauri build produced no installer in $bundleDir" }
}

if ($cli) {
  Invoke-Step 'cargo' @('build', '--release', '--locked', '-p', 'rapidlocate-cli')
  $triple = ((rustc -vV) | Select-String '^host: (.+)$').Matches[0].Groups[1].Value
  $name = "rapidlocate-$version-$triple.exe"
  Copy-Item (Join-Path $Root 'target\release\rapidlocate.exe') (Join-Path $Out $name)
  $built.Add($name)
}

# The format of sha256sum, with Unix line ends, so `sha256sum -c SHA256SUMS` checks it anywhere.
$sums = foreach ($name in $built) {
  $hash = (Get-FileHash -Algorithm SHA256 (Join-Path $Out $name)).Hash.ToLowerInvariant()
  "$hash  $name"
}
[System.IO.File]::WriteAllText((Join-Path $Out 'SHA256SUMS'), (($sums -join "`n") + "`n"))
Write-Host "Built into ${Out}:" -ForegroundColor Green
$sums | ForEach-Object { Write-Host $_ }
