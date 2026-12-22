# Architecture

Diving is one Rust workspace that builds two Windows programs:

- `diving.exe`: a console program. Agent apps start `diving mcp` (MCP over
  stdin and stdout); `diving serve` offers MCP over HTTP on a loopback
  address; `diving run` is a built-in agent; the other commands (`call`,
  `tools`, `doctor`, `setup`, `logs`, `report`, `stop`, `resume`, `status`,
  `config`) are for people and scripts.
- `diving-app.exe`: a GUI program with no window of its own. It shows the
  tray icon from sign-in, before any agent starts Diving.

```
 Claude Desktop / Claude Code / Codex / Gemini CLI / LM Studio / ...      any model (cloud or local)
        |  MCP stdio             |  MCP Streamable HTTP (loopback + token)        |  diving run
        v                        v                                                v
 +----------------------------------------------------------------------------------------------+
 | diving.exe (crates/diving)                                                                   |
 |  mcp.rs (rmcp server)   http.rs (diving serve)   agent/ (Anthropic, Chat Completions)       |
 |  control.rs (terminal commands)  doctor.rs  setup.rs  clients.rs  logs.rs  tooldoc.rs         |
 |        |                                                                                     |
 |  Engine (crates/diving-core, OS-neutral, no unsafe)                                          |
 |   tool schemas + argument checks -> policy (profile, app lists, risk) -> question            |
 |   -> stop and lease checks -> platform call -> audit record -> result (text + image)         |
 |   element refs (e12), screenshot coordinate maps, per-connection grants, rate limit          |
 |        |                                                                                     |
 |  Platform trait  <---  FakePlatform (tests, and --fake on any OS)                            |
 |        |                                                                                     |
 |  WindowsPlatform (crates/diving-windows, the only crate with Windows unsafe code)            |
 |   UI Automation thread        capture (GDI) and masking       input (SendInput, tagged)      |
 |   hook thread (Esc Esc, takeover)  stop event  actor lease     windows, processes, DPI       |
 |   UI thread (tray, activity bar, outline, questions)  OCR (WinRT)  clipboard  launch         |
 +----------------------------------------------------------------------------------------------+
 diving-app.exe (crates/diving-app): diving_windows::app, the tray only
```

## Crates

| Crate | What it holds |
|---|---|
| `diving-core` | Everything that is not Windows: geometry and DPI maps, the key-combination grammar, the element tree and its compact text form, image scaling, encoding, labels and masks, the policy and risk rules, the safety state (stop, user input), the audit log, the settings, the tool definitions, the `Platform` trait, the `Engine`, and `FakePlatform`. Compiled and tested on every OS. |
| `diving-windows` | `WindowsPlatform`, and Diving's own windows (tray, activity bar, outline, questions). Its pure helpers (argument quoting, coordinate maths, the tray's pictures and text, the question's layout) are compiled and tested on every OS. |
| `diving` | `diving.exe`. |
| `diving-app` | `diving-app.exe`. |

## A tool call

1. The agent's app sends `tools/call` (MCP) or the built-in agent picks a
   tool. `mcp.rs` hands it to the engine on a blocking thread, with the
   connection's cancel token.
2. The engine parses the arguments against the tool's schema, refuses
   everything but `status` while stopped, and checks the desktop (locked or
   secure desktop: refused).
3. It resolves the target (an element ref, a window, a point in the latest
   screenshot) and asks the policy: deny, allow, or ask. The policy knows
   the app (deny, read-only and allow lists), the element (password field,
   risky words), the keys and the program to start. Asking goes to the UI
   thread's question, which counts only the user's own press.
4. Before input, the engine waits for the user to pause, takes the actor
   lease (one agent acts at a time in the session), shows the activity bar
   and outline, and checks for a stop between steps.
5. The platform acts; the engine waits for the UI to settle and reports what
   changed (focus, and a screenshot if asked).
6. Every call becomes one audit record: arguments (secrets redacted), the
   decision and its reasons, the outcome, the duration, and (with
   `privacy.record_screenshots`) a masked picture.

## Processes and what they share

Each agent app starts its own `diving mcp`. Diving processes in one Windows
session coordinate through named kernel objects (all under `Local\`):

| Object | Purpose |
|---|---|
| `Diving.Stop.v1` (event) | The emergency stop: signaled while stopped. Every process mirrors it into its own safety state. It exists while some Diving process has it open; `diving-app` keeps it from sign-in. |
| `Diving.StopReason.v1` (shared memory) | Why the stop was pressed. |
| `Diving.Actor.v1` (mutex), `Diving.ActorInfo.v1` (shared memory) | The actor lease: which agent holds the desktop and who it is; the others wait or are refused. |
| `Diving.Resume.v1` (mutex) | One resume question at a time. |
| `Diving.Tray.v1` (mutex) | Which process shows the tray icon; the next one takes over when it ends. |
| `Diving.App.v1` (mutex) | One `diving-app` per session. |

Every window class Diving registers starts with `Diving.`, and the policy
treats those windows, and the programs `diving.exe` and `diving-app.exe`,
as off-limits to agents in every process.

## Files

| What | Where |
|---|---|
| Settings | `%APPDATA%\Diving\config.toml` ([CONFIGURATION.md](CONFIGURATION.md)) |
| Audit logs and recorded screenshots | `%LOCALAPPDATA%\Diving\logs` |
| The settings last used, sealed (DPAPI) | `%LOCALAPPDATA%\Diving\accepted-settings.bin` ([why](CONFIGURATION.md#changes-that-let-agents-do-more-wait-for-your-ok)) |
| HTTP token | `%LOCALAPPDATA%\Diving\http-token` (your account only) |
| Saved API keys | Windows Credential Manager, `Diving/<host>` |
| Programs (MSI) | `%LOCALAPPDATA%\Programs\Diving` |

`DIVING_HOME` moves the settings and the data to one folder (tests, portable
use).

## Design choices

- **Accessibility first.** Agents act on element refs from UI Automation,
  which are more reliable than coordinates; screenshots and coordinates are
  the fallback, mapped exactly between screenshot pixels and the screen.
- **One policy for every interface.** MCP, HTTP, the CLI and the built-in
  agent all call the same engine, so no interface has a way around the
  policy, the stop or the log.
- **The user is the only authority.** Questions and resumes count only
  physical input; what agents see never names a way to resume.
- **Small and idle when idle.** No service: `diving mcp` runs only while
  its agent app runs. It installs the input hooks only before its first
  input and starts its UI thread only when it has something to show.
  `diving-app` runs only the tray.

[SECURITY.md](../SECURITY.md) has the threat model; [TOOLS.md](TOOLS.md)
the tools.
