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
if (-not $app -and -not $cli) { Fail 'cannot combine -AppOnly and -CliOnly' }
$version = (Get-Content package.json -Raw | ConvertFrom-Json).version
Write-Host "RapidLocate $version - Windows"

if (-not $SkipChecks) {
  if ($app) {
    $wantNodeText = (Get-Content .nvmrc -Raw).Trim()
    if (-not (Get-Command node -ErrorAction SilentlyContinue)) {
      Fail "Node.js is missing (version $wantNodeText, from nodejs.org)"
    }
    $haveNodeText = (node -p 'process.versions.node').Trim()
    $enginesNode = (Get-Content package.json -Raw | ConvertFrom-Json).engines.node
    $nodeCheck = @'
const fs = require("node:fs");
const parse = (v) => {
  const m = v.trim().replace(/^v/, "").match(/^(\d+)(?:\.(\d+))?(?:\.(\d+))?/);
  return m ? [Number(m[1]), Number(m[2] || 0), Number(m[3] || 0)] : null;
};
const cmp = (a, b) => a[0] - b[0] || a[1] - b[1] || a[2] - b[2];
const satisfies = (have, clause) => {
  const c = clause.trim();
  if (c.startsWith("^")) {
    const base = parse(c.slice(1));
    return base !== null && have[0] === base[0] && cmp(have, base) >= 0;
  }
  if (c.startsWith(">=")) {
    const base = parse(c.slice(2));
    return base !== null && cmp(have, base) >= 0;
  }
  const base = parse(c);
  return base !== null && cmp(have, base) === 0;
};
const have = parse(process.argv[1]);
const range = JSON.parse(fs.readFileSync("package.json", "utf8")).engines.node;
process.exit(have && range.split("||").some((clause) => satisfies(have, clause)) ? 0 : 1);
'@
    & node -e $nodeCheck $haveNodeText
    if ($LASTEXITCODE -ne 0) {
      Fail "Node.js matching $enginesNode is needed (pinned .nvmrc: $wantNodeText), found v$haveNodeText"
    }
  }
  if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Fail 'Rust is missing: install rustup from https://rustup.rs (with the MSVC build tools)'
  }
}

New-Item -ItemType Directory -Force -Path $Out | Out-Null
$Out = (Resolve-Path $Out).Path
# Remove prior RapidLocate outputs so stale artifacts do not linger when reusing $Out.
foreach ($pattern in @('SHA256SUMS', 'rapidlocate-*.exe', 'RapidLocate*.exe', 'RapidLocate*.msi')) {
  Get-ChildItem -LiteralPath $Out -Filter $pattern -File -ErrorAction SilentlyContinue | Remove-Item -Force
}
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

if ($built.Count -eq 0) { Fail 'nothing was built' }
# The format of sha256sum, with Unix line ends, so `sha256sum -c SHA256SUMS` checks it anywhere.
$sums = foreach ($name in $built) {
  $hash = (Get-FileHash -Algorithm SHA256 (Join-Path $Out $name)).Hash.ToLowerInvariant()
  "$hash  $name"
}
[System.IO.File]::WriteAllText((Join-Path $Out 'SHA256SUMS'), (($sums -join "`n") + "`n"))
Write-Host "Built into ${Out}:" -ForegroundColor Green
$sums | ForEach-Object { Write-Host $_ }
