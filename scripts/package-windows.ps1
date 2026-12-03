# Usage: powershell -File scripts/package-windows.ps1   (`just package-windows`, on Windows)
#
# The Windows installers, from one release build packaged twice: an NSIS per-user installer
# (GitVolt_<version>_x64-setup.exe) and a per-machine MSI (GitVolt_<version>_x64.msi), in
# target\release\bundle\windows\, with 1.x's names, install folder, uninstall entry and UpgradeCode, so each replaces
# an installed 1.x of its kind, its Chromium files included. Steps:
#   1. the license notices (scripts/licenses.sh, in Git for Windows' bash);
#   2. gitvolt-gpui, release, built as GitVolt itself (GITVOLT_PACKAGED);
#   3. the staged layout, target\release\windows\GitVolt\: GitVolt.exe with our icon and version information (GPUI's
#      own manifest kept) and the notices in licenses\;
#   4. the installers from that folder (packaging\windows\gitvolt.nsi and gitvolt.wxs).
# The packaging tools (NSIS, WiX, rcedit) are pinned and downloaded into target\windows-tools on
# first use; nothing is installed system-wide. Needs Rust, Node with ui\node_modules (npm ci: the
# embedded assets' notices), Git for Windows, Python 3 ($env:PYTHON, else python3 or python on
# PATH), cargo-about 0.9.2 and the .NET SDK (WiX is a .NET tool).
#
# Versions follow scripts/package-version.sh: packaging\app.json's version with a build stamp
# (<version>+<UTC YYYYMMDDHHMM>.<commit>), or GITVOLT_RELEASE_VERSION for a release, which must
# equal it. Windows' numeric versions (the MSI's ProductVersion, the files' FILEVERSION) are
# X.Y.Z.0 for all of them: see docs/releasing.md.
#
# Signing (none yet): set GITVOLT_SIGN_COMMAND to a command that signs the file path appended to
# it in place, e.g. `signtool sign /fd sha256 /tr <timestamp url> /td sha256 /f <cert>`. It then
# signs GitVolt.exe, the NSIS installer and its uninstaller, and the MSI.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$ProgressPreference = 'SilentlyContinue' # Expand-Archive's progress bar slows it down

$root = Split-Path -Parent $PSScriptRoot
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
$tools = Join-Path $target 'windows-tools'
$stage = Join-Path $target 'release\windows\GitVolt'
$out = Join-Path $target 'release\bundle\windows'
$conf = Get-Content -Raw (Join-Path $root 'packaging\app.json') | ConvertFrom-Json

function Fail([string]$msg) { throw "package-windows: $msg" }

# Runs a native command and fails on a nonzero exit (Windows PowerShell 5.1 doesn't). Its output,
# stderr included, goes to the console as plain lines, never into the caller's return value.
function Run([string]$exe) {
  $ErrorActionPreference = 'Continue' # 5.1 turns a redirected stderr line into an error
  & $exe @args 2>&1 | ForEach-Object {
    if ($_ -is [Management.Automation.ErrorRecord]) { Write-Host "$($_.TargetObject)" } else { Write-Host "$_" }
  }
  if ($LASTEXITCODE -ne 0) { Fail "$(Split-Path -Leaf $exe) exited with $LASTEXITCODE" }
}

function Step([string]$msg) { Write-Host "== $msg" -ForegroundColor Cyan }

# A pinned download: fetched once into $tools, checked against its SHA-256.
function Get-Download([string]$url, [string]$file, [string]$sha256) {
  $path = Join-Path $tools $file
  if (-not (Test-Path $path)) {
    New-Item -ItemType Directory -Force $tools | Out-Null
    Write-Host "downloading $url"
    # Windows' curl.exe: SourceForge sends a browser-looking client (Invoke-WebRequest) a web page.
    Run curl.exe -fsSL --retry 3 -o "$path.part" $url
    Move-Item -Force "$path.part" $path
  }
  # .NET rather than Get-FileHash: its module doesn't load when Windows PowerShell inherits
  # PowerShell 7's module path (a pwsh step running `just package-windows`).
  $stream = [System.IO.File]::OpenRead($path)
  try { $actual = [System.BitConverter]::ToString([System.Security.Cryptography.SHA256]::Create().ComputeHash($stream)).Replace('-', '') }
  finally { $stream.Dispose() }
  if ($actual -ne $sha256) {
    Remove-Item -Force $path
    Fail "$file has SHA-256 $actual, expected $sha256 (deleted; run again to download it anew)"
  }
  $path
}

# --- Tools --------------------------------------------------------------------------------------

function Get-Nsis {
  $dir = Join-Path $tools 'nsis-3.11'
  $exe = Join-Path $dir 'makensis.exe'
  if (-not (Test-Path $exe)) {
    $zip = Get-Download 'https://downloads.sourceforge.net/project/nsis/NSIS%203/3.11/nsis-3.11.zip' `
      'nsis-3.11.zip' 'C7D27F780DDB6CFFB4730138CD1591E841F4B7EDB155856901CDF5F214394FA1'
    Expand-Archive -Force $zip $tools
  }
  $exe
}

function Get-Rcedit {
  Get-Download 'https://github.com/electron/rcedit/releases/download/v2.0.0/rcedit-x64.exe' `
    'rcedit-2.0.0-x64.exe' '3E7801DB1A5EDBEC91B49A24A094AAD776CB4515488EA5A4CA2289C400EADE2A'
}

# WiX v5, a .NET tool (NuGet checks the package's signature), installed into $tools only.
function Get-Wix {
  $dir = Join-Path $tools 'wix-5.0.2'
  $exe = Join-Path $dir 'wix.exe'
  # A tool dir restored from a CI cache can be incomplete (rust-cache prunes target\): wix.exe
  # or its .store's project.assets.json gone. Either way it's removed and reinstalled whole, since
  # `dotnet tool install` fails on a partial .store left in its tool path.
  $assets = Join-Path $dir '.store\wix\5.0.2\project.assets.json'
  if ((Test-Path $dir) -and -not ((Test-Path $exe) -and (Test-Path $assets))) {
    Remove-Item -Recurse -Force $dir
  }
  if (-not (Test-Path $exe)) {
    if (-not (Get-Command dotnet -ErrorAction SilentlyContinue)) { Fail "the .NET SDK isn't installed (WiX needs it)" }
    # No telemetry, no first-run certificate, and NuGet's caches in $tools too.
    $env:DOTNET_CLI_TELEMETRY_OPTOUT = '1'
    $env:DOTNET_NOLOGO = '1'
    $env:DOTNET_GENERATE_ASPNET_CERTIFICATE = 'false'
    $env:NUGET_PACKAGES = Join-Path $tools 'nuget\packages'
    $env:NUGET_HTTP_CACHE_PATH = Join-Path $tools 'nuget\http-cache'
    Run dotnet tool install wix --version 5.0.2 --tool-path $dir
  }
  $exe
}

# Git for Windows' usr\bin, with its bash (never WSL's C:\Windows\System32\bash.exe), sed, uname
# and the like.
function Get-GitUsrBin {
  $git = Get-Command git -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
  if (-not $git) { Fail "Git for Windows isn't on PATH" }
  $usr = Join-Path (Split-Path -Parent (Split-Path -Parent $git.Source)) 'usr\bin'
  if (-not (Test-Path (Join-Path $usr 'bash.exe'))) { Fail "no usr\bin\bash.exe in $($git.Source)'s Git for Windows" }
  (Resolve-Path $usr).Path
}

function Get-Python {
  if ($env:PYTHON) { return $env:PYTHON }
  foreach ($name in @('python3', 'python')) {
    $cmd = Get-Command $name -ErrorAction SilentlyContinue
    # Skip the Microsoft Store's placeholder, which only opens the Store.
    if ($cmd -and $cmd.Source -notlike '*\WindowsApps\*') { return $cmd.Source }
  }
  Fail "Python 3 isn't on PATH"
}

# --- Versions -----------------------------------------------------------------------------------

$python = Get-Python
$base = $conf.version
if ($env:GITVOLT_RELEASE_VERSION) {
  Run $python (Join-Path $root 'scripts\version.py') check $env:GITVOLT_RELEASE_VERSION
  if ($env:GITVOLT_RELEASE_VERSION -ne $base) {
    Fail "GITVOLT_RELEASE_VERSION=$env:GITVOLT_RELEASE_VERSION doesn't match packaging\app.json's $base"
  }
  $version = $base
} else {
  $commit = (& git -C $root rev-parse --short HEAD)
  if ($LASTEXITCODE -ne 0) { Fail "git rev-parse failed" }
  $version = "$base+$((Get-Date).ToUniversalTime().ToString('yyyyMMddHHmm')).$commit"
}
if ($base -notmatch '^(\d+)\.(\d+)\.(\d+)') { Fail "can't read X.Y.Z from packaging\app.json's version $base" }
# Windows Installer compares only the first three fields, each at most 255.255.65535.
if ([int]$Matches[1] -gt 255 -or [int]$Matches[2] -gt 255 -or [int]$Matches[3] -gt 65535) { Fail "$base is out of Windows' version range" }
$numeric = "$($Matches[1]).$($Matches[2]).$($Matches[3]).0"
$product = $conf.productName
$copyright = (Select-String -Path (Join-Path $root 'LICENSE') -Pattern '^Copyright ' | Select-Object -First 1).Line
if (-not $copyright) { Fail "no Copyright line in LICENSE" }
$publisher = $product

# A CARGO_INCREMENTAL=0 from the caller would override the release profile's (Cargo.toml).
Remove-Item Env:CARGO_INCREMENTAL -ErrorAction SilentlyContinue
if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '4' }
$rcedit = Get-Rcedit
$icon = Join-Path $root 'packaging\icons\icon.ico'
$common = @(
  '--set-file-version', $numeric, '--set-product-version', $numeric,
  '--set-version-string', 'ProductName', $product,
  '--set-version-string', 'ProductVersion', $version,
  '--set-version-string', 'FileVersion', $version,
  '--set-version-string', 'CompanyName', $publisher,
  '--set-version-string', 'LegalCopyright', $copyright,
  '--set-version-string', 'Comments', $conf.shortDescription
)

function Invoke-Sign([string]$path) {
  if (-not $env:GITVOLT_SIGN_COMMAND) { return }
  Write-Host "signing $path"
  & cmd.exe /d /c "$env:GITVOLT_SIGN_COMMAND `"$path`""
  if ($LASTEXITCODE -ne 0) { Fail "GITVOLT_SIGN_COMMAND failed on $path" }
}

Write-Host "GitVolt $version (Windows $numeric)"

Step 'license notices (scripts/licenses.sh)'
$usr = Get-GitUsrBin
$env:PYTHON = $python
# Only for this step: Git's usr\bin also has a link.exe, which must not hide MSVC's from cargo.
$path = $env:PATH
$env:PATH = "$usr;$env:PATH"
Push-Location $root
try { Run (Join-Path $usr 'bash.exe') scripts/licenses.sh } finally { Pop-Location; $env:PATH = $path }

Step 'gitvolt-gpui, release, as GitVolt itself (GITVOLT_PACKAGED)'
$env:GITVOLT_BUILD_VERSION = $version
$env:GITVOLT_PACKAGED = '1'
Push-Location $root
try { Run cargo build --release --locked -p gitvolt-gpui } finally { Pop-Location; Remove-Item Env:GITVOLT_PACKAGED }
$exe = Join-Path $target 'release\gitvolt-gpui.exe'
if (-not (Test-Path $exe)) { Fail "the build made no $exe" }

Step "staging $stage"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage, (Join-Path $stage 'licenses') | Out-Null
Copy-Item $exe (Join-Path $stage 'GitVolt.exe')
$licenses = Join-Path $target 'licenses'
foreach ($f in 'LICENSE', 'THIRD-PARTY-NOTICES-rust.txt', 'THIRD-PARTY-NOTICES-assets.txt', 'DICTIONARY-en-US-LICENSE.txt') {
  Copy-Item (Join-Path $licenses $f) (Join-Path $stage 'licenses')
}
Get-ChildItem (Join-Path $stage 'licenses') | ForEach-Object { if ($_.Length -eq 0) { Fail "$($_.FullName) is empty" } }

# The icon and version information; not a manifest: GPUI's build embeds its own (per-monitor DPI awareness, Common
# Controls 6).
Step 'resources: icon, version information'
Run $rcedit (Join-Path $stage 'GitVolt.exe') @common --set-icon $icon `
  --set-version-string FileDescription $product `
  --set-version-string InternalName GitVolt --set-version-string OriginalFilename GitVolt.exe
Invoke-Sign (Join-Path $stage 'GitVolt.exe')

# --- Installers ---------------------------------------------------------------------------------

New-Item -ItemType Directory -Force $out | Out-Null
Get-ChildItem $out -Filter 'GitVolt_*' | Remove-Item -Force
$files = Get-ChildItem -Recurse -File $stage
$size = ($files | Measure-Object -Sum Length).Sum

Step 'NSIS installer (per user)'
# The uninstaller removes exactly the files installed, never the whole folder (the user picks it).
$work = Split-Path -Parent $stage
$list = @()
foreach ($f in $files) { $list += "Delete `"`$INSTDIR\$($f.FullName.Substring($stage.Length + 1))`"" }
$dirs = Get-ChildItem -Recurse -Directory $stage | Sort-Object { $_.FullName.Length } -Descending
foreach ($d in $dirs) { $list += "RMDir `"`$INSTDIR\$($d.FullName.Substring($stage.Length + 1))`"" }
$uninstallList = Join-Path $work 'uninstall-files.nsh'
[IO.File]::WriteAllLines($uninstallList, $list, (New-Object Text.UTF8Encoding $true))
$setup = Join-Path $out "GitVolt_${version}_x64-setup.exe"
$nsisArgs = @(
  '/V2', '/INPUTCHARSET', 'UTF8',
  "/DVERSION=$version", "/DVERSION_NUMERIC=$numeric", "/DPUBLISHER=$publisher", "/DCOPYRIGHT=$copyright",
  "/DSTAGE=$stage", "/DUNINSTALL_LIST=$uninstallList", "/DICON=$icon", "/DOUTFILE=$setup",
  "/DESTIMATED_SIZE_KB=$([math]::Ceiling($size / 1KB))"
)
if ($env:GITVOLT_SIGN_COMMAND) { $nsisArgs += "/DSIGN_COMMAND=$env:GITVOLT_SIGN_COMMAND" }
Run (Get-Nsis) @nsisArgs (Join-Path $root 'packaging\windows\gitvolt.nsi')
Invoke-Sign $setup

Step 'MSI (per machine)'
$msi = Join-Path $out "GitVolt_${version}_x64.msi"
Run (Get-Wix) build -nologo -arch x64 -d "Version=$numeric" -d "DisplayVersion=$version" `
  -d "Publisher=$publisher" -d "Icon=$icon" -d "InstallKind=$(Join-Path $root 'packaging\windows\install-kind-msi')" -bindpath "stage=$stage" `
  -intermediatefolder (Join-Path $work 'wix') -o $msi (Join-Path $root 'packaging\windows\gitvolt.wxs')
Remove-Item -Force -ErrorAction SilentlyContinue ([IO.Path]::ChangeExtension($msi, '.wixpdb'))
# Windows Installer's own consistency checks (ICE). ICE61 only notes AllowSameVersionUpgrades.
Run (Get-Wix) msi validate -nologo -sice ICE61 $msi
# The update check finds its installer by the MSI's install-kind file (crates/gitvolt-core/src/updates/install.rs).
$decompiled = Join-Path $work 'decompiled.wxs'
Run (Get-Wix) msi decompile $msi -o $decompiled
if (-not (Select-String -Quiet -SimpleMatch 'Name="install-kind"' $decompiled)) { Fail "the MSI has no install-kind file" }
Invoke-Sign $msi

Step 'done'
Write-Host ("staged: {0} files, {1:N0} MB" -f $files.Count, ($size / 1MB))
Get-ChildItem $out -Filter 'GitVolt_*' | ForEach-Object { Write-Host ("{0}  {1:N1} MB" -f $_.FullName, ($_.Length / 1MB)) }
