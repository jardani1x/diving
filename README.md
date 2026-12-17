# Diving

Let any AI agent see and operate the Windows desktop, safely.

Work in progress: see [docs/PLAN.md](docs/PLAN.md) for the implementation plan and status,
and [docs/HANDOFF.md](docs/HANDOFF.md) for the step-by-step guide to the remaining work.
There is no installer yet; build with `cargo build --release` (Rust 1.97, pinned in
`rust-toolchain.toml`) and use `target\release\diving.exe`.

## Connect an agent

Diving is an MCP server. Agent apps that start MCP servers themselves run
`diving mcp`, one process per agent, and talk to it over stdin and stdout. In
the common JSON configuration format (`mcpServers`):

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

## Stay in control

- **Stop every agent:** press Esc twice quickly, or Ctrl+Alt+End, or run
  `diving stop`.
- **Take over at any time:** a key press, mouse click or wheel scroll of yours
  interrupts an agent's typing or clicking. Agents act again only after you
  have left the mouse and keyboard alone for a moment.
- **See what is happening:** `diving status` says whether agents are stopped and
  which agent is acting. Every tool call is logged as JSON lines in
  `%LOCALAPPDATA%\Diving\logs`.
- **Settings:** `%APPDATA%\Diving\config.toml`, written with comments on first
  start. The default profile, `assist`, asks before risky actions (sending,
  deleting, typing into password fields, reading the clipboard, starting
  shells).

Not finished yet: the dialogs that ask you to confirm a risky action and to
resume after a stop arrive with the safety UI (Phase 4). Until then a risky
action is refused instead of asked about, and after a stop the agents stay
stopped until every Diving process has ended.
