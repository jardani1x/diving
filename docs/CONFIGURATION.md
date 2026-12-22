# Configuration

Diving reads one settings file, `config.toml`:

| Where | Path |
|---|---|
| Windows | `%APPDATA%\Diving\config.toml` |
| With `DIVING_HOME` set | `%DIVING_HOME%\config.toml` (logs go to `%DIVING_HOME%\logs`) |
| For one command | `--config <FILE>` (`diving mcp`, `serve`, `call`, `run`, `doctor`) |

`diving config path` prints the path, and `diving config edit` opens the
file, writing a commented copy of the defaults first if there is none.
`diving config check` reads the file and reports the first problem. Every
setting may be left out: a missing setting takes its default. A name Diving
does not know is an error, so a typo is not silently ignored.

Changes apply to agents that connect after you save the file. An agent that
is already connected keeps the settings it started with until its app
restarts it.

### Changes that let agents do more wait for your OK

The settings file is an ordinary file, and an agent that can type could
edit it. So when the file lets agents do more than the settings Diving
used last, Diving keeps its current value for each such change until you
accept it:

```
diving config check      lists the changes waiting for your OK
diving config accept     shows them in Diving's question; only your own click or key press accepts
```

These count as letting agents do more: a profile that asks less
(`observe` < `strict` < `assist` < `autonomous`); `dry_run`,
`mask_passwords`, `confirm_clipboard_read`, `double_escape`,
`pause_on_user_input` or `show_overlay` turned off; `allow_input` turned
on; a higher `max_actions_per_minute` or `max_type_chars`; a shorter
`user_idle_ms`; `highlight_ms` set to 0; entries taken out of `apps.deny`,
`apps.read_only` or the `[risk]` lists; a wider `apps.allow`; added
`http.allowed_origins`; a different `stop.hotkey`; and a different
`agent.base_url` or `agent.api_key_env` (together they say where a key
is sent). Every other change, and every change that tightens, applies at
once. `diving doctor` warns while changes wait, and each session's log
lists them (`held_back`).

Diving keeps the settings it used, sealed for your Windows account, in
`accepted-settings.bin` next to the logs folder. Deleting it makes Diving
compare with the defaults. With `--fake` (a simulated desktop) nothing is
held back.

Logs are kept in `%LOCALAPPDATA%\Diving\logs` (see `diving logs`).

## `[policy]`: what agents may do

| Setting | Default | Meaning |
|---|---|---|
| `profile` | `"assist"` | `observe`: agents can only look (screenshots, reading). `assist`: agents act, and risky actions (see `[risk]`) ask you first. `strict`: every action asks you first. `autonomous`: nothing asks; deny rules, the stop keys and the log still apply. |
| `dry_run` | `false` | Show and log what agents would do without doing it. |
| `allow_input` | `true` | Allow real mouse and keyboard input. `false` leaves only accessibility actions, which never move your pointer (some apps cannot then be operated). |
| `confirm_timeout_secs` | `60` | How long a question waits for you before it counts as "no" (5 to 3600). |
| `max_actions_per_minute` | `120` | Actions beyond this in one minute are refused (at least 1). |
| `max_type_chars` | `10000` | The longest text one `type` call may enter. |

## `[apps]`: which apps agents may see and use

Program names, such as `"notepad.exe"`, or patterns, such as
`"Keeper*.exe"`, compared without regard to case.

| Setting | Default | Meaning |
|---|---|---|
| `deny` | password managers and Windows' sign-in, consent and security screens | Agents never see these apps' contents and never act in them: they are blacked out in screenshots, their elements and text cannot be read, and window lists show them as `(private: <program>)` without a title. |
| `read_only` | `[]` | Agents may look at these apps but not act in them. |
| `allow` | `[]` | If not empty, agents may act only in these apps. |

## `[risk]`: what asks first in `assist`

| Setting | Meaning |
|---|---|
| `confirm_words` | Clicking or invoking an element whose name contains one of these words (such as "send", "delete", "pay") asks you first. |
| `confirm_keys` | Pressing one of these key combinations asks you first. |
| `confirm_launch` | Starting one of these programs or files asks you first. |
| `terminals` | In these apps, Enter or a typed line break runs a command, so it asks you first. |
| `confirm_clipboard_read` | Reading the clipboard asks you first (`true`). |

## `[privacy]`

| Setting | Default | Meaning |
|---|---|---|
| `mask_passwords` | `true` | Black out password fields in screenshots. Diving never reads or logs their text either way. |
| `log_typed_text` | `true` | Keep typed text in the audit log. Text typed into password fields is never logged. |
| `record_screenshots` | `false` | Save a masked screenshot of the desktop after each action that was let through, next to the log (`diving report` links them). Each action then costs one more capture. |
| `log_retention_days` | `14` | Session logs (and their screenshots) older than this are deleted when Diving starts. |

## `[stop]`: the emergency stop

| Setting | Default | Meaning |
|---|---|---|
| `double_escape` | `true` | Pressing Esc twice quickly stops every agent. |
| `hotkey` | `"ctrl+alt+end"` | A global stop key combination, with at least one of Ctrl, Alt, Shift or Win. `""` turns it off. |
| `pause_on_user_input` | `true` | While you use the mouse or keyboard, an agent's input waits for you to pause (up to `input.idle_wait_ms`, then the action fails), and input already under way stops part-way when you move or type. |
| `user_idle_ms` | `1500` | How long you must be idle before an agent's input starts. |

A stop holds until you resume from the tray icon, the activity bar or
`diving resume`, all of which ask you first and take only your own press.

## `[input]`

| Setting | Default | Meaning |
|---|---|---|
| `type_delay_ms` | `5` | Pause between typed characters; some apps drop characters typed faster (at most 1000). |
| `settle_ms` | `150` | Wait after each action before reporting its result (at most 5000). |
| `idle_wait_ms` | `2000` | While you use the mouse or keyboard, an action waits this long for you to pause before it gives up (at most 60000). |

## `[ui]`

| Setting | Default | Meaning |
|---|---|---|
| `show_overlay` | `true` | Show the activity bar (which agent acts, with a Stop button) and the outline around the target. |
| `highlight_ms` | `200` | How long the outline shows before an action (`0`: no outline). |
| `tray_icon` | `true` | Show Diving's notification-area icon. |

## `[screenshot]`: the images agents get

| Setting | Default | Meaning |
|---|---|---|
| `max_edge` | `1568` | The longest side of a screenshot, in pixels (200 to 8192). |
| `max_megapixels` | `1.15` | The largest screenshot area (0.05 to 40). |
| `format` | `"png"` | `png` or `jpeg`. |
| `jpeg_quality` | `80` | For `jpeg` (1 to 100). |

A model service shrinks images larger than its model takes, and the
positions the model then clicks no longer match the screen. The defaults
fit every Claude model; raise them only for a model you know takes larger
images.

## `[http]`: `diving serve`

| Setting | Default | Meaning |
|---|---|---|
| `bind` | `"127.0.0.1:8766"` | Where `diving serve` listens. Loopback addresses only: anything else would expose desktop control to the network, and is refused. |
| `allowed_origins` | `[]` | Web page origins (such as `"http://localhost:3000"`) that may call the server. Requests from any other web page are refused, all of them when the list is empty; programs, which send no `Origin` header, are not affected. |

Every request to `diving serve` also needs the header `Authorization: Bearer <token>`, with
the token from `%LOCALAPPDATA%\Diving\http-token`.

## `[agent]`: the built-in agent, `diving run`

Only `diving run` uses these settings. Agents that connect over MCP bring
their own model.

| Setting | Default | Meaning |
|---|---|---|
| `provider` | `"anthropic"` | `anthropic`: Claude, through Anthropic's Messages API. `openai`: a service with OpenAI's Chat Completions API, such as OpenAI itself or a model server like Ollama. |
| `model` | `claude-opus-5-5` for `anthropic` | The model. Required for `openai`. |
| `base_url` | `https://api.anthropic.com` or `https://api.openai.com/v1` | The service's address: `https://`, or `http://` for a server on this computer. |
| `api_key_env` | none | The environment variable that holds the API key. |
| `max_steps` | `50` | Most model turns in one run (1 to 1000). |
| `max_tokens` | `16000` for `anthropic` | Longest reply per turn in tokens, thinking included (1 to 1000000). For `openai`, the server's own limit unless set. |
| `effort` | the model's default | `anthropic` only: `low`, `medium`, `high`, `xhigh` or `max`. |
| `refusal_fallback` | on for the default model at the default address | `anthropic` only: when Claude's safeguards decline a turn, the API runs it again on another Claude model. |
| `timeout_secs` | `600` | Longest wait for one answer (10 to 3600). |
| `max_retries` | `2` | Retries of a request that may pass when sent again, such as rate limits or an overloaded service (at most 10). |

Where the key comes from, in order:

1. The variable `api_key_env` names, if it is set (a missing variable is an
   error).
2. At the provider's own address: `ANTHROPIC_API_KEY` or `OPENAI_API_KEY`.
3. The key saved for that address with `diving config set-key` (Windows
   Credential Manager, under `Diving/<host>`).

A key is sent only to the address it belongs to: `ANTHROPIC_API_KEY` and
`OPENAI_API_KEY` never go to another address, and Diving does not follow
redirects. A server on this computer may need no key.
