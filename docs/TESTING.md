# Manual tests

CI runs Diving on a real Windows desktop, but nobody sits at it: it has no
physical mouse or keyboard, one 1024x768 screen at 100 % scaling, no touch
or pen, and no assistive tools. Everything below needs one of those. Run
this list before each release on a real PC with Windows 10 (version 2004 or
later) or Windows 11, signed in as an ordinary user (not an administrator),
and record the Windows version, the scaling and the result of each item.

Each item says what to do and what must happen. "Ignored" means the
question stays open and its status line names what it ignored.

## Setup

1. Build: `cargo build --release --workspace --all-targets`. You get
   `target\release\diving.exe` and the test form
   `target\release\diving-fixture.exe`.
2. Start the form: `diving-fixture.exe --title "Diving Fixture"`.
3. Connect an MCP client to `diving.exe mcp` (the default `assist`
   profile). Any client that can call tools by hand will do; one option is
   the MCP Inspector, `npx @modelcontextprotocol/inspector C:\path\to\diving.exe mcp`.
4. To make Diving ask: call `find` with
   `{"automation_id": "104", "window": "Diving Fixture"}`, then `click`
   with the ref it returns. The button is named "Submit", a risk word, so
   Diving asks before clicking it.

## 1. Confirmation (step 4.7)

| # | Do | Must happen |
|---|---|---|
| 1.1 | Wait a second, then click Allow with the mouse | The click goes through; the form shows a submit |
| 1.2 | Press Tab until Allow has the focus, then Space | Allowed |
| 1.3 | Press Enter as soon as the question shows | Denied (Deny is the default); the call ends with `declined_by_user` |
| 1.4 | Press Esc; in another round, Alt+F4 | Denied |
| 1.5 | Click Allow at once, within its first second | Nothing happens: Allow is grayed until the question has been in front for a second |
| 1.6 | Drag the question by its title bar; open its menu with Alt+Space | It moves; Allow grays for a second after the move, then wakes up |
| 1.7 | Press Esc twice quickly while the question is open | The question closes, the call is declined, agents are stopped |
| 1.8 | Let it time out (`confirm_timeout_secs`, 60 by default) | Denied when the countdown ends |
| 1.9 | Ask about an element with a very long name | The text wraps inside the question; nothing is cut off at its edge |
| 1.10 | Touch screen: tap Allow. Pen: tap Allow | Allowed |
| 1.11 | On-screen keyboard (`osk.exe`): Tab to Allow, then Space | Ignored ("a program made"): a known limit, as assistive input is a program's input |
| 1.12 | Narrator: Tab to Allow and press Space; then try Narrator's default action (Caps Lock+Enter) | Space allows; the default action is ignored ("another program sent"): a known limit |
| 1.13 | Click another window just as the question appears | Its taskbar button flashes; clicking it brings the question up |
| 1.14 | Press PrtScn (or Win+Shift+S) while the question is open | The question is not in the picture (it is left out of screen captures) |
| 1.15 | "Allow for this session", then make Diving ask again from the same agent; then from a second agent | The same agent is not asked again; the second agent is |

## 2. Resume (step 4.8)

| # | Do | Must happen |
|---|---|---|
| 2.1 | Press Esc twice; open the tray icon's menu | The icon shows the stop; "Stop all agents" is grayed, "Resume agents…" is offered |
| 2.2 | Choose "Resume agents…", wait a second, click Resume | Agents act again; `diving status` says `Stopped: no` |
| 2.3 | While an agent acts, click Stop on the bar at the top of the screen | The bar says agents are stopped and its button reads "Resume…" for 8 s |
| 2.4 | Click "Resume…" on the bar, then "Stay stopped" | The bar goes; agents stay stopped |
| 2.5 | Run `diving resume` in Windows Terminal, then in a Command Prompt | Note whether the question comes to the front or flashes in the taskbar. Click Resume: the command prints `Resumed: agents can act again.` and `echo %ERRORLEVEL%` shows 0 |
| 2.6 | Run `diving resume --timeout 10` and do not answer | After 10 s it prints `No answer in time: agents stay stopped.`; `%ERRORLEVEL%` is 1 |
| 2.7 | Choose "Resume agents…" twice, or run `diving resume` while the question is open | Still one question, brought to the front |
| 2.8 | With two agents connected (two `diving mcp`), stop, then resume from the tray | Both agents can act again |

## 3. Stop and takeover

| # | Do | Must happen |
|---|---|---|
| 3.1 | While an agent types a long text into Notepad, press Esc twice; in another round, Ctrl+Alt+End | Typing stops at once; no key stays held (Shift, Ctrl) |
| 3.2 | The same, with an elevated window in front (an administrator Command Prompt) | Record whether the stop works. If not, the tray and bar Stop must still work |
| 3.3 | While an agent types, press any key or turn the mouse wheel | The agent pauses; it acts again only after you leave the mouse and keyboard alone |

## 4. Screens and scaling

| # | Do | Must happen |
|---|---|---|
| 4.1 | Set scaling to 150 %, then 200 %; make Diving ask; let an agent act | The question, the bar, the outline and the tray icon are sharp and in proportion; all question text fits |
| 4.2 | Two monitors with different scaling: ask about a target on the second one | The question appears on that monitor, beside the target, never over it |
| 4.3 | Drag the question to the other monitor | Its text lays out again at that monitor's scaling |
| 4.4 | Move the taskbar to the left or the top | The bar and the question stay clear of the taskbar |

## 5. Tray icon

| # | Do | Must happen |
|---|---|---|
| 5.1 | Restart Windows Explorer (Task Manager) | The icon comes back within a few seconds |
| 5.2 | Connect two agents, then end the first agent app | One icon all along; it stays when the first app ends |
| 5.3 | Open logs folder; Open settings; About Diving | Explorer opens the logs; the settings open in your `.toml` editor or Notepad; About says how to stop and resume |
| 5.4 | In a terminal, with no settings file: `diving config edit` | The commented defaults are written and open in your `.toml` editor or Notepad; the command says to run `diving config check` |
| 5.5 | Sign out and in again with Diving installed (no agent app open) | The tray icon is there (`diving-app`); its menu has "Run doctor" and "Quit" |
| 5.6 | "Run doctor" | A console window shows the doctor's report and stays open until you press Enter |
| 5.7 | Press Esc twice, close every agent app, then start one and run `diving status` | Still stopped: the tray app kept the stop |
| 5.8 | "Quit", then start "Diving" from the Start menu; start it a second time | The icon goes, then comes back; the second start says Diving is already running |

## 6. Privacy

| # | Do | Must happen |
|---|---|---|
| 6.1 | Let an agent type into a password field (for example a Windows sign-in prompt of an app) | Diving asks first; screenshots show the field masked; the log has no typed text for it |
| 6.2 | Take a screenshot with an agent while the bar and the outline show | Neither is in the picture |

## 7. Agent apps

| # | Do | Must happen |
|---|---|---|
| 7.1 | With Claude Desktop installed and started once: `diving setup claude-desktop`, then quit Claude Desktop fully and start it again | Claude Desktop starts Diving: asked what tools it has, it lists Diving's (observe, click, type, ...); `claude_desktop_config.json.diving-backup` holds the previous settings |
| 7.2 | Run the same command again | It says Claude Desktop already starts Diving; the settings file is unchanged |
| 7.3 | `diving setup claude-desktop --remove`, then restart Claude Desktop | Diving's tools are gone; Claude Desktop's other servers still work |
| 7.4 | With Codex CLI or Gemini CLI installed: `diving setup codex` (or `gemini`), then start a new session and ask for the tools | The session lists Diving's tools |

## 8. Built-in agent

| # | Do | Must happen |
|---|---|---|
| 8.1 | `diving config set-key`, paste an Anthropic key, press Enter | Nothing of the key shows while pasting; it says the key is saved for api.anthropic.com; Credential Manager (Windows Credentials) lists `Diving/api.anthropic.com` |
| 8.2 | With no `ANTHROPIC_API_KEY` set: `diving run "Open Notepad and type hello"` | Each step shows in the terminal; Notepad opens and gets the text; the answer is printed last; exit code 0 |
| 8.3 | Start a longer task, then press Esc twice while it runs | The run ends within a second with "agents were stopped"; nothing more happens on screen; exit code 1 |
| 8.4 | Start a task, then press Ctrl+C | It says it is cancelling, ends after the current step, exit code 1 |
| 8.5 | With Ollama running a vision model: `diving run --provider openai --base-url http://localhost:11434/v1 --model <model> "What windows are open?"` | It answers without any key |
| 8.6 | `diving config set-key --remove` | It says the key was removed; Credential Manager no longer lists it |
| 7.5 | Run the command that `diving setup claude-code` prints | `claude mcp list` shows `diving`; a new Claude Code session can use its tools |

## 9. Logs and reports

| # | Do | Must happen |
|---|---|---|
| 9.1 | With an agent app connected, run `diving logs --follow` and let the agent act | Each call appears as it happens; after restarting the agent app, a `--- session ... ---` line appears and the new session's calls follow |
| 9.2 | `diving report last -o r.html`, then open `r.html` in a browser | The page shows the calls in order, declined or failed ones highlighted; the browser's console shows no blocked or loaded resources |
| 9.3 | `diving logs --open` | Explorer opens the logs folder |
| 9.4 | Set `record_screenshots = true` under `[privacy]`, ask an agent to type into Notepad, then `diving report last -o r.html` and open it | The typing row links to a picture of the desktop; a password field or private app in it is black; the picture is in `logs\session-<id>\` |

## 10. Install, upgrade, uninstall

| # | Do | Must happen |
|---|---|---|
| 10.1 | As an ordinary user, double-click `diving-<version>-x64.msi` | It installs without asking for administrator rights; the tray icon appears; a new terminal finds `diving` (`diving --version`) |
| 10.2 | `diving setup claude-desktop` from that terminal, restart Claude Desktop | Claude Desktop lists Diving's tools (the entry points to `%LOCALAPPDATA%\Programs\Diving\diving.exe`) |
| 10.3 | Install a newer MSI over it, by double-click, while the tray app and an agent app run (CI checks the silent install) | Note whether Windows asks to close programs or to restart; afterwards one "Diving" is in Installed apps, with the new version, and the agent app's next `diving mcp` is the new one |
| 10.4 | Install an older MSI over a newer one | It refuses: a newer version is installed |
| 10.5 | `diving setup claude-desktop --remove`, then uninstall from Settings > Apps | The programs, the Start menu entry, the sign-in entry and the PATH entry are gone; your settings and logs (`%APPDATA%\Diving`, `%LOCALAPPDATA%\Diving`) stay |
| 10.6 | Unzip the ZIP anywhere and run `diving-app.exe` and `diving.exe doctor` from there | Both work; nothing is added to PATH or to sign-in |

## 11. Settings that loosen Diving

| # | Do | Must happen |
|---|---|---|
| 11.1 | Set `profile = "autonomous"` in `config.toml`, restart the agent app, make Diving ask (Setup step 4) | Diving still asks; `diving config check` and `diving doctor` list the profile as waiting for your OK |
| 11.2 | `diving config accept`; press Enter at once; in a second round, wait and click Accept | Enter keeps the current settings (exit code 1); Accept records them (exit code 0) |
| 11.3 | Restart the agent app and click Submit again | No question: `autonomous` is in use |
| 11.4 | With an agent connected, have it run `diving config accept` (or click Accept on the question) | Its click is ignored ("a program made"); the settings stay held back |
