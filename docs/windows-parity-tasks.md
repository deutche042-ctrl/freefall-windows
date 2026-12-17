# Windows parity: 100-step task list

Derived from the original macOS repository (`walidboulanouar/freefall`, main at 0.3.0)
and the Windows app branch (`freefall-windows`, Freefall.exe). Every line is a
feature or check the macOS original has, mapped to the Windows app.

Status: `[x]` done and verified (CI or test), `[~]` in progress / partial, `[ ]` open.

## A. Sync with upstream 0.3.0 (brain + clients)

1. [x] Merge upstream 0.3.0 (owner token, disclosure, consent, model picks, Windows client fixes) into the Windows branch.
2. [x] Owner-token handshake moved to `freefall_client_core::owner`; app passes `owner_token` (GUI, live session, CLI).
3. [x] Disclosure + consent before the first frame in the CLI (`consent::Gate`, `disclosure::line`).
4. [x] Refusal hints for Windows Background input (`off_target_window` → pointer/keyboard hints).
5. [x] Data-folder report in `doctor` (`datadir.report`).
6. [x] `keep_local` (local planner keeps safety check + STT local) and `--only-named-hosted`.
7. [x] `--app-provider` and model picks (`model_picks.json`).
8. [x] Packaged MSI check adapted to Freefall.exe installer (`scripts/ci/check_msi.py`).
9. [x] Static C runtime (`+crt-static`) in the MSI build.
10. [x] Leak gate allows placeholder test users; reviewed gitleaks false positive in `.gitleaksignore`.
11. [ ] Upstream open PR #1737: thinking off honoured by more servers (chat_template_kwargs), room to think, empty-reply reasons.
12. [ ] Upstream open PR #1505: adaptive reasoning (effort per turn) — optional.
13. [ ] Upstream open PR #1639: least-thinking settings for Claude planners.
14. [ ] Upstream open PR #458: preserve first SSE event after a UTF-8 BOM.
15. [ ] Upstream open PR #1869: Windows launcher stops when port 8765 is held instead of second brain.
16. [ ] Upstream open PR #1262: no extra Return across typing chunks.
17. [ ] Upstream open PR #1766: prompt teaches `\\` for typed backslashes.
18. [ ] Upstream open PR #1193: refocus target app after a terminal confirm on Windows.
19. [ ] Upstream open PR #752: refresh monitor layout every capture cycle.
20. [ ] Upstream open PR #753: refuse focus-stealing UIA actions in Background mode.
21. [ ] Upstream open PR #806: say what first capture did; print session log at exit.
22. [ ] Upstream open PR #1543 / #1622: type emoji/accents as whole glyphs, 20 UTF-16 units, held modifiers.
23. [ ] Upstream PRs #546 / #1026 / #1825: OpenCode provider (local or hosted) — folded into Custom Provider.
24. [ ] Upstream PRs #1738 / #1813 / #1871 / #1244 / #1648 / #448: custom OpenAI-compatible provider with model list, address, key, headers.
25. [ ] Upstream PR #1826 / #1775: release only from a green commit.
26. [ ] Upstream issue #1783 / #1266: GraphicsCaptureSession failures explained plainly (elevated / unsupported).
27. [ ] Upstream issue #748: stale monitor bounds fixed in the Windows client.
28. [ ] Upstream issue #1240: Private mode finds a visible Notepad window.
29. [ ] Upstream issue #748/#1733: frame queued before a click not counted as a change after.
30. [ ] Upstream issue #1797: Windows Defender gate covers quoted service names and sc targets.

## B. Custom provider + thinking levels (user requirement)

31. [ ] Custom provider config: name, OpenAI-compatible base URL, model, optional key, optional headers.
32. [ ] `custom:` provider vendor registered in `providers/__init__.py` and `config.py`.
33. [ ] Custom provider uses the OpenAI Chat Completions adapter (`/chat/completions`), streaming + images.
34. [ ] Custom provider key optional (local server needs no key) and never sent when empty.
35. [ ] Base URL validation: loopback http allowed, remote http refused unless allowed.
36. [ ] Model discovery: `GET /models` on the custom server with a timeout; manual model ID fallback.
37. [ ] Thinking/reasoning level setting: off / low / medium / high / server default.
38. [ ] Per-provider reasoning level in config (`[reasoning]` or per vendor entries), not only one global.
39. [ ] OpenAI-compatible payload: `reasoning_effort` + `chat_template_kwargs` when off; extra tokens when thinking on.
40. [ ] Anthropic: minimum thinking per known model; thinking budget when a level is set.
41. [ ] Gemini: thinking config per level (minimal/low/high, budget 0 for off).
42. [ ] Ollama: think on/off still respected; per-model override.
43. [ ] Brain CLI: `freefall models --custom` / `doctor` line for the custom provider.
44. [ ] Windows app Settings > Provider: Custom provider form (address, model, key, thinking level).
45. [ ] Windows app Setup (first run) offers Custom provider (local OpenCode / any OpenAI-compatible server).
46. [ ] Windows app remembers the custom provider in `%LOCALAPPDATA%\Freefall\app.json`.
47. [ ] Custom provider test button: one tiny request, plain words on success/failure.
48. [ ] Thinking level shown on the Settings screen and sent to the brain on start/restart.
49. [ ] No bundled or downloaded models: no built-in model is fetched on install or first run.
50. [ ] Speech model download is opt-in only (never automatic), and the app works fully without it.

## C. Brain features from the macOS original

51. [ ] Instant commands (scroll, next tab, zoom, press, click, type, open, again) work on Windows.
52. [ ] Command streaming: each line runs as soon as it is complete.
53. [ ] Decision model options: local heuristic, OpenAI Decisions, structured, Gemini decisions.
54. [ ] Live mode (Gemini Live, OpenAI Realtime) available from the brain server.
55. [ ] MCP server (`freefall mcp`) over stdio/HTTP loopback with bearer token.
56. [ ] `freefall mcp` tools: observe, run task, status, wait task (#1941).
57. [ ] Six clocks timing log + `freefall replay`.
58. [ ] `freefall bench` capture + provider latency.
59. [ ] Speech-to-text options: hosted (OpenAI, DeepSeek, Gemini), local Whisper server, on-PC model.
60. [ ] Spoken language (`stt_language`) for planner and transcription.
61. [ ] Safety gate: confirmations for send/delete/pay/credentials; deny rules; Esc twice.
62. [ ] Takeover: mouse/keyboard stops the agent (Drive + dry-run; not Background).
63. [ ] Password field values never read or sent (UIA `IsPassword`).
64. [ ] Per-app notes (`freefall notes`) and their CLI JSON.
65. [ ] Task list/history stored in `tasks.sqlite` and shown to planner.
66. [ ] Update check + manifest verification (`freefall update`).
67. [ ] `freefall doctor` covers Windows permissions, keys, displays, local servers, datadir.
68. [ ] Config from `%APPDATA%\freefall\config.toml` or `~/.config/freefall/config.toml` + env.
69. [ ] `freefall serve` loopback-only by default, `--allow-network` opt-in.
70. [ ] Graceful brain shutdown with the app (job object), clean SIGTERM (#1934).
71. [ ] Windows saved keys via DPAPI (`freefall.winkeys`), used by brain on start.
72. [ ] Claude Console sign-in through bundled `ant` CLI (no key paste).
73. [ ] Windows shell deny rules (powershell, cmd, sc, wmic, etc.) in gate.
74. [ ] Cross-check: prompt teaches Windows paths and ctrl shortcuts.

## D. Windows client (Rust) parity

75. [ ] Windows.Graphics.Capture full-screen and per-window (Private) capture.
76. [ ] Change-gated capture: downscale, JPEG, timestamped; no frame spam.
77. [ ] UI Automation element tables (cache request, control view, subtree).
78. [ ] Background actions: Invoke/Toggle/SelectionItem/ExpandCollapse/Value/SetFocus + posted messages.
79. [ ] Drive actions: SendInput tagged, paced typing, modifier guard, on-target check.
80. [ ] Held keys/buttons tracked and released on Esc twice, takeover, release all, exit.
81. [ ] Low-level hooks for Esc twice + takeover, never swallowing input.
82. [ ] Process identity check (pid + creation time); elevated target hint.
83. [ ] Multi-monitor: per-monitor DPI v2, physical pixels, monitor chosen for Private target.
84. [ ] Private mode binds one app; frames + reads limited to it.
85. [ ] `open` launcher resolves known folders without running a command line.
86. [ ] `--private`, `--mode`, `--text`, `--seconds`, `--yes`, `--fake` CLI flags.
87. [ ] Exit codes: 0 done/connection check, 3 another Freefall, 2 bad args, 1 failure.
88. [ ] Client prints disclosure line before first frame.
89. [ ] Clippy warnings denied, tests on x64 + arm64 runners.
90. [ ] E2E on a real Windows desktop in CI (fixture app, UIA, capture, hooks).

## E. Windows app (Freefall.exe + WebUI)

91. [ ] Single-instance window, tray icon (Open/Quit), Ctrl+Space global hotkey.
92. [ ] Hidden brain start, brain.log, restart/retry, error screen with Open log.
93. [ ] Main panel: header, status pill, task field, mode switch, Now/Earlier.
94. [ ] Live session: floating drop, voice detection, status words, typed fallback.
95. [ ] Consent screen before the first session; speech model opt-in download.
96. [ ] Confirmations on the overlay (Allow / Don't allow); answer by button only.
97. [ ] Settings: provider, keys, sign-in, voice, updates, version, quit.
98. [ ] UI redesign: professional layout, consistent design tokens, light + dark, keyboard + focus states, accessibility labels.
99. [ ] App tests: on-screen test on the Windows runner + screenshots artifact.
100. [ ] Production installer built on GitHub: MSI + Setup .exe (x64 and arm64), installed + checked on runners, published release with SHA256SUMS, SBOM and provenance.
