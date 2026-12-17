# Diving

Let any AI agent see and operate the Windows desktop, safely.

Work in progress: see [docs/PLAN.md](docs/PLAN.md) for the implementation plan and status,
and [docs/HANDOFF.md](docs/HANDOFF.md) for the step-by-step guide to the remaining work.
There is no installer yet; build with `cargo build --release` (Rust 1.97, pinned in
`rust-toolchain.toml`) and use `target\release\diving.exe`.

## Connect an agent

Diving is an MCP server. Agent apps that start MCP servers themselves run
`diving mcp`, one process per agent, and talk to it over stdin and stdout.
`diving setup` adds it to an app's settings for you:

```
diving setup --list                     the apps, where their settings are, and whether Diving is in them
diving setup claude-desktop             add Diving to Claude Desktop (also: codex, gemini)
diving setup claude-desktop --dry-run   show the change as a diff, and write nothing
diving setup claude-desktop --remove    take it out again
diving setup claude-code                print the `claude mcp add` command to run
diving setup lmstudio                   show what to paste in LM Studio's mcp.json
diving setup mcp-json --file FILE       another app's mcp.json in the same notation (Cursor's)
```

It saves the settings file next to it first (`….diving-backup`), keeps
everything else in it, changes nothing when Diving is already there, and
writes no keys or passwords: the entry is the path of diving.exe and `mcp`.
Run it from the diving.exe that apps should start (or pass `--exe`), then
restart the app. It will not rewrite a JSON file with comments, which it would
lose; it shows the entry to add by hand instead. By hand, in the common JSON
format (`mcpServers`):

```json
{
  "mcpServers": {
    "diving": {
      "command": "C:\\path\\to\\diving.exe",
      "args": ["mcp"]
    }
  }
}
```

For agent apps that connect to a URL instead, run `diving serve`. It listens on
`http://127.0.0.1:8766/mcp` (only loopback addresses are allowed) and requires
the header `Authorization: Bearer <token>`. The token is created on first start
in `%LOCALAPPDATA%\Diving\http-token`, readable only by your Windows account.

`--fake` serves a simulated desktop instead of yours, to try a client safely.

### Without MCP

`diving tools` prints the tool definitions (JSON, in MCP's form), and
`diving call <tool> [arguments]` runs one call and prints the tool's answer,
with exit code 0 if it worked and 1 if the tool refused or failed. Arguments
are `name=text` or `name:=json` pairs, or one JSON object (inline, `@FILE`, or
`-` for stdin):

```
diving call windows
diving call screenshot window=Notepad --image shot.png
diving call window window=Notepad action=focus
diving call type text="Hello"
diving call click x:=640 y:=400 space=screen
```

The same settings, questions, stop and audit log apply. Each call is a Diving
process of its own, so element refs (`e12`) from one call mean nothing to the
next: across calls, name windows by title and use screen coordinates, or put
several steps in one `batch` call. `diving tools --list` lists the tools by
name.

Settings: `diving config path` prints where the settings file is, `diving
config check` checks it, and `diving config edit` opens it (Diving reads it
when it starts).

## Stay in control

- **Stop every agent:** press Esc twice quickly or Ctrl+Alt+End, click Stop on
  the bar that shows at the top of the screen while an agent acts, choose "Stop
  all agents" in the menu of Diving's notification-area icon, or run
  `diving stop`.
- **Let them act again:** choose "Resume agents…" in that menu, click
  "Resume…" on the bar right after stopping, or run `diving resume`. Each one
  asks you on screen, and only your own click or key press on Resume counts,
  so an agent cannot resume itself.
- **Risky actions ask first:** in the default profile, `assist`, Diving asks
  before risky actions (sending, deleting, typing into password fields,
  reading the clipboard, starting shells). Allow, Allow for this session
  (this agent only), or Deny; Deny is the default, and no answer within a
  minute denies. Only your own click or key press counts: clicks and keys
  that programs make are ignored, and the question says so.
- **Take over at any time:** a key press, mouse click or wheel scroll of yours
  interrupts an agent's typing or clicking. Agents act again only after you
  have left the mouse and keyboard alone for a moment.
- **See what is happening:** `diving status` says whether agents are stopped and
  which agent is acting. Every tool call, stop (with its reason) and resume
  is logged as JSON lines in `%LOCALAPPDATA%\Diving\logs`.
- **Settings:** `%APPDATA%\Diving\config.toml`, written with comments on first
  start.

Limits to know:

- Diving governs what agents do through Diving. An agent that also has a
  general shell runs as you and can work around it (script its own clicks,
  reset the stop). Do not give a desktop agent an unrestricted shell if you
  need the stop to bind.
- Diving's questions count only real mouse, keyboard, touch and pen input.
  The on-screen keyboard, voice control and a screen reader's default
  action are input made by programs, so they cannot answer them: use Tab to
  reach a button, then Space.
- A stop lasts while any Diving process runs. When every agent app has
  closed its Diving server, the next one starts unstopped, and until then
  `diving stop` says there is nothing to stop.

## When something does not work

Run `diving doctor`. It checks the settings, the audit log folder, your
desktop session, screen scaling, UI Automation, screen capture, the
emergency stop keys, text recognition, the stop and the tray icon, and says
how to fix what is wrong. It exits with 1 if a check failed; `--json` gives
the same report for scripts. The checks change nothing you would notice.
