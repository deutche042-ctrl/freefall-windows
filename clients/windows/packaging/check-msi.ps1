<#
.SYNOPSIS
  Install the built Freefall MSI, check what a user sees, then remove it.

.DESCRIPTION
  For a throwaway Windows machine (the msi CI job), run as administrator. It
  installs the MSI silently and checks:
  - Apps and features lists Freefall (an uninstall entry named Freefall, with
    its version and the uninstall command);
  - the Start menu entry "Freefall" points at Freefall.exe in the install folder;
  - the installed files are there, and the client and the bundled Python are
    native to the MSI's architecture (x64 or arm64);
  - when this machine can run them: the installed brain imports, with the
    parts of pywin32 that mcp uses, and the installed client connects to the
    installed brain (fake backends: no input hooks, nothing captured);
  - and the installed app: Freefall.exe opens its window with no console
    window, starts the installed brain hidden (the offline demo, from a
    throwaway profile), and the brain ends with the app (its job object);
    -Shots saves a screenshot of the app window;
  - removing it takes away the entry, the Start menu entry and the folder;
  - then the same for the setup .exe around it, when this machine can run it:
    a quiet install lists one visible Freefall in Apps and features (the
    bundle; the MSI inside it is hidden), puts Freefall in place, and a quiet
    uninstall removes all of it.
  Both msiexec logs are written next to the MSI.

.EXAMPLE
  pwsh clients/windows/packaging/check-msi.ps1 -Msi clients/windows/packaging/out/Freefall-0.3.0-x64.msi
#>
param(
  [Parameter(Mandatory = $true)] [string] $Msi,
  # Default: the version in the file name build-msi.ps1 gives it.
  [string] $Version = "",
  # Default: the architecture in that file name.
  [ValidateSet("", "x64", "arm64")] [string] $Arch = "",
  # The setup .exe built with it. Default: Freefall-Setup-<version>-<arch>.exe
  # next to the MSI, checked when it is there.
  [string] $Setup = "",
  # A folder for a screenshot of the installed app's window. Default: none.
  [string] $Shots = ""
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Msi = (Resolve-Path -LiteralPath $Msi).Path
$NameMatch = (Split-Path -Leaf $Msi) -match '^Freefall-(\d+\.\d+\.\d+)-(x64|arm64)\.msi$'
if (-not $Version) {
  if (-not $NameMatch) { throw "pass -Version: no version in the file name $Msi" }
  $Version = $Matches[1]
}
if (-not $Arch) {
  if (-not $NameMatch) { throw "pass -Arch: no architecture in the file name $Msi" }
  $Arch = $Matches[2]
}
$HostArch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
# An ARM64 Windows runs ARM64 and (emulated) x64 programs; an x64 one x64 only.
$CanRun = ($Arch -eq "x64") -or ($HostArch -eq "Arm64")
Write-Host "checking the $Arch MSI on a $HostArch machine"

# The machine field of a PE file's header: 0x8664 x64, 0xAA64 arm64.
function Get-PeMachine([string] $Path) {
  $fs = [IO.File]::OpenRead($Path)
  try {
    $br = New-Object IO.BinaryReader($fs)
    if ($fs.Length -lt 0x40 -or $br.ReadUInt16() -ne 0x5A4D) { return -1 }
    $fs.Position = 0x3C
    $pe = $br.ReadInt32()
    if ($pe -lt 0 -or $pe + 6 -gt $fs.Length) { return -1 }
    $fs.Position = $pe
    if ($br.ReadUInt32() -ne 0x00004550) { return -1 }
    return [int] $br.ReadUInt16()
  } finally {
    $fs.Dispose()
  }
}
$Logs = Split-Path -Parent $Msi
$InstallDir = Join-Path $env:ProgramFiles "Freefall"
$Shortcut = Join-Path $env:ProgramData "Microsoft\Windows\Start Menu\Programs\Freefall.lnk"
$UninstallKeys = @(
  "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*",
  "HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*"
)

function Get-AppsEntry {
  @(Get-ItemProperty -Path $UninstallKeys -ErrorAction SilentlyContinue |
    Where-Object { $_.PSObject.Properties["DisplayName"] -and $_.DisplayName -ceq "Freefall" })
}

function Invoke-Msiexec([string[]] $Arguments) {
  $p = Start-Process -FilePath "msiexec.exe" -ArgumentList $Arguments -Wait -PassThru
  # 3010: done, a restart is needed to finish; 1641: done, a restart was started.
  if ($p.ExitCode -notin @(0, 3010, 1641)) { throw "msiexec $($Arguments -join ' ') exited with $($p.ExitCode)" }
}

if (Get-AppsEntry) { throw "Freefall is already installed on this machine; this check needs a clean one" }

Add-Type -Namespace FreefallCheck -Name Win -MemberDefinition @"
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowW(string cls, string title);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);
[DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr value);
[StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
[DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hwnd, IntPtr hdc, uint flags);
public delegate bool EnumProc(IntPtr hwnd, IntPtr lParam);
[DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc proc, IntPtr lParam);
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassNameW(IntPtr hwnd, System.Text.StringBuilder s, int n);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr hwnd, System.Text.StringBuilder s, int n);
public static System.Collections.Generic.List<string> WindowsOf(uint pid) {
  var found = new System.Collections.Generic.List<string>();
  EnumWindows((h, l) => {
    uint p; GetWindowThreadProcessId(h, out p);
    if (p == pid) {
      var c = new System.Text.StringBuilder(256); GetClassNameW(h, c, 256);
      var t = new System.Text.StringBuilder(512); GetWindowTextW(h, t, 512);
      found.Add(c + " '" + t + "' visible=" + IsWindowVisible(h));
    }
    return true;
  }, IntPtr.Zero);
  return found;
}
"@

# Why the installed app showed no window: its windows, its log, and the screen.
function Show-AppTrouble([System.Diagnostics.Process] $App, [string] $AppProfile) {
  Write-Host "the app's windows:"
  [FreefallCheck.Win]::WindowsOf([uint32]$App.Id) | ForEach-Object { Write-Host "  $_" }
  foreach ($f in @("app.log", "brain.log")) {
    $p = Join-Path $AppProfile "Freefall\logs\$f"
    if (Test-Path -LiteralPath $p) {
      Write-Host "$f, last lines:"
      Get-Content -LiteralPath $p -Tail 20 | ForEach-Object { Write-Host "  $_" }
    }
  }
  if ($Shots) {
    New-Item -ItemType Directory -Force -Path $Shots | Out-Null
    Add-Type -AssemblyName System.Drawing, System.Windows.Forms
    $b = [Windows.Forms.SystemInformation]::VirtualScreen
    $Bmp = New-Object Drawing.Bitmap $b.Width, $b.Height
    $G = [Drawing.Graphics]::FromImage($Bmp)
    $G.CopyFromScreen($b.Left, $b.Top, 0, 0, $Bmp.Size)
    $Bmp.Save((Join-Path $Shots "no-window-$Arch.png"), [Drawing.Imaging.ImageFormat]::Png)
    $G.Dispose(); $Bmp.Dispose()
  }
}

# Brain processes (python.exe serving freefall.cli) started from the install folder.
function Get-InstalledBrain {
  @(Get-CimInstance Win32_Process -Filter "Name = 'python.exe'" |
    Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($InstallDir) -and "$($_.CommandLine)" -match "freefall\.cli" })
}

function Get-ConsoleWindow {
  @("ConsoleWindowClass", "CASCADIA_HOSTING_WINDOW_CLASS") | ForEach-Object {
    $h = [FreefallCheck.Win]::FindWindowW($_, [NullString]::Value)
    if ($h -ne [IntPtr]::Zero -and [FreefallCheck.Win]::IsWindowVisible($h)) { $_ }
  }
}

# The installed app, as the Start menu entry opens it, in a throwaway profile
# set to the offline demo (no keys, no network model): its window, no console,
# the installed brain started hidden, and that brain gone once the app ends.
function Test-InstalledApp {
  $AppProfile = Join-Path $Logs "app-profile"
  if (Test-Path -LiteralPath $AppProfile) { Remove-Item -LiteralPath $AppProfile -Recurse -Force }
  New-Item -ItemType Directory -Force -Path (Join-Path $AppProfile "Freefall") | Out-Null
  [IO.File]::WriteAllText((Join-Path $AppProfile "Freefall\app.json"), '{"mode":"dry-run","demo":true,"consented":false}')
  $ConsolesBefore = @(Get-ConsoleWindow)
  $OldLocal = $env:LOCALAPPDATA
  $env:LOCALAPPDATA = $AppProfile
  try {
    $App = Start-Process -FilePath (Join-Path $InstallDir "Freefall.exe") -WorkingDirectory $InstallDir -PassThru
  } finally {
    $env:LOCALAPPDATA = $OldLocal
  }
  try {
    $Hwnd = [IntPtr]::Zero
    for ($i = 0; $i -lt 60; $i++) {
      Start-Sleep -Milliseconds 500
      if ($App.HasExited) { throw "the installed Freefall.exe exited with $($App.ExitCode)" }
      $Hwnd = [FreefallCheck.Win]::FindWindowW("Freefall.App.Window", [NullString]::Value)
      if ($Hwnd -ne [IntPtr]::Zero -and [FreefallCheck.Win]::IsWindowVisible($Hwnd)) { break }
    }
    if ($Hwnd -eq [IntPtr]::Zero -or -not [FreefallCheck.Win]::IsWindowVisible($Hwnd)) {
      Show-AppTrouble $App $AppProfile
      throw "the installed Freefall.exe showed no window within 30 s"
    }
    Write-Host "installed app: its window is shown"
    $Brains = @()
    for ($i = 0; $i -lt 90 -and -not $Brains; $i++) {
      Start-Sleep -Seconds 1
      $Brains = @(Get-InstalledBrain)
    }
    if (-not $Brains) { throw "the installed app did not start the installed brain within 90 s" }
    Write-Host "installed app: started the installed brain (pid $($Brains[0].ProcessId))"
    $Log = Join-Path $AppProfile "Freefall\logs\brain.log"
    for ($i = 0; $i -lt 60; $i++) {
      if ((Test-Path -LiteralPath $Log) -and (Get-Content -LiteralPath $Log -Raw) -match "listening|ws://") { break }
      Start-Sleep -Seconds 1
    }
    if (-not (Test-Path -LiteralPath $Log)) { throw "the installed app's brain wrote no brain.log" }
    Write-Host "installed app: brain.log, last lines:"
    Get-Content -LiteralPath $Log -Tail 5 | ForEach-Object { Write-Host "  $_" }
    $NewConsoles = @(Get-ConsoleWindow | Where-Object { $_ -notin $ConsolesBefore })
    if ($NewConsoles) { throw "a console window opened with the app: $($NewConsoles -join ', ')" }
    Write-Host "installed app: no console window"
    if ($Shots) {
      Start-Sleep -Seconds 3
      New-Item -ItemType Directory -Force -Path $Shots | Out-Null
      [void][FreefallCheck.Win]::SetProcessDpiAwarenessContext([IntPtr](-4))
      Add-Type -AssemblyName System.Drawing
      $r = New-Object FreefallCheck.Win+RECT
      [void][FreefallCheck.Win]::GetWindowRect($Hwnd, [ref]$r)
      $Bmp = New-Object Drawing.Bitmap ($r.Right - $r.Left), ($r.Bottom - $r.Top)
      $G = [Drawing.Graphics]::FromImage($Bmp)
      # The window itself, even under another one (a runner's first-run
      # privacy screen stays on top): PW_RENDERFULLCONTENT draws WebView2 too.
      $Dc = $G.GetHdc()
      $Printed = [FreefallCheck.Win]::PrintWindow($Hwnd, $Dc, 2)
      $G.ReleaseHdc($Dc)
      if (-not $Printed) { $G.CopyFromScreen($r.Left, $r.Top, 0, 0, $Bmp.Size) }
      $Bmp.Save((Join-Path $Shots "installed-app-$Arch.png"), [Drawing.Imaging.ImageFormat]::Png)
      $G.Dispose(); $Bmp.Dispose()
      Write-Host "installed app: screenshot in $Shots"
    }
  } finally {
    if (-not $App.HasExited) { Stop-Process -Id $App.Id -Force }
  }
  # Killing the app closes its job object, which ends the brain with it.
  for ($i = 0; $i -lt 20 -and (Get-InstalledBrain); $i++) { Start-Sleep -Milliseconds 500 }
  if (Get-InstalledBrain) { throw "the installed brain outlived the app" }
  Write-Host "installed app: the brain ended with the app"
}

Write-Host "install"
Invoke-Msiexec @("/i", "`"$Msi`"", "/qn", "/norestart", "/l*v", "`"$(Join-Path $Logs 'install.log')`"")

$Entry = @(Get-AppsEntry)
if ($Entry.Count -ne 1) { throw "Apps and features: expected one Freefall entry, found $($Entry.Count)" }
$Entry = $Entry[0]
if ($Entry.DisplayVersion -ne $Version) { throw "Apps and features: version $($Entry.DisplayVersion), expected $Version" }
if ($Entry.Publisher -ne "Freefall") { throw "Apps and features: publisher '$($Entry.Publisher)'" }
if (-not ($Entry.UninstallString -match "MsiExec\.exe")) { throw "Apps and features: no uninstall command ($($Entry.UninstallString))" }
Write-Host "Apps and features: $($Entry.DisplayName) $($Entry.DisplayVersion)"

foreach ($f in @("Freefall.exe", "freefall.cmd", "freefall-brain.cmd", "bin\freefall-brain.cmd", "bin\freefall-windows.exe", "brain\python\python.exe", "LICENSE.txt")) {
  if (-not (Test-Path -LiteralPath (Join-Path $InstallDir $f))) { throw "missing after install: $f" }
}
# Updates compare the release against this file (freefall.winupdate).
$Stamped = [IO.File]::ReadAllText((Join-Path $InstallDir "version.txt")).Trim()
if ($Stamped -ne $Version) { throw "version.txt says '$Stamped', expected $Version" }
Write-Host "version.txt: $Stamped"
$WantMachine = @{ "x64" = 0x8664; "arm64" = 0xAA64 }[$Arch]
foreach ($f in @("Freefall.exe", "bin\freefall-windows.exe", "brain\python\python.exe", "brain\python\python313.dll", "brain\ant\ant.exe")) {
  $m = Get-PeMachine (Join-Path $InstallDir $f)
  if ($m -ne $WantMachine) { throw ("{0} is machine 0x{1:X4}, not {2}" -f $f, $m, $Arch) }
}
Write-Host "native ${Arch}: the app, the client and the bundled Python"
# The app is a Windows GUI program (subsystem 2): no console window opens.
$AppBytes = [IO.File]::ReadAllBytes((Join-Path $InstallDir "Freefall.exe"))
$PeAt = [BitConverter]::ToInt32($AppBytes, 0x3C)
$Subsystem = [BitConverter]::ToUInt16($AppBytes, $PeAt + 24 + 68)
if ($Subsystem -ne 2) { throw "Freefall.exe has subsystem $Subsystem, not 2 (Windows GUI)" }
if ([Text.Encoding]::ASCII.GetString($AppBytes).Contains("FREEFALL_APP_TEST_DIR")) { throw "the installed Freefall.exe carries the test hook" }
Write-Host "Freefall.exe: a GUI program, no test hook"

# What a user types in a new CMD window finds both commands on PATH (public
# #1105: freefall-brain.cmd was only in the install folder, not on PATH). A new
# terminal reads PATH from the registry; this process still has the old one.
# The installer adds bin\ to the machine PATH (System="yes"), and the
# uninstall takes it away again (public #1131).
function Get-MachinePathEntries {
  @(([Environment]::GetEnvironmentVariable("Path", "Machine") + "") -split ";" |
    Where-Object { $_ } | ForEach-Object { $_.TrimEnd("\") })
}
$BinDir = Join-Path $InstallDir "bin"
if ((Get-MachinePathEntries) -notcontains $BinDir) { throw "machine PATH is missing $BinDir" }
# cmd.exe and where.exe look in the current folder before PATH: run from one
# with no launcher in it, so only the installed copy can answer (public #1131).
Push-Location -LiteralPath $env:TEMP
$OldPath = $env:Path
$env:Path = [Environment]::GetEnvironmentVariable("Path", "Machine") + ";" + [Environment]::GetEnvironmentVariable("Path", "User")
try {
  foreach ($Name in @("freefall-brain.cmd", "freefall-windows.exe")) {
    $Found = @(& where.exe $Name 2>$null)
    if ($LASTEXITCODE -ne 0 -or -not $Found) { throw "$Name is not on PATH after install" }
    $Want = Join-Path $BinDir $Name
    if ($Found[0].Trim() -ne $Want) { throw "$Name resolves to '$($Found[0])', expected '$Want'" }
    Write-Host "on PATH: $Name -> $($Found[0])"
  }
  if ($CanRun) {
    # By name, through the bin\ launcher, to the brain: it answers --help.
    $Help = & cmd.exe /d /c "freefall-brain.cmd --help" | Out-String
    if ($LASTEXITCODE -ne 0 -or $Help -notmatch "usage") { throw "freefall-brain.cmd --help by name failed: $Help" }
    Write-Host "freefall-brain.cmd by name: starts the brain"
  }
} finally {
  $env:Path = $OldPath
  Pop-Location
}
# The launchers keep CRLF line ends (cmd can miss a goto label in LF-only files).
$Launcher = [IO.File]::ReadAllText((Join-Path $InstallDir "freefall.cmd"))
if ($Launcher -match "[^\r]`n") { throw "freefall.cmd was installed with LF-only line ends" }

if (-not (Test-Path -LiteralPath $Shortcut)) { throw "no Start menu entry at $Shortcut" }
$Link = (New-Object -ComObject WScript.Shell).CreateShortcut($Shortcut)
$Want = Join-Path $InstallDir "Freefall.exe"
if ($Link.TargetPath -ne $Want) { throw "the Start menu entry points at '$($Link.TargetPath)', expected '$Want'" }
Write-Host "Start menu: Freefall -> $($Link.TargetPath)"

$Python = Join-Path $InstallDir "brain\python\python.exe"
if ($CanRun) {
  & $Python -I -B -c "import freefall.cli, pywintypes, win32api, win32con, win32job, mcp.os.win32.utilities; print('installed brain imports')"
  if ($LASTEXITCODE -ne 0) { throw "the installed brain does not import" }
  # The Claude Console sign-in: the bundled ant.exe runs, and the brain finds
  # it (freefall.claude_signin.ant_path) next to its Python.
  & (Join-Path $InstallDir "brain\ant\ant.exe") --version
  if ($LASTEXITCODE -ne 0) { throw "the installed ant.exe does not run" }
  $Found = & $Python -I -B -c "from freefall import claude_signin; print(claude_signin.ant_path())"
  if ($LASTEXITCODE -ne 0 -or "$Found".Trim() -ne (Join-Path $InstallDir "brain\ant\ant.exe")) {
    throw "the installed brain does not find its ant.exe (found '$Found')"
  }

  # The installed client reaches the installed brain, as the Start menu
  # entry's connection check does: --fake (no input hooks, no capture) and no
  # task, so it only connects. A port of its own, so a brain already running
  # on 8765 cannot answer in its place.
  $Port = 8799
  $Client = Join-Path $InstallDir "bin\freefall-windows.exe"
  $Brain = Start-Process -FilePath $Python -ArgumentList @("-I", "-B", "-m", "freefall.cli", "serve", "--port", "$Port") `
    -PassThru -WindowStyle Hidden -RedirectStandardOutput (Join-Path $Logs "brain.out.log") -RedirectStandardError (Join-Path $Logs "brain.err.log")
  try {
    $Connected = $false
    for ($i = 0; $i -lt 60 -and -not $Connected; $i++) {
      Start-Sleep -Seconds 1
      if ($Brain.HasExited) { throw "the installed brain exited with $($Brain.ExitCode): see brain.err.log next to the MSI" }
      & $Client --fake --brain "ws://127.0.0.1:$Port/v1/session" *> $null
      $Connected = ($LASTEXITCODE -eq 0)
    }
    if (-not $Connected) { throw "the installed client did not connect to the installed brain within a minute" }
    Write-Host "the installed client connects to the installed brain"
  } finally {
    if (-not $Brain.HasExited) { Stop-Process -Id $Brain.Id -Force }
  }

  Test-InstalledApp
} else {
  Write-Warning "this $HostArch machine cannot run $Arch programs: the brain and client were not started (run this on an $Arch machine)"
}

Write-Host "uninstall"
Get-Process -Name "Freefall" -ErrorAction SilentlyContinue | Stop-Process -Force
Invoke-Msiexec @("/x", "`"$Msi`"", "/qn", "/norestart", "/l*v", "`"$(Join-Path $Logs 'uninstall.log')`"")
if (Get-AppsEntry) { throw "Apps and features still lists Freefall after uninstall" }
if (Test-Path -LiteralPath $Shortcut) { throw "the Start menu entry is still there after uninstall" }
if (Test-Path -LiteralPath $InstallDir) { throw "$InstallDir is still there after uninstall" }

$SetupAsked = [bool]$Setup
if (-not $Setup) { $Setup = Join-Path $Logs "Freefall-Setup-$Version-$Arch.exe" }
if (-not (Test-Path -LiteralPath $Setup)) {
  if ($SetupAsked) { throw "no setup .exe at $Setup" }
  Write-Host "no setup .exe at ${Setup}: only the MSI was checked"
} elseif (-not $CanRun) {
  Write-Warning "this $HostArch machine cannot run the $Arch setup .exe: it was not checked"
} else {
  $WantMachine = @{ "x64" = 0x8664; "arm64" = 0xAA64 }[$Arch]
  if ((Get-PeMachine $Setup) -ne $WantMachine) { throw "the setup .exe is not an $Arch program" }
  function Invoke-Setup([string[]] $Arguments) {
    $p = Start-Process -FilePath $Setup -ArgumentList $Arguments -Wait -PassThru
    if ($p.ExitCode -notin @(0, 3010, 1641)) { throw "setup $($Arguments -join ' ') exited with $($p.ExitCode)" }
  }
  # Apps and features shows entries without SystemComponent=1.
  function Get-VisibleEntry {
    @(Get-AppsEntry | Where-Object { -not ($_.PSObject.Properties["SystemComponent"] -and $_.SystemComponent -eq 1) })
  }
  Write-Host "setup .exe: install"
  Invoke-Setup @("/quiet", "/norestart", "/log", "`"$(Join-Path $Logs 'setup-install.log')`"")
  $Visible = @(Get-VisibleEntry)
  if ($Visible.Count -ne 1) { throw "setup .exe: expected one visible Freefall in Apps and features, found $($Visible.Count)" }
  if ($Visible[0].DisplayVersion -ne $Version) { throw "setup .exe: version $($Visible[0].DisplayVersion), expected $Version" }
  foreach ($f in @("Freefall.exe", "freefall.cmd", "bin\freefall-windows.exe", "brain\python\python.exe")) {
    if (-not (Test-Path -LiteralPath (Join-Path $InstallDir $f))) { throw "setup .exe: missing after install: $f" }
  }
  if (-not (Test-Path -LiteralPath $Shortcut)) { throw "setup .exe: no Start menu entry" }
  Write-Host "setup .exe: Apps and features: $($Visible[0].DisplayName) $($Visible[0].DisplayVersion)"
  Write-Host "setup .exe: uninstall"
  Invoke-Setup @("/uninstall", "/quiet", "/norestart", "/log", "`"$(Join-Path $Logs 'setup-uninstall.log')`"")
  if (Get-AppsEntry) { throw "setup .exe: Apps and features still lists Freefall after uninstall" }
  if (Test-Path -LiteralPath $InstallDir) { throw "setup .exe: $InstallDir is still there after uninstall" }
  Write-Host "setup .exe: PASS"
}
Write-Host "install check: PASS"
