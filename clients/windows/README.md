# Freefall for Windows

The Windows client: the shared Rust core (`../core`) plus real Windows
backends. One binary, `freefall-windows`, talks to the brain over the loopback
WebSocket like the macOS app does.

```
freefall-windows [--brain ws://127.0.0.1:8765/v1/session] [--text "..."]
                 [--mode dry-run|background|guide] [--private APP] [--seconds N]
freefall-windows --fake ...      # fake backends, any OS: nothing captured or touched
```

Dry-run is the default. Full screen is the default capture scope; `--private
APP` (the executable name, e.g. `notepad`) binds the session to the topmost
running instance of that app (pid plus process creation time). Background
mode needs `--private APP`: it only acts on the bound app, and a full-screen
session binds none. The client prints what it shares before the first
frame, and Windows draws its yellow capture border around it while the run
lasts. `--private WindowsTerminal` is refused: its tabs can hold other
programs, so the agent could see or type into the wrong one. Start a shell in
a console window of its own (`conhost.exe powershell`) and name the shell.
A Store app is found by its own executable (`Notepad`, `CalculatorApp`), not by
ApplicationFrameHost, which draws every Store app's frame:
`--private ApplicationFrameHost` is refused for that reason. When no window
matches, the error lists the visible windows it considered (title, executable
file name, and why each did not count); titles can name your files, so edit
them before sharing that list.
Esc twice stops everything.

Command results and replies go to stdout. The exit status is 0 when the task
is done, when you stopped it with Esc twice, or when there was no `--text`
(a connection check); 1 when the brain stopped the task, `--seconds` ran out
first or the run failed (no brain, for one), with the reason on stderr; 2 for bad arguments, including a blank
`--text`. The Linux client (`freefall-linux`) shares this runner.

## The app (Freefall.exe)

`Freefall.exe` (`src/bin/app.rs`, `src/gui/`, `src/app/`) is the Start menu
app: a WebView2 panel (`ui/`, embedded in the binary and served in-process
from our own origin only) and a floating drop for the live session. It starts
the brain hidden (`brain\python\python.exe -I -B -m freefall.cli serve`) in a
job object that ends with the app, logs to `%LOCALAPPDATA%\Freefall\logs`,
and reuses a brain already on 127.0.0.1:8765. One instance; closing hides it
to the tray; Ctrl+Space shows it, or after consent starts and ends a session.
The page/host messages are in `ui/CONTRACT.md`.

The live session works in Drive (the real pointer and keyboard) only after
the user's recorded consent, with a brain the app started itself (owner
token), so no other local program can turn Drive on. Before a risky action
the drop asks [Allow] [Don't allow]; no answer by the brain's countdown, or
the session ending, is a no. Moving the mouse with a click, a key or a
scroll takes over at once (a typed line stops mid-way); between the agent's
steps a deliberate mouse move does too, except while a question waits for
the user. Input on Freefall's own windows never counts, and the drop is left
out of screen capture, so the agent never sees or clicks it. Esc twice ends
the session.

Voice: with the Parakeet v3 speech model (downloaded only when the user
clicks, about 671 MB, into `%LOCALAPPDATA%\Freefall\models`), the microphone
opens while a session is open and not muted; voice detection on the PC sends
only utterances, and the brain turns them into text on the PC. On ARM64 there
is no speech model (no onnxruntime wheel): the session is typed.

The `windows-gui` CI workflow runs the debug build on a runner's desktop
against the offline demo brain: consent, the speech download, a spoken
"Open Notepad" (a Windows voice in a WAV file through a debug-only hook; no
microphone is recorded), typing into Notepad after the drop's question, a
takeover by a click mid-typing, a refused Ctrl+W, and Esc twice. The release
build is checked to carry no test hook.

If every build script fails on Windows with `LNK1104: cannot open file
...build_script_build-*.exe`, the checkout path is too long: files under
`clients\target` add about 130 characters, and the linker cannot open paths
over 260. Clone to a shorter path, or point Cargo at a short folder for the
session:

```powershell
$env:CARGO_TARGET_DIR = "C:\ft"
```

## What each part does

| Part | Windows API | Decisions (tested on any OS) |
|---|---|---|
| Process identity, window list | `OpenProcess` + `GetProcessTimes` (exited processes refused), `EnumWindows`, `IsWindowVisible`, `IsIconic`, `DWMWA_CLOAKED`, `DWMWA_EXTENDED_FRAME_BOUNDS` | `winlist.rs` |
| Capture, full screen | Windows.Graphics.Capture monitor item, D3D11 staging readback, WIC JPEG | `frame.rs` (crop, fit the longer edge to 1920) |
| Capture, Private mode | one capture item per top-level window of the target, composited on black; no window or a failed window capture means no frame; `Frame.owner` is the target | `frame.rs` (composite), `winlist.rs` (paint order) |
| Accessibility | `IUIAutomation`, `ElementFromHandleBuildCache` on the target's windows, one cache request (control view, subtree) | `uia.rs` (`to_ax`, rect mapping, re-locating an element) |
| Secure fields | `IsPassword` cached; the value is never in the cache request and is read afterwards for plain fields only, never for a password field or under one; a password field is never acted on by element | `uia.rs` (`reads_value`, `plan_act`) |
| Act, background | `InvokePattern`, `TogglePattern`, `SelectionItemPattern`, `ExpandCollapsePattern`, `ValuePattern.SetValue`, `SetFocus`; raw lines as messages posted to the target's own windows (`WindowFromPoint` checked against the target; keys go to the target thread's focus window, or, when Windows reports none because the app is in the background, its caret window, active window, then topmost window). The pointer never moves. Shortcuts with modifiers need drive mode. | `uia.rs` (`plan_act`), `background.rs`, `winlist.rs` (`first_window`) |
| Act, drive | `SendInput`, every record tagged `EVENT_TAG` in `dwExtraInfo`; typed text goes one character per call with a 15 ms pause at every length (one burst lost and repeated characters in Windows 11 Notepad, and squeezing long lines down to 6 ms still corrupted 2,000-character runs, public #939); the brain refuses a Drive `type` line over 1,000 characters (about 15 s) and tells the model to split it; before each character after the first, a user key or button press, a scroll, lost hooks, a held modifier or another window in front stops the line and lets go of held keys; refused while the user holds left or right Shift, Ctrl, Alt or Win (keys the agent holds itself are left out); in Private mode every point and press must be on the target's window and keys go out only while it is in front; punctuation through `VkKeyScanExW` on the foreground layout | `keys.rs` (`drive`, `pace_typing`, `modifier_guard`, `require_on_target`) |
| Held keys and buttons | what the agent holds (`hold control`, `hold mouse`) is tracked and let go of on Esc twice, takeover, `release all`, a `SendInput` that Windows cuts short (including a character left half typed) and exit; `computer.input.nack` lists what was released | core `plan::Held`, `Input::release_all`; `keys.rs` |
| Esc twice, takeover | `WH_KEYBOARD_LL` and `WH_MOUSE_LL` on their own thread, never swallowing input; the session polls them between brain messages and before every command; if the hook loop fails (`GetMessageW` returns -1) the session stops as if Esc was pressed twice | `hooks.rs`, core `safety.rs`, `session.rs` (`poll_user`) |

Esc twice stops the session in every mode. Takeover (user input interrupting
the agent) applies while commands run or the agent holds a key or button,
and not in background or guide mode, as in the macOS app: the rest of the
batch never runs and held keys are let go.

Esc twice may not reach Freefall while a window running as administrator
has focus: Windows does not pass input meant for an elevated window to a
non-elevated process's hooks. Click a normal window first, or close the
terminal running `freefall-windows`. The client says so before the first frame.

The headless `freefall-windows` has no consent screen, so it refuses
`--mode drive`; Drive runs in the app's live session only (above), where it
is tested on a Windows runner's desktop by the `windows-gui` workflow.

The session sends `platform: "windows"` in `session.create`, so the brain plans
ctrl shortcuts (`cmd` is the Windows key there), the safety gate confirms
Shift+Delete and checks other combos for risk, and typed text goes through
the Windows shell deny rules.

Coordinates: the client is per-monitor DPI aware (v2), so global points are
physical pixels and every display reports scale 1. Full-screen capture uses
the primary monitor (display 1). At startup, `--private APP` picks the monitor
showing the largest part of the app's topmost visible window. It stays on
that monitor for the session. If you move the app to another monitor, start
a new session there.

## Tests

```
make test-windows      # every decision above, on any OS
make check-windows     # the real backends type-check for x86_64-pc-windows-msvc, warnings denied
make test-clients      # plus the real brain: tests/brain_platform.rs checks ctrl is planned for this client
```

`tests/e2e_windows.rs` runs on a real Windows desktop only (the
`windows-latest` CI job sets `FREEFALL_WINDOWS_E2E=1`): it starts the brain
with a scripted fake model and the fixture app (`src/bin/fixture.rs`: a Name
field, a Password field holding a known secret, a button), binds to the
fixture in Private mode, types into the field and presses the button through
UI Automation, and checks that the fixture saw the press, the secret never
appeared in any tree, every read and frame was the fixture's, a full-screen
frame is a JPEG of the primary display, and the hooks turn the user's Esc
twice into a stop while ignoring the agent's own tagged Esc.

## Windows CI coverage

The [CI workflow](../../.github/workflows/ci.yml) runs Clippy and the Rust
client tests on a Windows runner, then the desktop end-to-end tests against
the fixture app: capture, UI Automation and the hooks. The separate `msi` job
builds the installer, then installs, checks and removes it.

Try the release on your own setup and report differences, especially for
particular apps, Windows versions and display configurations.

## Packaging

`packaging/build-msi.ps1` builds `Freefall-<version>-x64.msi` or, with
`-Arch arm64`, `Freefall-<version>-arm64.msi` for Windows 11 on ARM
(Snapdragon and other ARM64 PCs) (WiX 5, pinned):
the release client in `bin\` (added to PATH), the python.org Windows
embeddable Python in `brain\python\` (version and SHA-256 pinned in the
script), the brain and its dependencies next to it, `freefall-brain.cmd`
to start it on loopback, and `freefall.cmd`, the Start menu entry. Only
`bin\` goes on PATH, so `bin\freefall-brain.cmd` runs the brain launcher one
folder up: `freefall-brain.cmd` (arguments pass through, e.g. `--port 8799`)
and `freefall-windows` both work by name in a new terminal (public #1105).

The same build then wraps the MSI in `Freefall-Setup-<version>-<arch>.exe`
(`packaging/Bundle.wxs`, a WiX Burn bundle with the standard bootstrapper
UI): double-click, accept the license, Install, then Launch opens the Start
menu entry. It is one Apps and features entry and installs and removes the
MSI inside it; `check-msi.ps1 -Setup` installs and uninstalls it silently.
Neither file is code-signed yet, so Smart App Control blocks them until
they are.

- **What a user sees.** The installer shows the license, its progress and a
  last page that says where Freefall was installed and that it is in the
  Start menu (WiX's UI extension, pinned to the WiX version). The Start menu
  entry "Freefall" (all users) runs `Freefall.exe` (the app, above);
  `freefall.cmd` stays in the install folder for the console. On first launch, when no API key is in the environment
  or saved, it first offers "Sign in with your Claude Console account": the
  bundled `brain\ant\ant.exe` (Anthropic's `ant` CLI, Apache-2.0, release zip
  pinned by SHA-256) runs `ant auth login`, which opens the browser; no key
  is copied. The brain then asks `ant auth print-credentials --access-token`
  for a short-lived token and sends it only to `https://api.anthropic.com`
  (`freefall.claude_signin`). That is a Console (API) account billed per use;
  a claude.ai Pro or Max plan does not pay for it. Or it asks which service
  to use and for its key (not shown as it
  is typed), and saves the key with Windows DPAPI under
  `%LOCALAPPDATA%\Freefall\keys`, encrypted for that Windows account on that
  PC (`python -m freefall.winkeys`; `setx` would leave it in plain text in
  the registry). The brain loads saved keys only for variables that are not
  already set, and plans with the saved service's default model when the
  configured planner has no key. "D" runs the offline demo instead
  (`--provider fake:demo`; nothing leaves the PC). It starts the brain in its own minimized window through
  `freefall-brain.cmd`, unless a brain already answers. It waits up to a
  minute for the connection check to pass (`freefall-windows --fake` with no
  task: fake backends, so the check installs no input hooks and captures no
  screen), then asks for tasks and runs each one with `freefall-windows` in
  dry-run. `cmd.exe` runs both launchers, so no new program ships for them;
  the build writes them with CRLF line ends. Apps and features lists Freefall
  with a link to this fork on GitHub, and removes it.
- **Updates.** Each time the Start menu entry starts a brain, `freefall.cmd`
  first runs `python -m freefall.winupdate`. It asks this repo's GitHub
  releases once (5-second timeout; one GET with no user or machine id) for a
  published release newer than the installed version (`version.txt` in the
  install folder, written by `build-msi.ps1` from `-Version`). It takes one
  only when the release's `freefall-update.json` is signed (Ed25519) by a key
  in `src/freefall/update_keys.json`. Then it downloads the setup program for
  this PC's architecture into `%LOCALAPPDATA%\Freefall\updates` and keeps it
  only when its size and SHA-256 match the manifest. It runs it with
  `/passive` (a progress bar; Windows asks for permission once) in a window
  of its own, and closes so nothing runs from the install folder while the
  installer replaces it. Freefall reopens when the installer is done. A
  declined or failed install reopens the old version and doesn't ask again
  until the next start. When a brain is already running, the launcher only
  says that an update is waiting. No network, no newer release, or
  `FREEFALL_NO_AUTO_UPDATE=1`: Freefall starts as it is.
- **Shipping an update.** Push a version tag, for example
  `git tag v0.2.1 && git push origin v0.2.1`. `release.yml` builds both
  architectures. With the `FREEFALL_UPDATE_KEY` secret (the private half of
  the key in `update_keys.json`, 32 raw bytes in base64) in the `release`
  environment, it signs `freefall-update.json` with
  `scripts/ci/update_manifest.py` and publishes the release. Installed copies
  pick it up on their next start. Without the secret the release stays a
  draft, and installed copies don't see it. To rotate the key, add the new
  public key to `update_keys.json` and ship a release signed with the old
  one, then change the secret.
- **Install check.** The `msi` CI job and the release job run
  `packaging/check-msi.ps1` on the runner after the build. It installs the
  MSI silently and checks the Apps and features entry (name, version,
  publisher, uninstall command), the Start menu entry and its target, the
  installed files, that the installed brain imports, and, with the PATH a
  new terminal gets, that `freefall-brain.cmd` and `freefall-windows` are
  found by name and the brain starts by name. Then it uninstalls
  and checks that the entry, the Start menu entry and the folder are gone.

- **Signed Python.** Windows Smart App Control, which runs only signed or
  reputable code, blocked the unsigned `_asyncio.pyd` and `_overlapped.pyd` of
  the earlier standalone CPython, so the brain could not start (public #810).
  python.org's embeddable Python is signed, and the build fails unless every
  `.exe`, `.dll` and `.pyd` in it has a valid signature from an exact,
  expected signer, matched by certificate thumbprint and common name: the
  Python Software Foundation for everything except `vcruntime140.dll` and
  `vcruntime140_1.dll`, which are Microsoft's: their own signature ("Microsoft
  Windows Software Compatibility Publisher"), or the Windows system catalog's
  ("Microsoft Windows"), which Windows can report instead because it ships the
  same DLLs. The SHA-256 pin on the archive fixes the files themselves. A
  failed check lists every file that did not match.
- **Hash-locked dependencies:** every dependency is an
  exact pin in `pyproject.toml` (with `pywin32`, mcp's Windows-only
  dependency, under a `sys_platform == 'win32'` marker), installed from
  `scripts/brain-lock-windows.txt` (`python3 scripts/brain_lock.py lock`
  regenerates it with `uv pip compile --python-platform x86_64-pc-windows-msvc
  --generate-hashes`) with `--require-hashes --no-deps`, wheels only, from
  PyPI only, with `PIP_CONFIG_FILE` set to the null device and no `PIP_*`
  variable from the build machine. The build fails if the lock and the pins
  differ or if pip installed anything that is not an exact pin. The embeddable
  Python has no pip, so a host Python of the same minor version installs into
  its `Lib\site-packages` through a throwaway build venv, and the brain itself
  is built offline (`--no-build-isolation --no-index`) with the locked
  setuptools.
- **Only what the brain runs** (`PRUNE_SITE` in
  `scripts/brain_lock.py`). setuptools is left out after the build: its
  unsigned launchers would ship, and its `distutils-precedence.pth` would run
  at every brain start. Of pywin32 only what mcp imports stays: `pywintypes`,
  `win32api`, `win32con` and `win32job` (with `_win32sysloader` and the
  pywintypes DLL). Pythonwin, COM, ISAPI, the service host, the demos, tests,
  headers and the other extension modules are left out. The build, and the
  install check on the installed copy, import these modules and fail if they
  do not load.
- **Still unsigned:** the client and the compiled parts of some dependency
  wheels (cffi, cryptography, msgpack, pillow, pydantic-core, pywin32,
  rpds-py, websockets). The build prints them; Smart App Control judges those
  by reputation. A client you build yourself has no reputation, so with Smart
  App Control on, Windows blocks `freefall-windows.exe` ("An Application
  Control policy has blocked this file") until it is signed with a trusted
  code-signing certificate. New Windows on ARM PCs often ship with Smart App
  Control on (Settings > Privacy & security > Windows Security > App & browser
  control > Smart App Control).
- **ARM64 is native, never mixed:** `-Arch arm64` builds the client for
  `aarch64-pc-windows-msvc`, bundles python.org's embed-arm64 zip (its own
  pinned SHA-256; its Visual C++ runtime DLLs are signed "Microsoft
  Corporation") and installs `win_arm64` wheels from the same hash lock
  (websockets has none and uses its pure-Python wheel). The build fails if any
  `.exe`, `.dll` or `.pyd` in the package is not an ARM64 binary, and the
  install check fails unless the installed client and Python are. The default
  `-Arch` is the build machine's own architecture. Both MSIs share one upgrade
  code, so installing the ARM64 MSI replaces an x64 install (which Windows on
  ARM would run emulated) and the other way round.
- **Isolated brain:** `freefall-brain.cmd` runs `python.exe -I -B`, so user
  site-packages, `PYTHONPATH` and `PYTHONUSERBASE` cannot load code into it.
- **No build-machine paths:** the client is built with `--remap-path-prefix`
  for the checkout and the cargo home, pip installs with `--no-compile`,
  `direct_url.json` and the console-script launchers are removed, byte-code is
  compiled once with
  `python -B -m compileall -f -s <stage> -p brain\python --invalidation-mode unchecked-hash`,
  and the build fails if any staged file still names the checkout, the stage
  folder or the cargo home.

It builds a file; it does not sign, upload or publish. The `msi` CI job runs it
on every pull request, with Python 3.13 as the host, and `msi-arm64` does the
same for `-Arch arm64` on a Windows 11 on ARM runner (`windows-11-arm`): the
bundled ARM64 Python import-checks the brain, and `check-msi.ps1` starts the
installed brain and connects the installed client to it, natively.

```
pwsh clients/windows/packaging/build-msi.ps1 -HostPython python
pwsh clients/windows/packaging/build-msi.ps1 -HostPython python -Arch arm64
```

Cross-building `-Arch arm64` on an x64 PC works (`rustup target add
aarch64-pc-windows-msvc` and the MSVC ARM64 build tools), but that PC cannot
run the ARM64 Python: the build compiles the brain with the host Python and
skips the import checks with a warning. Run `check-msi.ps1` on an ARM64
machine before shipping such an MSI.
