<#
.SYNOPSIS
  Build the Freefall MSI for Windows x64 or ARM64: the client and the bundled brain.

.DESCRIPTION
  -Arch picks the machine the MSI is for: x64 or arm64 (Windows 11 on ARM,
  e.g. Snapdragon PCs). The default is this computer's own architecture.
  Everything in the MSI is native to that architecture: the client, the
  embeddable Python and every compiled dependency (win_amd64 or win_arm64
  wheels from the same hash lock).

  1. cargo build --locked --release of the client for the -Arch target: the
     app (Freefall.exe, in the install folder; the Start menu entry) and the
     command-line client (bin\freefall-windows.exe).
  2. The python.org Windows embeddable Python (pinned version and SHA-256
     below). Its python.exe, DLLs and .pyd files are signed by the Python
     Software Foundation, so Windows Smart App Control (signed or reputable
     code only) lets the brain start (public #810: the unsigned
     python-build-standalone _asyncio.pyd and _overlapped.pyd were blocked).
     The build fails unless each one is validly signed by its exact expected
     signer (the PSF, or Microsoft for the two Visual C++ runtime DLLs).
  3. The brain's dependencies from the hash lock scripts\brain-lock-windows.txt (x64; arm64: brain-lock-windows-arm64.txt)
     (--require-hashes --no-deps, wheels only, PyPI only, no pip config), then
     the brain built offline from this checkout, by a host Python of the same
     minor version (the embeddable one has no pip).
  4. WiX Toolset 5 (pinned) builds out\Freefall-<version>-<arch>.msi.
  5. ...and out\Freefall-Setup-<version>-<arch>.exe, a setup program around
     that MSI (Bundle.wxs): double-click, install, Launch.

  Built on the machine it is for (an ARM64 PC or runner for -Arch arm64),
  the bundled brain is compiled and import-checked by the bundled Python.
  Cross-built (arm64 on an x64 machine), the host Python compiles it and the
  import checks cannot run here: the build says so, and check-msi.ps1 on an
  ARM64 machine is then the only proof the brain starts.

  It builds a file. It does not sign, upload or publish anything. It prints
  the shipped executables, DLLs and .pyd files that are not signed (the
  client and some dependency wheels); Smart App Control judges those by
  reputation.

.EXAMPLE
  pwsh clients/windows/packaging/build-msi.ps1 -HostPython python
.EXAMPLE
  pwsh clients/windows/packaging/build-msi.ps1 -HostPython python -Arch arm64
#>
param(
  # x64 or arm64. Default: this computer's OS architecture (an x64 PowerShell
  # emulated on an ARM64 PC still builds arm64).
  [ValidateSet("x64", "arm64")] [string] $Arch = $(
    if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq "Arm64") { "arm64" } else { "x64" }),
  # python.org stopped Windows binaries for 3.13 after 3.13.17 (security-only
  # releases are source only). Bump the version and both hashes below
  # together: each SHA-256 is the one python.org lists for
  # python-<version>-embed-amd64.zip and python-<version>-embed-arm64.zip.
  [ValidatePattern('^3\.\d+\.\d+$')] [string] $PythonVersion = "3.13.17",
  # Overrides the pinned hash for -Arch (tests, a version bump in progress).
  [ValidatePattern('^([0-9a-fA-F]{64})?$')] [string] $PythonSha256 = "",
  # A full Python of the same major.minor that runs pip (CI: actions/setup-python).
  [string] $HostPython = "python",
  [ValidatePattern('^\d+\.\d+\.\d+$')] [string] $Version = "0.3.0",
  [string] $WixVersion = "5.0.2"
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Here = $PSScriptRoot
$Root = (Resolve-Path -LiteralPath (Join-Path $Here "..\..\..")).Path

# Per architecture: the Rust target, python.org's name for its embeddable
# zip with that zip's pinned SHA-256 (for $PythonVersion), and pip's wheel
# platform tag.
$Targets = @{
  "x64"   = @{ Rust = "x86_64-pc-windows-msvc";  PyArch = "amd64"; PySha256 = "9e35319bffedab8b36ad44d8f377cb4f1733bcec257a0b6d04d94f01486ddb38"; Wheel = "win_amd64" }
  "arm64" = @{ Rust = "aarch64-pc-windows-msvc"; PyArch = "arm64"; PySha256 = "7b58787a047b400edbfcb539aa3cdb4e2ed77bf0f22cae42b7c01cedd7dd6614"; Wheel = "win_arm64" }
}
$T = $Targets[$Arch]
if (-not $PythonSha256) { $PythonSha256 = $T.PySha256 }
# Can this machine run the bundled python.exe? An ARM64 Windows runs ARM64
# and, emulated, x64 programs; an x64 Windows runs x64 only.
$HostArch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
$CanRunTarget = ($Arch -eq "x64") -or ($HostArch -eq "Arm64")
Write-Host "building for Windows $Arch ($($T.Rust)) on a $HostArch machine"
$Out = Join-Path $Here "out"
$Stage = Join-Path $Out "stage"

if (Test-Path -LiteralPath $Stage) { Remove-Item -LiteralPath $Stage -Recurse -Force }
New-Item -ItemType Directory -Force -Path (Join-Path $Stage "bin"), (Join-Path $Stage "brain") | Out-Null

Write-Host "1/5 client (release)"
# No build-machine paths in the binary: panic locations name the checkout
# and the cargo registry (which holds the user name); map both to neutral names.
# The C runtime is linked in (crt-static): a clean Windows has no Visual C++
# runtime, and the v0.2.0 client, which needed VCRUNTIME140.dll, could not
# start there. The CI runners have it installed, so only the import check
# below catches that.
$CargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME ".cargo" }
$PreviousRustFlags = $env:RUSTFLAGS
$ClientExe = $null
$AppExe = $null
try {
  $env:RUSTFLAGS = "-C target-feature=+crt-static --remap-path-prefix=$Root=freefall --remap-path-prefix=$CargoHome=cargo"
  # Cargo says where it put the binary (--target and CARGO_TARGET_DIR both
  # move it): the compiler-artifact messages for the two binaries.
  $Messages = @(cargo build --locked --release --manifest-path (Join-Path $Root "clients\Cargo.toml") `
      -p freefall-windows --bin freefall-windows --bin Freefall --target $T.Rust --message-format=json-render-diagnostics)
  if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
  foreach ($Line in $Messages) {
    if (-not "$Line".TrimStart().StartsWith("{")) { continue }
    $Msg = "$Line" | ConvertFrom-Json
    if ($Msg.reason -eq "compiler-artifact" -and $Msg.target.name -eq "freefall-windows" -and $Msg.executable) {
      $ClientExe = $Msg.executable
    }
    if ($Msg.reason -eq "compiler-artifact" -and $Msg.target.name -eq "Freefall" -and $Msg.executable) {
      $AppExe = $Msg.executable
    }
  }
} finally {
  $env:RUSTFLAGS = $PreviousRustFlags
}
if (-not $ClientExe -or -not (Test-Path -LiteralPath $ClientExe)) {
  throw "cargo did not report the freefall-windows binary (is the target installed? rustup target add $($T.Rust))"
}
if (-not $AppExe -or -not (Test-Path -LiteralPath $AppExe)) {
  throw "cargo did not report the Freefall app binary"
}
Copy-Item -LiteralPath $ClientExe -Destination (Join-Path $Stage "bin\freefall-windows.exe")
& $HostPython -I (Join-Path $Root "scripts\ci\check_msi.py") imports (Join-Path $Stage "bin\freefall-windows.exe")
if ($LASTEXITCODE -ne 0) { throw "the client needs a Visual C++ runtime DLL (see above)" }
# The app sits in the install folder, beside brain\ (it starts
# brain\python\python.exe from its own folder), not on PATH.
Copy-Item -LiteralPath $AppExe -Destination (Join-Path $Stage "Freefall.exe")

Write-Host "2/5 python.org embeddable Python $PythonVersion ($($T.PyArch)), checked and signed"
$PythonUrl = "https://www.python.org/ftp/python/$PythonVersion/python-$PythonVersion-embed-$($T.PyArch).zip"
$Archive = Join-Path $Out "python-embed.zip"
Invoke-WebRequest -Uri $PythonUrl -OutFile $Archive -UseBasicParsing
$Actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $Archive).Hash
if ($Actual -ne $PythonSha256.ToUpperInvariant()) { throw "Python archive SHA-256 is $Actual, expected $PythonSha256" }
$PyDir = Join-Path $Stage "brain\python"
# One spelling for a folder, whatever its slashes or a trailing separator, so
# "is this file in the top folder" does not depend on how the path was built.
function Get-FullDir([string] $Path) {
  [IO.Path]::GetFullPath($Path).Replace('/', '\').TrimEnd('\')
}
$PyDirFull = Get-FullDir $PyDir
Expand-Archive -LiteralPath $Archive -DestinationPath $PyDir
$Python = Join-Path $PyDir "python.exe"
if (-not (Test-Path -LiteralPath $Python)) { throw "the archive has no python.exe (use the embed-$($T.PyArch) zip)" }
# Every executable file python.org ships must carry a valid signature from an
# exact, expected signer: that is what Smart App Control lets run. The two
# Visual C++ runtime DLLs are Microsoft's; everything else is the Python
# Software Foundation's, under one of the certificates python.org used for
# this release. Signers are matched by certificate thumbprint (SHA-1, as
# Windows reports it) and by exact common name, never by substring. The
# SHA-256 pin on the archive above is what fixes the files themselves.
# A version bump can change the signers: the error names every file that did
# not match, with its signer and thumbprint.
$PsfName = "Python Software Foundation"
$PsfThumbprints = @(
  "BC3C0F36FC89EE2CAB2F6A91C724C8C0DB625032",  # python.exe, the core DLLs and the .pyd files
  "D168B1A7474EF0190D23B7CABEB4482986ED73F6",  # libcrypto-3.dll, libssl-3.dll
  "36168EE17C1A240517388540C903BB6717DD2563"   # libffi-8.dll
)
# Microsoft's signer for the runtime DLLs, as exact (thumbprint, name) pairs.
# The file's own signature is "Microsoft Windows Software Compatibility
# Publisher". Windows ships the same runtime DLLs, and on a Windows runner
# Get-AuthenticodeSignature reported the system catalog's "Microsoft Windows"
# signature for vcruntime140_1.dll instead. Either one is accepted. The ARM64
# runtime DLLs of 3.13.17 carry "Microsoft Corporation" (Microsoft Code
# Signing PCA 2024) instead. On the windows-11-arm runner Windows reported
# its own catalog's signature for vcruntime140.dll, under another
# "Microsoft Windows" certificate than on x64.
$MsSigners = @{
  "2650247AC56048BC7928663C02733D25898A1D6E" = "Microsoft Windows Software Compatibility Publisher"  # embedded, x64
  "21CA9DD6DA7C57C3A599880D17317D7BDA31899C" = "Microsoft Corporation"  # embedded, arm64
  "AD714D3C4B2B794A95441375C954130E9109EF4C" = "Microsoft Windows"  # Windows system catalog, x64 runner
  "667BBA1E1F478221AA65DE4F75187A751B03A453" = "Microsoft Windows"  # Windows system catalog, arm64 runner
}
$MsFiles = @("vcruntime140.dll", "vcruntime140_1.dll")
$PeFilter = { $_.Extension -in @(".exe", ".dll", ".pyd") }
$SimpleName = [System.Security.Cryptography.X509Certificates.X509NameType]::SimpleName
$PyBinaries = @(Get-ChildItem -LiteralPath $PyDir -Recurse -File | Where-Object $PeFilter)
if ($PyBinaries.Count -lt 10) { throw "too few binaries in the embeddable Python ($($PyBinaries.Count))" }
$Unexpected = @()
foreach ($f in $PyBinaries) {
  $sig = Get-AuthenticodeSignature -LiteralPath $f.FullName
  $cert = $sig.SignerCertificate
  $cn = if ($cert) { $cert.GetNameInfo($SimpleName, $false) } else { "" }
  $thumb = if ($cert) { $cert.Thumbprint.ToUpperInvariant() } else { "" }
  if ($MsFiles -ccontains $f.Name -and (Get-FullDir $f.DirectoryName) -eq $PyDirFull) {
    $ok = $sig.Status -eq "Valid" -and $MsSigners.ContainsKey($thumb) -and $cn -ceq $MsSigners[$thumb]
  } else {
    $ok = $sig.Status -eq "Valid" -and $cn -ceq $PsfName -and $PsfThumbprints -ccontains $thumb
  }
  if (-not $ok) {
    $Unexpected += "$($f.Name): status $($sig.Status), signer '$cn', thumbprint $thumb"
  }
}
if ($Unexpected.Count -gt 0) {
  # Every file at once, so one run shows all of them.
  foreach ($line in $Unexpected) { Write-Host "unexpected signature: $line" }
  throw "$($Unexpected.Count) file(s) in the embeddable Python have an unexpected signature: $($Unexpected -join '; ')"
}
# The ._pth file is the whole sys.path of an embeddable Python (environment
# variables and the registry are ignored). Add site-packages for the brain and
# its dependencies, and import site so their .pth files are read.
$Pth = @(Get-ChildItem -LiteralPath $PyDir -Filter "python*._pth")
if ($Pth.Count -ne 1) { throw "expected one python*._pth file, found $($Pth.Count)" }
$StdlibZip = $Pth[0].BaseName + ".zip"
Set-Content -LiteralPath $Pth[0].FullName -Encoding ascii -Value @($StdlibZip, ".", "Lib\site-packages", "import site")
$SitePackages = Join-Path $PyDir "Lib\site-packages"
New-Item -ItemType Directory -Force -Path $SitePackages | Out-Null

Write-Host "3/5 brain and its hash-locked dependencies (wheels only)"
$Want = ($PythonVersion -split '\.')[0..1] -join '.'
$HostMinor = (& $HostPython -c "import sys; print('%d.%d' % sys.version_info[:2])").Trim()
if ($LASTEXITCODE -ne 0) { throw "cannot run the host Python '$HostPython'" }
if ($HostMinor -ne $Want) { throw "the host Python is $HostMinor; it must be $Want, like the embeddable Python" }
# scripts/brain_lock.py: every dependency is an
# exact pin in pyproject.toml, installed from scripts/brain-lock-windows.txt
# with --require-hashes --no-deps from PyPI only, with no pip config file and
# no PIP_* variable from this machine. The lock must match the pins, and pip's
# report must hold exact pins only. The brain itself is then built offline
# with the setuptools the lock installed into a throwaway build venv
# (--no-build-isolation --no-index), so nothing unhashed is downloaded.
# x64 ships the local-stt extra (speech on the PC once a model is
# downloaded); arm64 has its own lock without it: onnxruntime has no
# win_arm64 wheel for its pin.
$LockTarget = if ($Arch -eq "arm64") { "windows-arm64" } else { "windows" }
$Lock = Join-Path $Root "scripts\brain-lock-$LockTarget.txt"
$LockTool = Join-Path $Root "scripts\brain_lock.py"
Get-ChildItem env: | Where-Object { $_.Name -like "PIP_*" } | ForEach-Object { Remove-Item -LiteralPath "env:$($_.Name)" }
$env:PIP_CONFIG_FILE = "nul"  # os.devnull on Windows: pip reads no config file
$env:PIP_NO_INPUT = "1"
& $HostPython -I $LockTool check-lock --target $LockTarget
if ($LASTEXITCODE -ne 0) { throw "scripts\brain-lock-$LockTarget.txt does not match pyproject.toml" }
$BuildVenv = Join-Path $Out "build-venv"
if (Test-Path -LiteralPath $BuildVenv) { Remove-Item -LiteralPath $BuildVenv -Recurse -Force }
& $HostPython -I -m venv $BuildVenv
if ($LASTEXITCODE -ne 0) { throw "cannot create the build venv" }
$Pip = Join-Path $BuildVenv "Scripts\python.exe"
$Common = @("-I", "-m", "pip", "install", "--disable-pip-version-check", "--no-cache-dir", "--no-compile",
  "--no-warn-script-location", "--no-deps")
$Locked = @("--require-hashes", "--only-binary", ":all:", "--index-url", "https://pypi.org/simple", "-r", $Lock)
& $Pip @Common @Locked
if ($LASTEXITCODE -ne 0) { throw "pip could not install the locked wheels into the build venv" }
# The venv holds the same locked set: every dependency's own requirements are met.
& $Pip -I -m pip check
if ($LASTEXITCODE -ne 0) { throw "the locked wheels do not satisfy each other's requirements" }
$Report = Join-Path $Out "pip-report.json"
# The shipped copy: wheels for the MSI's architecture (win_amd64 or
# win_arm64, else the pure-Python py3-none-any one), whatever this machine is.
# The lock holds the hash of every published file of each pin, so the same
# lock serves both.
& $Pip @Common @Locked --platform $T.Wheel --target $SitePackages --report $Report
if ($LASTEXITCODE -ne 0) { throw "pip could not install the locked wheels" }
& $HostPython -I $LockTool check-report --target $LockTarget --report $Report
if ($LASTEXITCODE -ne 0) { throw "pip installed something that is not an exact pin" }
& $Pip @Common --target $SitePackages --no-build-isolation --no-index $Root
if ($LASTEXITCODE -ne 0) { throw "pip install of the brain failed" }
Remove-Item -LiteralPath $BuildVenv -Recurse -Force
# Strip this machine's paths:
# - direct_url.json records the checkout this was installed from (file:///...);
# - console-script launchers (site-packages\bin) embed the build-time python.exe path
#   (the brain runs as `python.exe -m freefall.cli`, pip as `python -m pip`);
# - byte-code is compiled once here with the stage folder stripped (-s) and a
#   neutral prefix (-p), and unchecked-hash so it stays valid wherever it lands.
#   -B and -f: -I ignores PYTHONDONTWRITEBYTECODE,
#   so the modules compileall and its workers import would be cached with full
#   paths first and then skipped as up to date.
Get-ChildItem -LiteralPath $SitePackages -Recurse -Filter "direct_url.json" | Remove-Item -Force
# Leave out what the brain never runs (PRUNE_SITE in scripts\brain_lock.py).
# setuptools only builds the brain above: its unsigned cli
# and gui launchers would ship, and distutils-precedence.pth would run at every
# brain start, even under -I. Of pywin32 the brain uses only what mcp imports
# (mcp\os\win32\utilities.py: pywintypes, win32api, win32con, win32job), so
# Pythonwin, COM, ISAPI, the service host, demos, tests, headers and the other
# extension modules go. The import check below proves what stays still loads.
$Pruned = @()
foreach ($Pattern in @("setuptools", "setuptools-*.dist-info", "_distutils_hack", "distutils-precedence.pth",
    "adodbapi", "isapi", "pythonwin", "win32com", "win32comext", "pythoncom.py",
    "win32\Demos", "win32\test", "win32\scripts", "win32\include", "win32\libs")) {
  foreach ($Item in @(Get-Item -Path (Join-Path $SitePackages $Pattern) -ErrorAction SilentlyContinue)) {
    Remove-Item -LiteralPath $Item.FullName -Recurse -Force
    $Pruned += $Item.Name
  }
}
$Win32Keep = @("win32api.pyd", "win32job.pyd", "_win32sysloader.pyd")
$Win32Dir = Join-Path $SitePackages "win32"
if (-not (Test-Path -LiteralPath (Join-Path $Win32Dir "win32api.pyd"))) { throw "pywin32's win32\win32api.pyd is missing: its layout changed" }
foreach ($Item in @(Get-ChildItem -LiteralPath $Win32Dir -File | Where-Object $PeFilter | Where-Object { $Win32Keep -notcontains $_.Name }) +
    @(Get-ChildItem -LiteralPath (Join-Path $SitePackages "pywin32_system32") -File -Filter "pythoncom*.dll")) {
  Remove-Item -LiteralPath $Item.FullName -Force
  $Pruned += $Item.Name
}
if (-not ($Pruned -contains "setuptools" -and $Pruned -contains "pythonwin")) {
  throw "setuptools or pywin32's pythonwin was not found to leave out: check the prune list ($($Pruned -join ', '))"
}
Write-Host "left out ($($Pruned.Count)): $($Pruned -join ', ')"
# pip --target puts console-script launchers in site-packages\bin.
foreach ($Scripts in @((Join-Path $SitePackages "bin"), (Join-Path $PyDir "Scripts"))) {
  if (Test-Path -LiteralPath $Scripts) { Remove-Item -LiteralPath $Scripts -Recurse -Force }
}
Get-ChildItem -LiteralPath $PyDir -Recurse -Directory -Filter "__pycache__" | Remove-Item -Recurse -Force
# Byte-code does not depend on the architecture: when this machine cannot run
# the bundled python.exe, the host Python (same minor version, checked above)
# compiles it with the same flags.
$Compiler = if ($CanRunTarget) { $Python } else { $HostPython }
& $Compiler -I -B -m compileall -f -q -j 0 --invalidation-mode unchecked-hash -s $PyDir -p "brain\python" (Join-Path $PyDir "Lib")
if ($LASTEXITCODE -ne 0) { throw "compileall failed" }
if ($CanRunTarget) {
  & $Python -I -B -c "import freefall, sys; print('brain', freefall.__name__, sys.version)"
  if ($LASTEXITCODE -ne 0) { throw "the bundled brain does not import" }
  # What mcp needs of the pruned pywin32 (Job Objects for stdio child processes).
  & $Python -I -B -c "import pywintypes, win32api, win32con, win32job, mcp.os.win32.utilities; print('pywin32 ok')"
  if ($LASTEXITCODE -ne 0) { throw "pywin32 as pruned does not import" }
} else {
  Write-Warning ("cross-build: this $HostArch machine cannot run the bundled $Arch python.exe, so the brain was NOT " +
    "import-checked. Run check-msi.ps1 on an $Arch machine before shipping this MSI.")
}
# The console launchers, kept beside the app: freefall.cmd starts the brain
# through freefall-brain.cmd and asks for tasks; bin\freefall-brain.cmd runs that one
# from PATH, which holds only bin\ (public #1105). cmd.exe runs them, so no
# new program ships. Written with CRLF line ends: cmd can miss a `goto` label
# in a file with LF only, whatever the checkout's line ends are.
function Test-Ascii([string] $Text) { -not @($Text.ToCharArray() | Where-Object { [int] $_ -gt 127 }) }
foreach ($Launcher in @("freefall.cmd", "freefall-brain.cmd", "bin\freefall-brain.cmd")) {
  $Text = [IO.File]::ReadAllText((Join-Path $Here $Launcher))
  if (-not (Test-Ascii $Text)) { throw "$Launcher must be ASCII" }
  [IO.File]::WriteAllText((Join-Path $Stage $Launcher), ($Text -replace "`r?`n", "`r`n"), [Text.Encoding]::ASCII)
}
# The installed version, for updates (freefall.winupdate): the brain's own
# __version__ does not follow the release tag, this file does.
[IO.File]::WriteAllText((Join-Path $Stage "version.txt"), "$Version`r`n", [Text.Encoding]::ASCII)
Copy-Item -LiteralPath (Join-Path $Root "LICENSE") -Destination (Join-Path $Stage "LICENSE.txt")
# The MSI's license page (WixUI_Minimal) needs RTF: the LICENSE text,
# escaped, one paragraph per line. The setup .exe links to LICENSE.txt.
$LicenseText = [IO.File]::ReadAllText((Join-Path $Root "LICENSE"))
if (-not (Test-Ascii $LicenseText)) { throw "LICENSE must be ASCII for the RTF license page" }
$LicenseRtf = Join-Path $Out "license.rtf"
$Body = $LicenseText.Replace('\', '\\').Replace('{', '\{').Replace('}', '\}') -replace "`r?`n", "\par`r`n"
[IO.File]::WriteAllText($LicenseRtf, "{\rtf1\ansi\deff0{\fonttbl{\f0 Tahoma;}}\f0\fs16 " + $Body + "}", [Text.Encoding]::ASCII)

# Anthropic's `ant` CLI (Apache-2.0), for "Sign in with your Claude Console
# account" on first launch: `ant auth login` opens the browser sign-in, and
# the brain asks `ant auth print-credentials --access-token` for a
# short-lived token instead of an API key (freefall.claude_signin). The
# release zip is pinned by SHA-256 (from the release's own digests), like
# the Python archive. It goes in brain\ant\, not on PATH: Apache Ant is also
# called `ant`. Not code-signed by its publisher.
$AntVersion = "2.21.0"
$AntTargets = @{
  "x64"   = @{ Name = "amd64"; Sha256 = "73362a2cda390e8754f84fc9dca42d5fa612a208658a54dc8e16bea9986ce849" }
  "arm64" = @{ Name = "arm64"; Sha256 = "c3503e84beef2afd2402965ddb0807d6bbca27e62196dfd62748936872aa038f" }
}
$AntZipName = "ant_${AntVersion}_windows_$($AntTargets[$Arch].Name).zip"
$AntZip = Join-Path $Out $AntZipName
Invoke-WebRequest -Uri "https://github.com/anthropics/anthropic-cli/releases/download/v$AntVersion/$AntZipName" -OutFile $AntZip -UseBasicParsing
$AntActual = (Get-FileHash -Algorithm SHA256 -LiteralPath $AntZip).Hash
if ($AntActual -ne $AntTargets[$Arch].Sha256.ToUpperInvariant()) { throw "$AntZipName SHA-256 is $AntActual, expected $($AntTargets[$Arch].Sha256)" }
$AntUnpacked = Join-Path $Out "ant-unpacked"
if (Test-Path -LiteralPath $AntUnpacked) { Remove-Item -LiteralPath $AntUnpacked -Recurse -Force }
Expand-Archive -LiteralPath $AntZip -DestinationPath $AntUnpacked
$AntDir = Join-Path $Stage "brain\ant"
New-Item -ItemType Directory -Force -Path $AntDir | Out-Null
foreach ($Name in @("ant.exe", "LICENSE", "LICENSE-MIT")) {
  Copy-Item -LiteralPath (Join-Path $AntUnpacked $Name) -Destination (Join-Path $AntDir $Name)
}
if ($CanRunTarget) {
  $AntSays = & (Join-Path $AntDir "ant.exe") --version
  if ($LASTEXITCODE -ne 0) { throw "the bundled ant.exe does not run" }
  Write-Host "ant: $AntSays"
}

# Nothing in the package may name the checkout or the stage folder: fail the
# build if any file does. The cargo home (the build user's profile) is checked
# in the files we build ourselves: the client, the brain's own package, its
# dist-info and the launcher. Not in the prebuilt PyPI wheels: their Rust
# extensions (cryptography, pydantic-core, rpds-py) are built by their
# maintainers on GitHub-hosted runners and carry that runner's
# C:\Users\runneradmin\.cargo paths, the same string as this runner's cargo
# home but not this machine.
$Needles = @($Root, $Stage) | ForEach-Object { $_; $_.Replace('\', '/') } | Select-Object -Unique
$CargoNeedles = @($CargoHome) | ForEach-Object { $_; $_.Replace('\', '/') } | Select-Object -Unique
$Own = @(Get-ChildItem -LiteralPath (Join-Path $Stage "bin") -Recurse -File) +
  @(Get-ChildItem -LiteralPath $SitePackages -Directory | Where-Object { $_.Name -eq "freefall" -or $_.Name -like "freefall-*.dist-info" } |
    Get-ChildItem -Recurse -File) +
  @(Get-Item -LiteralPath (Join-Path $Stage "freefall-brain.cmd"), (Join-Path $Stage "Freefall.exe"))
if ($Own.Count -lt 3) { throw "the files to check for the cargo home were not found" }
$Hits = @(Get-ChildItem -LiteralPath $Stage -Recurse -File | Select-String -SimpleMatch -Pattern $Needles -List) +
  @($Own | Select-String -SimpleMatch -Pattern $CargoNeedles -List)
if ($Hits) {
  $Hits | ForEach-Object { Write-Host "build path in: $($_.Path)" }
  throw "build-machine paths left in the package (see above)"
}

# What still ships unsigned: the client (until it has a code-signing
# certificate) and the compiled parts of some dependency wheels. Smart App
# Control judges these by reputation, not signature.
$Unsigned = @(Get-ChildItem -LiteralPath $Stage -Recurse -File | Where-Object $PeFilter |
  Where-Object { (Get-AuthenticodeSignature -LiteralPath $_.FullName).Status -ne "Valid" })
Write-Host "not signed ($($Unsigned.Count)):"
$Unsigned | ForEach-Object { Write-Host "  $($_.FullName.Substring($Stage.Length + 1))" }

# Every executable file in the MSI must be native to -Arch: the client, the
# embeddable Python and every compiled dependency. One x64 .pyd in an ARM64
# MSI would fail at import on a user's PC (or run emulated, for an .exe);
# fail here instead. The machine field of the PE header says which it is.
$WantMachine = @{ "x64" = 0x8664; "arm64" = 0xAA64 }[$Arch]
function Get-PeMachine([string] $Path) {
  $fs = [IO.File]::OpenRead($Path)
  try {
    $br = New-Object IO.BinaryReader($fs)
    if ($fs.Length -lt 0x40 -or $br.ReadUInt16() -ne 0x5A4D) { return -1 }  # "MZ"
    $fs.Position = 0x3C
    $pe = $br.ReadInt32()
    if ($pe -lt 0 -or $pe + 6 -gt $fs.Length) { return -1 }
    $fs.Position = $pe
    if ($br.ReadUInt32() -ne 0x00004550) { return -1 }  # "PE\0\0"
    return [int] $br.ReadUInt16()
  } finally {
    $fs.Dispose()
  }
}
# python.org's ARM64 embeddable Python (SHA-256 pinned above) ships
# vcruntime140_1.dll as an x64 DLL (machine 0x8664). It holds only x64 C++
# exception handling (__CxxFrameHandler4), which ARM64 code never links, so
# nothing in an ARM64 package loads it. Leave it out, once no staged binary
# names it.
if ($Arch -eq "arm64") {
  $Fh4 = "vcruntime140_1.dll"
  $Ascii = [Text.Encoding]::ASCII
  $Users = @(Get-ChildItem -LiteralPath $Stage -Recurse -File | Where-Object $PeFilter |
    Where-Object { $_.Name -cne $Fh4 -and $Ascii.GetString([IO.File]::ReadAllBytes($_.FullName)).IndexOf("vcruntime140_1", [StringComparison]::OrdinalIgnoreCase) -ge 0 })
  if ($Users) { throw "these ARM64 files name $Fh4, which the ARM64 package leaves out: $($Users.Name -join ', ')" }
  $X64Only = Join-Path $PyDir $Fh4
  if (Test-Path -LiteralPath $X64Only) {
    if ((Get-PeMachine $X64Only) -ne 0x8664) { throw "$Fh4 in the ARM64 embeddable Python is not the x64 DLL this build expects" }
    Remove-Item -LiteralPath $X64Only
    Write-Host "left out $Fh4 (x64 only; no ARM64 file uses it)"
  }
}
$Foreign = @(Get-ChildItem -LiteralPath $Stage -Recurse -File | Where-Object $PeFilter |
  Where-Object { (Get-PeMachine $_.FullName) -ne $WantMachine })
if ($Foreign) {
  $Foreign | ForEach-Object { Write-Host ("not {0}: {1} (machine 0x{2:X4})" -f $Arch, $_.FullName.Substring($Stage.Length + 1), (Get-PeMachine $_.FullName)) }
  throw "$($Foreign.Count) file(s) in the package are not $Arch binaries (see above)"
}

Write-Host "4/5 MSI (WiX $WixVersion)"
# Keep each pin in its own directory so changing -WixVersion or building
# another release cannot silently reuse the previous wix.exe.
$Tools = Join-Path $Out ("tools\wix-" + [Uri]::EscapeDataString($WixVersion))
if (-not (Test-Path -LiteralPath (Join-Path $Tools "wix.exe"))) {
  dotnet tool install --tool-path $Tools wix --version $WixVersion
  if ($LASTEXITCODE -ne 0) { throw "cannot install WiX $WixVersion" }
}
$Wix = Join-Path $Tools "wix.exe"
$Msi = Join-Path $Out "Freefall-$Version-$Arch.msi"
# The UI extension (license, progress and last pages), pinned to the WiX
# version, in a cache under out\ (wix reads .wix\extensions in the current
# folder) so no extension from this machine's global cache is used.
$UiExt = "WixToolset.UI.wixext/$WixVersion"
$BaExt = "WixToolset.BootstrapperApplications.wixext/$WixVersion"
$Setup = Join-Path $Out "Freefall-Setup-$Version-$Arch.exe"
Push-Location -LiteralPath $Out
try {
  & $Wix extension add $UiExt
  if ($LASTEXITCODE -ne 0) { throw "cannot add $UiExt" }
  & $Wix build (Join-Path $Here "Freefall.wxs") -arch $Arch -ext $UiExt `
    -d "Version=$Version" -d "StageDir=$Stage" -d "LicenseRtf=$LicenseRtf" -o $Msi
  if ($LASTEXITCODE -ne 0) { throw "wix build failed" }

  # One file to double-click: Freefall-Setup-<version>-<arch>.exe, a Burn
  # bundle around this MSI (Bundle.wxs) that ends with a Launch button. Its
  # bootstrapper extension is pinned to the WiX version, like the UI one.
  Write-Host "5/5 setup .exe (WiX bundle)"
  & $Wix extension add $BaExt
  if ($LASTEXITCODE -ne 0) { throw "cannot add $BaExt" }
  & $Wix build (Join-Path $Here "Bundle.wxs") -arch $Arch -ext $BaExt `
    -d "Version=$Version" -d "Msi=$Msi" -d "LicenseTxt=$(Join-Path $Stage 'LICENSE.txt')" -o $Setup
  if ($LASTEXITCODE -ne 0) { throw "wix build of the setup bundle failed" }
} finally {
  Pop-Location
}
if ((Get-PeMachine $Setup) -ne $WantMachine) { throw "the setup .exe is not an $Arch program" }

foreach ($Built in @($Msi, $Setup)) {
  Write-Host "built $Built"
  Write-Host "sha256 $((Get-FileHash -Algorithm SHA256 -LiteralPath $Built).Hash)"
}
Write-Host "Not signed and not published. Install for a test by double-clicking $Setup, or: msiexec /i `"$Msi`""
