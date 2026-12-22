# Diving: implementation plan

Diving is an open-source Windows application that lets any AI agent see and
operate the Windows desktop through MCP, a command line, or a built-in agent
loop, with permission controls, an emergency stop and a full audit log.

This document is the plan written before any code, kept up to date as phases
complete. Status markers: `[x]` done and tested, `[~]` done, verified only
partly (see the note), `[ ]` not done.

## 1. What the reference projects are, and what they mean for this one

| | OpenAI Skydive | Freefall | REA |
|---|---|---|---|
| What it is | Voice/text computer-use mode in the ChatGPT macOS app (launched 2026-12-14) | Open-source voice + screen agent, "talk, it clicks" | Reverse-engineering toolkit for agents ("Reverse Engineer Anything") |
| Platforms | macOS only | macOS; Windows and Linux in preview | macOS, Linux, Windows (analysis host) |
| Models | OpenAI only | Any (OpenAI, Anthropic, Gemini, OpenRouter, local) | Agent-agnostic (MCP) |
| How it sees | Continuous video stream of the desktop | Change-gated frame stream + accessibility tree | Not applicable: it inspects binaries, not live UIs |
| How it acts | Drives the cursor and keyboard | Accessibility actions ("background") or real input ("drive") | Does not act on GUIs |
| Agent interface | Built into ChatGPT | Own planner + `freefall mcp` server | MCP server + CLI |
| Licence | Proprietary | MIT | MIT |

Sources: news coverage of the Skydive launch (the OpenAI page itself was not
reachable from the build environment), the Freefall and REA repositories at
the commits studied (`4367cb8`, `8238022`).

### Evaluation of REA as the foundation

The request names REA as the primary development foundation. Study of the
code shows a premise problem: **REA is not a desktop-control framework.** It
is a 161k-line TypeScript MCP server for reverse engineering (Hopper, Ghidra,
IDA, .NET, Electron, firmware). It has no screen capture, no UI Automation
client and no input injection, and its own contributor rules
(`AGENTS.md`) state that integrations do not control a GUI and that target
execution or injection needs a maintainer scope decision. Forking it would
mean carrying a Node runtime and a large unrelated codebase while writing all
desktop-control code from scratch anyway, which works against the
"minimal resource consumption" and "reliable" objectives.

Decision: serve the outcome (a reliable, agent-agnostic Windows control app)
and use REA as the foundation **for design and interoperation, not as the
code base**:

1. **Tool design principles** adopted from REA's `docs/development/tool-design.md`
   and `AGENTS.md`: agent-first results (smallest sufficient answer with its
   limitations), typed failures with a concrete recovery step, fail-closed
   integration, boundary facts interpreted once, explicit lifecycle ownership,
   additive and idempotent configuration changes with backups.
2. **UI-framework detection** ported from REA's
   `desktopApplicationProjection.ts` markers (Qt, wxWidgets, GTK, SDL,
   Electron, .NET/WPF, Unity...), applied to a running process's loaded
   modules, so Diving can tell the agent which automation strategy fits an
   app (accessibility tree vs. vision + OCR). Attributed in
   `THIRD_PARTY_NOTICES.md`.
3. **Private runtime files** modelled on REA's `WindowsPrivateRuntime`: the
   HTTP token file is created with a user-only DACL at creation time.
4. **Companion use**: Diving and REA are both MCP servers; an agent can use
   REA to understand how an app works and Diving to operate it. Documented in
   the README.

Freefall's Windows client (Rust, MIT) is the closest prior art for code, but
its own README states that none of its Windows backends has run on a real
Windows machine. It is used as a design reference (pitfalls: paced Unicode
typing for Windows 11 Notepad, tagging injected input, never swallowing hook
events, failing safe when hooks die), not as verified code.

## 2. Decisions

| Area | Decision | Why |
|---|---|---|
| Language | Rust (stable 1.97), one Cargo workspace | Memory-safe code that injects input; ~5 MB binary, ~10 MB RAM idle; Microsoft's `windows` crate covers UIA, GDI, SendInput, WinRT OCR; cross-compiles from Linux |
| Windows API | `windows` 0.101 (Microsoft) | Official projection, full UIA COM surface |
| MCP | `rmcp` 3.15 (official Rust SDK, spec 2026-07-28) | Spec-current stdio and Streamable HTTP without hand-rolled protocol code |
| Perception | UI Automation tree first (CacheRequest, one cross-process batch), screenshots (GDI) with optional set-of-marks labels, Windows.Media.Ocr fallback | Accessibility gives exact, DPI-independent targets that work in the background; vision covers apps without accessibility |
| Action | UIA patterns (Invoke, Toggle, Value, SelectionItem, ExpandCollapse, ...) first; SendInput (tagged) fallback | Patterns do not move the user's pointer; real input covers everything else |
| Process model | One process per connected agent (`diving mcp`), lazily activated: no hooks, tray icon or overlay until the first tool call; cross-process stop event and actor lease | No resident daemon or IPC to fail; idle MCP servers cost nothing; one agent acts at a time |
| UI | Native Win32: tray icon, capture-excluded "agent is active" pill with Stop, click-through target highlight, Diving's own confirmation window | No web runtime; overlay never appears in the agent's screenshots |
| Config | TOML at `%APPDATA%\Diving\config.toml`, commented defaults written on first run | Human-editable, diffable |
| Logs | JSONL audit per session at `%LOCALAPPDATA%\Diving\logs`, optional screenshots, HTML report | Replayable record of what every agent did |
| Packaging | Per-user MSI (WiX, built on the Windows CI runner) and portable ZIP | No admin rights needed; enterprise-friendly silent install |
| Licence | MIT | Compatible with Freefall (MIT) and REA (MIT) |

## 3. Architecture

```
 Claude Desktop / Claude Code / Codex / Cursor / VS Code / LM Studio / ...   any LLM (cloud or local)
        |  MCP stdio            |  MCP Streamable HTTP (loopback + token)            |  diving run
        v                       v                                                    v
 +-----------------------------------------------------------------------------------------------+
 | diving.exe                                                                                    |
 |  MCP server (rmcp) / CLI / agent loop (OpenAI-compatible, Anthropic providers)                |
 |        |                                                                                      |
 |  Engine (OS-neutral, crates/diving-core)                                                      |
 |   tool schemas + argument validation -> policy (profile, app rules, risk) -> confirmation     |
 |   -> lease + stop checks -> platform call -> audit record -> result (text + image)            |
 |   element refs (e12), screenshot coordinate maps, per-connection grants, rate limits          |
 |        |                                                                                      |
 |  Platform trait  <---  FakePlatform (tests, --fake demo on any OS)                            |
 |        |                                                                                      |
 |  WindowsPlatform (crates/diving-windows)                                                      |
 |   UIA thread (MTA, cache requests, element store)   capture (GDI BitBlt / PrintWindow)        |
 |   input (SendInput, tagged, paced Unicode)          windows, processes, monitors, DPI         |
 |   hook thread (LL keyboard/mouse: Esc Esc, takeover) hotkey, stop event, actor lease          |
 |   UI thread (tray, pill, highlight, questions)      OCR (WinRT), clipboard, launch            |
 +-----------------------------------------------------------------------------------------------+
```

Crates:

- `crates/diving-core`: no `unsafe`, no OS calls. Geometry and DPI maps,
  key-combo grammar, element tree model and compact serialization, image
  scaling/encoding/annotation/masking, policy and risk engine, safety state
  machine, audit log, config, tool definitions, the `Platform` trait, the
  `Engine`, and `FakePlatform`.
- `crates/diving-windows`: `WindowsPlatform`, the only crate with Windows
  `unsafe` code; compiled for Windows only.
- `crates/diving`: the console binary `diving` (CLI, MCP stdio/HTTP, agent
  loop).
- `crates/diving-app`: the GUI binary `diving-app` (the tray from sign-in;
  its logic is `diving_windows::app`). Current layout:
  [ARCHITECTURE.md](ARCHITECTURE.md).

## 4. Tool surface (MCP and CLI share it)

Observation (read-only): `observe` (window list + element outline with refs
+ optional screenshot), `screenshot`, `find`, `read` (text, value, OCR),
`windows`, `status`, `wait` (element, window, text or screen change).

Action: `click`, `type`, `key`, `scroll`, `drag`, `move_mouse`,
`element` (UIA pattern actions), `window` (focus, minimize, maximize,
restore, close, move, resize), `launch`, `clipboard`, `batch` (several steps
in one call, stops at the first failure).

Targets are element refs from the latest observation (`e12`, preferred) or
x/y in the coordinate space of the latest screenshot, so DPI scaling never
leaks into the agent's coordinates. Every failure carries a code
(`stale_ref`, `denied_by_policy`, `declined_by_user`, `stopped_by_user`,
`target_elevated`, `secure_desktop`, `busy`, `timeout`, `not_found`, ...)
and a recovery step.

## 5. Safety model

- Profiles: `observe` (no actions), `assist` (default: risky actions need
  confirmation), `strict` (every action needs confirmation), `autonomous`
  (no confirmations; deny rules still apply). `dry_run` validates and logs
  without acting.
- Risk rules: element names (send, delete, pay, purchase, transfer,
  uninstall, ...), typing into password fields, Enter or newlines in
  terminals, launching shells and script hosts, chosen key combos, rate
  limits. App deny list (password managers, credential and UAC UIs by
  default) for both acting and seeing: denied apps are masked in screenshots
  and never read. Password field values are never read; their pixels are
  masked.
- Confirmations are native dialogs owned by Diving. Agents cannot act on
  Diving's own windows (in every Diving process: by program name and by
  the `Diving.` window-class prefix), and a dialog button only counts when
  the click or key press was physical (not injected by any program).
  Default answer is deny; unanswered dialogs time out as deny. The dialog
  is Diving's own window with its own message loop, not a TaskDialog: the
  loop sees where each press comes from (the input queue or a program's
  posted message, hardware or injected, sent by another thread) and drops
  every press that is not the user's before a button sees it.
- Emergency stop: Esc pressed twice (by the user or any program other than
  Diving; stopping is always safe), a configurable hotkey (default
  Ctrl+Alt+End), the tray menu, or the Stop button on the pill. A
  stop releases held keys and buttons, cancels in-flight calls and blocks
  every Diving process until the user resumes. Only the user resumes:
  every way to resume needs a physical click on Diving's own prompt, and no
  text an agent sees names a way to resume. Injected input is refused
  while the input hooks are not running; Windows removes a hook silently
  when it once answers too slowly, so Diving checks before each input that
  its hooks still see its own events and re-installs them if not.
- Takeover: a key press, mouse-button press or wheel scroll that is not
  Diving's own (the user's, or another program's; plain mouse moves do not
  count) during an injected-input action aborts it and
  pauses injected input until the user is idle; UIA pattern actions keep
  working because they do not touch the user's input.
- MCP over HTTP is off by default; when on it binds to loopback only,
  requires a random bearer token (stored with a user-only DACL) and rejects
  foreign `Origin` headers.
- Windows boundaries respected, not bypassed: UIPI (elevated apps), secure
  desktop (UAC, lock screen), Ctrl+Alt+Del.

## 6. Phases and exit criteria

`docs/HANDOFF.md` breaks the open phases into verifiable steps and lists
the rules and safety invariants for whoever continues the work.

Load-bearing piece first: real-Windows verification is only possible on
GitHub Actions `windows-latest` (no Windows machine is reachable from the
build environment), so Phase 0 proves that channel before anything depends
on it.

- [x] **Phase 0: verification channel.** Workspace skeleton, a Windows probe
  binary, CI on `windows-latest` that runs it against the runner's desktop.
  Exit: CI shows UIA, EnumWindows, GDI capture and SendInput working on the
  runner, and results are readable from the build environment.
  *Result (CI run 49793849336): session 2, input desktop "Default", UIA root
  "Desktop 1", 68 top-level windows, a 1024x768 GDI capture with 879
  distinct colours, and SendInput moved the cursor exactly to (341, 256).*
- [x] **Phase 1: OS-neutral core.** Geometry, keys, tree, image, policy,
  safety, audit, config, tool schemas, Engine + FakePlatform. Exit: unit and
  engine tests pass on Linux and Windows.
  *101 tests pass on Linux and on Windows (CI run 49800343422). Review fixes: a
  covered window is raised only after permission; typing facts fall back to
  the foreground window; an allow list also limits `launch`.*
- [x] **Phase 2: Windows platform.** Capture, UIA, input, windows/processes,
  hooks, hotkey, stop event, lease, OCR, clipboard, launch. Exit: end-to-end
  tests on the CI runner against a fixture app (type, click, toggle, read
  back, password never read, stop via Esc Esc, agent's own Esc ignored).
  *17 desktop tests pass against `diving-fixture` on the runner (CI run
  49825251504): form filling with Unicode and emoji, password never returned and
  masked in screenshots and OCR, UIA toggle/set_value/invoke, exact pointer
  pixels across the screen, Esc Esc and Ctrl+Alt+End from another process,
  the agent's own Esc ignored, key and wheel takeover, the cross-process
  stop and actor lease, clipboard and paste, launch argument quoting,
  window actions, scroll, drag, a covered window raised before a click, and
  OCR. Review fixes: `replace` empties fields through the value pattern
  (classic edit fields ignore Ctrl+A), and the safety section now matches
  the hook re-arming the code does.*
- [x] **Phase 3: MCP.** rmcp server over stdio and Streamable HTTP with
  token/Origin checks. Exit: protocol tests with an rmcp client on Linux
  (FakePlatform) and a stdio session against the real platform on CI.
  *Result (CI run 49852275384): `diving mcp`, `diving serve`, `diving stop` and
  `diving status`. Protocol tests with the rmcp client pass on Linux and
  Windows: 18 tools with annotations, results with images, typed errors with
  their next step, cancelling a call, an agent leaving mid-call, the audit
  log naming each agent, HTTP refusing a missing or wrong token (401) and a
  foreign Origin or Host (403). On the runner, an agent fills in the
  fixture's form through `diving mcp`, and `diving stop` ends a running
  `type` part-way. Review fixes: calls carry their caller under the
  engine's lock (concurrent HTTP agents were logged under each other's
  names); "allow for this session" answers belong to one connection and
  end with it (they were shared by every HTTP agent, forever); queued calls
  wait as futures, not threads, and a call cancelled in the queue is still
  logged; ending an HTTP session cancels its calls at once instead of
  after rmcp's 5 s drain; stray stdout prints fail clippy; agent names
  cannot fake lines or reorder text.*
- [x] **Phase 4: Safety UI.** Tray, pill, highlight, confirmations
  with the physical-input check. Exit: CI test that an injected click cannot
  answer a confirmation; manual checklist in `docs/TESTING.md`.
  *Result (CI run 50018299061, commit 1a27bfa: 31 desktop tests, 5 MCP desktop
  tests, 126 core tests): agents cannot see or act on Diving's own windows
  in any Diving process. While an agent acts, a pill names it and its
  action, with a Stop button, and an outline surrounds the target; both
  stay out of screenshots and move out of the way of a click. One tray
  icon per Windows session (the next process takes over) stops every
  agent, offers Resume while stopped, and opens the logs, the settings and
  an About box. A confirmation is Diving's own window, and only the user's
  own click or key press answers it: presses that a program injects,
  posts or sends are ignored and logged (through `diving mcp`:
  `an_agent_cannot_answer_its_own_question`), a press before the question
  has been in front for a second does not count, and a timeout, stop or
  cancel denies. The tray, the pill and `diving resume` all resume only
  through the same kind of question, one at a time per session. The
  manual checklist for what CI cannot check is `docs/TESTING.md`. Review
  fixes: stops and resumes were missing from the audit log (now recorded
  once per change by a writer thread, so the keyboard hook never waits
  for the disk; a second pass on concurrency added the stop already in
  force when a server starts and the last records before it exits);
  confirmation timeouts of 1 to 4 s were accepted, though nobody can
  answer before the question arms (now 5 s at least); the pill's Resume
  offer was cut from 8 s to 2.5 s when the stopped action ended.*
- [x] **Phase 5: agent loop, CLI, setup.** `diving run` with OpenAI-compatible
  (OpenAI, OpenRouter, Ollama, LM Studio, vLLM, Gemini) and Anthropic
  providers; `doctor`, `setup` (backed-up, idempotent client config),
  `logs`/`report`, CLI one-shots. Exit: provider tests against a local mock
  server; setup tests on fixture config files.
  *Result (CI runs 50020163868 for 5.1, 50022675828 for 5.2, 50025989973
  for 5.3, 50212673716 for 5.4, 50213987554 for 5.5, 50834391722 for
  the closing commit): `diving call`, `diving tools` and `diving config` drive
  the tools from a terminal; `diving doctor` checks the settings, the audit
  log folder, the stop keys, the agent apps, the built-in agent and the
  desktop, and ran on the runner's desktop; `diving setup` writes Claude
  Desktop, Codex CLI and Gemini CLI settings with a backup and no change
  when run twice (fixture files), registers with Claude Code by its own
  command and prints snippets for the rest. `diving run` drives the tools
  with Anthropic's Messages API or any Chat Completions service: tested
  against local mock servers for both request shapes (byte-identical
  history so caching works, thinking echoed verbatim, images), retries by
  the SDKs' rules (429 retried, a spending cap not), a stop or Ctrl+C
  ending a run within 3 s, max steps, refusals, truncation and the 30 MiB
  request guard. Keys come from the environment or Windows Credential
  Manager (`diving config set-key`) and never appear in output or logs.
  `diving logs` lists, shows and follows sessions; `diving report` writes a
  page with no scripts that escapes everything from the screen. Not
  verified here: a run against the real Anthropic or OpenAI services (no
  key on CI), and the manual checklist sections 8 and 9 of
  `docs/TESTING.md`. Review fixes: an HTTP redirect could have carried the
  API key to another host (redirects are not followed now); a failed
  connection printed its whole error chain (now the innermost cause, with a
  hint); `diving logs --follow` stayed on a finished session (it moves on
  to the newer one); `privacy.record_screenshots` was documented but read
  by nothing (now a masked picture of the desktop after each action that
  was let through, named by `diving logs`, linked from the report, which
  links only paths of the form Diving writes and never changes the
  coordinates the agent's x/y refer to); `diving doctor` said nothing about
  the built-in agent (now an `agent` row: model, address and where the key
  comes from, never the key, without contacting the service); the docs
  named an unverified Ollama model and overstated how long a stop lasts
  after a run.*
- [x] **Phase 6: packaging and docs.** MSI + ZIP built in CI, install and
  uninstall checked on the runner; README, architecture, security, tools,
  configuration, development docs. Exit: CI installs the MSI, runs
  `diving doctor` and an MCP session from the installed copy, uninstalls
  cleanly.
  *Progress: 6.1 `diving-app` (CI run 50849859805, after a fix: the agent
  process's tray must not offer Quit); 6.2–6.5 release build, MSI (WiX
  5.0.2), ZIP and install test: exit criterion met in CI run 50850890722;
  6.6 docs (CI run 50852779801). Left: 6.7, three review rounds.*
  *6.7 round 1, safety and security (every §3.4 invariant against its
  tests): (1) an agent typing into Notepad through Diving could loosen
  `config.toml` (profile, deny list, stop keys), effective at the next
  start: now every loosening change waits for the user's own press
  (`diving config accept`), the accepted settings are sealed with DPAPI,
  and `doctor`, `config check` and the session log list what waits
  (`diving_core::guard`, invariant 15); (2) the same edit could set
  `agent.base_url` and `api_key_env = "ANTHROPIC_API_KEY"` and send the
  user's key to any server on the next `diving run`: both are guarded;
  (3) `diving config set-key` took its default host from that unguarded
  `base_url`, so the user could save their key for the agent's server:
  it now uses the guarded value; (4) invariant 4 (no input while the stop
  hooks are down) had no test: `no_input_is_sent_while_the_stop_keys_are_not_armed`,
  mutation-checked.*
  *6.7 round 2, reliability and performance, measured on the CI runner
  (job 156969732063, commit 52c420f): (1) nothing tested an app that
  stops answering: with the fixture's UI thread blocked
  (`--hang-after`), `observe` of it ends in 4.0 s with a timeout error,
  then `windows` takes 2 ms, a screenshot 2.1 s, and `observe` of another
  app 42 ms (`a_hung_app_does_not_hold_up_diving`); (2) each call to an
  app that never answers could strand one more UI Automation thread
  (8 MB stack reserved): now at most 4 (`workers_stuck_in_hung_apps_are_capped`);
  (3) huge trees were untested: a 3000-item list is observed in 0.95 s
  as 287 items in 14.6k characters, and `find` reaches item 2999 in
  0.79 s (`a_huge_list_is_cut_short_and_read_quickly`); (4) idle cost was
  unmeasured: an idle `diving mcp`, after its first action started UI
  Automation, the hooks and the UI thread, used no measurable CPU over
  10 s (below the 15.6 ms resolution of process times) with a 27.3 MB
  working set (`an_idle_server_uses_almost_no_cpu_or_memory`).*
  *Not simulated: a slow machine against Windows' time limit for
  low-level hooks; the liveness check before input re-arms a removed hook
  (HANDOFF §6 follow-ups).*
  *6.7 round 3, install, upgrade, uninstall and docs (Package job
  156981506397, run 50860693089, commit f1a2405, all jobs green):
  (1) installing a rebuilt MSI of the same version added a second
  "Diving" beside the first, and msiexec still exited 0: now
  `AllowSameVersionUpgrades`, tested by installing the same version built
  again; (2) the upgrade test itself was wrong: PowerShell names ignore
  case, so build.ps1's `-Version` was overwritten by `$version` and the
  "next" MSI was 0.1.0 again: the parameter is `-SetVersion`; (3) upgrading
  over a running `diving-app` was untested, and identical binaries would
  not even be replaced: the next MSI now carries changed programs, and CI
  checks that the running `diving-app.exe` is replaced, msiexec exits 0
  without a restart, and one Diving of the new version remains; (4) the
  README said to quit Diving before upgrading (not needed), and did not
  mention SmartScreen on the unsigned installer, `diving setup --remove`
  before uninstalling (agent apps would start a removed program), or
  running setup again after moving the ZIP's folder.*
  *Phase 6 exit criterion met: CI installs the MSI, runs `diving doctor`
  and an MCP session from the installed copy, upgrades it and uninstalls
  cleanly.*

Each phase ends with a self-review pass (at least three concrete weaknesses
found and fixed) before the next starts.

## 7. Testing strategy

1. Unit tests for every OS-neutral decision (Linux, and again on Windows CI).
2. Engine tests on `FakePlatform`: policy, confirmations, stop, refs,
   coordinate maps, audit contents, MCP round trips with an rmcp client.
3. Cross-compilation of the Windows crate on Linux (`x86_64-pc-windows-gnu`)
   with warnings denied, as a fast local gate.
4. Real Windows end-to-end tests on `windows-latest` against a fixture app
   built in this repo (edit box, password box, checkbox, button, list), plus
   the MCP stdio server and the installed MSI.

## 8. Known risks and limits

- The CI runner is Windows Server, not Windows 11 desktop: Store apps, the
  new Notepad and some OCR languages are absent there. Fixture-based tests
  avoid depending on them; Windows 11 specifics need a manual pass
  (`docs/TESTING.md`).
- Binaries are unsigned: SmartScreen warns, and Smart App Control (Windows
  11, when on) can block them until they are signed. The release workflow has
  a signing step that runs when a certificate secret is configured.
- Accessibility coverage varies by app: Electron and Chromium expose web
  content when an accessibility client asks, Java needs the Java Access
  Bridge, games and canvases need vision + OCR. Diving reports which case
  applies.
- A non-elevated Diving cannot control elevated windows (UIPI), and the Esc
  Esc stop may not see keys typed into an elevated window. Both are reported,
  not bypassed.
