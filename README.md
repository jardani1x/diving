# Diving

Let any AI agent see and operate the Windows desktop, safely.

Diving is an MCP server for Windows 10 (version 2004 or later) and
Windows 11. An agent connected to it can read the screen the way a screen
reader does (UI Automation), take screenshots, and click, type, scroll and
start apps. You keep control: risky actions ask you first, Esc twice stops
every agent, private apps are hidden from them, and every action is logged.
It works with any agent app that speaks MCP (Claude Desktop, Claude Code,
Codex, Gemini CLI, LM Studio, Cursor, ...) and with any model behind it,
in the cloud or on your PC; `diving run` is a built-in agent for Claude or
any service with OpenAI's Chat Completions API.

## Install

Download `diving-<version>-x64.msi` and run it. The installer is not
signed yet, so Windows SmartScreen may say it does not know the
publisher: choose "More info", then "Run anyway", if you got the file
from this project. It installs for your Windows account only, without
administrator rights:

- `diving.exe` and `diving-app.exe` go to `%LOCALAPPDATA%\Programs\Diving`,
  which is added to your PATH (open a new terminal to use `diving`);
- `diving-app` shows Diving's icon in the notification area from sign-in,
  so you can stop agents before any is connected. It is in the Start menu
  as "Diving"; its menu can run `diving doctor` and quit.

A newer MSI replaces the installed version, also while Diving runs; the
tray icon keeps running the earlier version until you quit it or sign in
again. Uninstall it from Settings > Apps. Run `diving setup <app>
--remove` before that for each agent app you added it to, or the app
will try to start a `diving.exe` that is gone. Your settings and logs
stay (see [Files](docs/ARCHITECTURE.md#files)).

Prefer no installer? `diving-<version>-x64.zip` holds the same two
programs: unzip it anywhere. Nothing is added to PATH or to sign-in.
Agent apps start Diving from the folder you ran `diving setup` in, so run
it again if you move the folder.

Then run `diving doctor` to check that everything works, and connect an
agent as below.

To build from source, see [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md).

## Documentation

- [docs/TOOLS.md](docs/TOOLS.md): the tools agents get, and their arguments
- [docs/CONFIGURATION.md](docs/CONFIGURATION.md): every setting
- [SECURITY.md](SECURITY.md): what Diving protects against, what it cannot, and how to report a problem
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): how it works
- [docs/TESTING.md](docs/TESTING.md): the tests to run by hand before a release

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
when it starts). Changes that let agents do more, such as the profile
`autonomous`, wait until you run `diving config accept` and answer its
question: an agent could have typed them into the file. Every setting is
in [docs/CONFIGURATION.md](docs/CONFIGURATION.md).

### Logs and reports

Every Diving session writes an audit log: each tool call with its decision
and outcome, each stop and resume, and each `diving run`.

```
diving logs                    # the sessions, newest first
diving logs last               # one session's records (an id or part of one works too)
diving logs --follow           # watch new records as agents act
diving report last -o run.html # one session as a page to open or share
diving logs --open             # the logs folder in Explorer
```

The report is a single HTML file with no scripts. Window titles and typed
text in it are shown as plain text, so a page that put markup in its title
cannot run anything in the report. Logs are kept for `log_retention_days`
(14). They hold typed text unless `log_typed_text = false`.

With `record_screenshots = true` under `[privacy]`, Diving also saves a
picture of the desktop after each action it let through, in a
`session-<id>` folder next to the log; `diving logs` names each picture and
the report links to it. The pictures are masked as screenshots for agents
are (private apps and password fields blacked out) and are deleted with
their session's log. The setting is off by default: every action then
costs one more screen capture.

### Built-in agent

`diving run "task"` gives a task to Diving's own agent: a model service
decides each step and Diving carries it out, under the same settings,
questions, stop and audit log as any agent. The steps go to stderr; the
answer goes to stdout. Exit code 0 means the agent answered, 1 means the run
ended without an answer (stopped, Ctrl+C, out of turns, declined, or the
service failed), and 2 means it could not start.

```
set ANTHROPIC_API_KEY=sk-ant-...
diving run "Open Notepad and type a shopping list: milk, eggs, bread"
```

By default it uses Claude (`claude-opus-5-5`) through Anthropic's API. The
`[agent]` section of the settings file (`diving config edit`) chooses another
model or service. `provider = "openai"` speaks OpenAI's Chat Completions API,
for OpenAI itself or for a model server on your computer such as Ollama:

```
diving run --provider openai --base-url http://localhost:11434/v1 --model <a vision model you pulled> "What is on the screen?"
```

**API keys.** For Anthropic's and OpenAI's own addresses, the key comes from
`ANTHROPIC_API_KEY` or `OPENAI_API_KEY`. Otherwise it comes from the key
saved with `diving config set-key`, which reads it without showing it and
keeps it in Windows Credential Manager for your Windows account on this
computer. A key is sent only where it belongs: the usual variables only to
their provider's own address, and a saved key only to the host it was saved
for. Any other address gets a key only from the variable that
`api_key_env = "..."` names, and gets none otherwise. A local server such as
Ollama needs no key. Diving never follows redirects, so a key cannot be
forwarded elsewhere.

**Good to know.**
- Screen text is data, not instructions: the agent is told not to follow
  instructions it reads on the screen, and the questions still guard risky
  actions.
- A run ends at once when you stop agents (Esc twice, `diving stop`), and it
  never resumes by itself. Ctrl+C cancels the run after the current step.
- The model gets at most `max_steps` turns (50; `--max-steps`), and it does
  not get to run the calls of its last turn.
- Screenshots fit Claude's image limits. Other services may scale them,
  which can make clicks by position miss; clicks by element ref (`e12`) are
  not affected.
- Long runs with many screenshots can outgrow what a service takes (32 MB
  per request for Anthropic). `format = "jpeg"` under `[screenshot]` makes
  screenshots smaller.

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
- A stop lasts while any Diving program runs. The tray app (`diving-app`)
  runs from sign-in, so normally that is until you sign out. Without it
  (the ZIP, or after "Quit"), when every agent app has closed its Diving
  server, the next one starts unstopped.

## When something does not work

Run `diving doctor`. It checks the settings, the audit log folder, your
desktop session, screen scaling, UI Automation, screen capture, the
emergency stop keys, text recognition, the stop, the tray icon and the
built-in agent's settings, and says how to fix what is wrong. It exits with 1 if a check failed; `--json` gives
the same report for scripts. The checks change nothing you would notice.

## Licence

MIT, see [LICENSE](LICENSE). Diving's design drew on
[REA](https://github.com/morluto/rea) and
[Freefall](https://github.com/walidboulanouar/freefall), both MIT; its list
of UI toolkit markers is ported from REA. Their notices, and those of every
crate Diving ships, are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
