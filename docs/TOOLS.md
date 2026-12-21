# Tools

The tools Diving gives agents, as `diving tools` lists them (that command prints the same definitions as JSON, in MCP's form). This page is generated: run `diving tools --markdown > docs/TOOLS.md` after changing a tool.

Every call goes through Diving's policy (docs/CONFIGURATION.md): tools marked *acts* may ask the user first or be refused, and every call is written to the audit log. `x`/`y` arguments are pixels of the agent's latest screenshot unless the tool says otherwise.

| Tool | What it does | Kind |
|---|---|---|
| [`observe`](#observe) | Observe a window | looks |
| [`screenshot`](#screenshot) | Take a screenshot | looks |
| [`find`](#find) | Find elements | looks |
| [`read`](#read) | Read text | looks |
| [`windows`](#windows) | List windows | looks |
| [`status`](#status) | Diving status | looks |
| [`wait`](#wait) | Wait | looks |
| [`click`](#click) | Click | acts, may change or delete things |
| [`type`](#type) | Type text | acts, may change or delete things |
| [`key`](#key) | Press keys | acts, may change or delete things |
| [`scroll`](#scroll) | Scroll | acts |
| [`drag`](#drag) | Drag | acts, may change or delete things |
| [`move_mouse`](#move_mouse) | Move the pointer | acts |
| [`element`](#element) | Element action | acts, may change or delete things |
| [`window`](#window) | Window action | acts, may change or delete things |
| [`launch`](#launch) | Start a program | acts, reaches beyond the desktop |
| [`clipboard`](#clipboard) | Clipboard | acts, may change or delete things |
| [`batch`](#batch) | Run several steps | acts, may change or delete things |

## What agents are told

Diving sends this guide to every agent when it connects (MCP's server instructions):

```text
Diving lets you see and operate this Windows desktop.
- Start with observe: it lists the foreground window's UI elements with refs (e12). Act on refs: they are more reliable than coordinates.
- Use screenshot when you need to see pixels; x/y coordinates refer to the latest screenshot's pixels.
- After acting, observe again or pass screenshot=true to see the result.
- Some actions ask the user to confirm. If the user declines, or the policy denies an action, do not retry it: ask the user.
- The user can stop you at any time (Esc twice). If a tool says you were stopped, stop and wait for the user.
- Never type passwords or other secrets unless the user gave them to you for that purpose.
```

## observe

**Observe a window** (looks).

Read a window's UI (default: the foreground window) as an outline of elements, each with a ref like e12 that other tools accept, and list the other open windows. Start here: refs are more reliable than coordinates. Add screenshot=true for an image, marks=true to label elements on it.

| Argument | Type | Required | Meaning |
|---|---|---|---|
| `window` | string |  | Window ref (like w2) or part of a window title or program name. Default: the foreground window. |
| `mode` | one of `full`, `interactive` |  | full = controls and text (default); interactive = controls only, shorter. |
| `max_elements` | integer, 1 to 5000 |  | Most elements to list (default 300). |
| `screenshot` | boolean |  | Also attach a screenshot of the window. |
| `marks` | boolean |  | Label the screenshot with element refs (implies screenshot). |
| `bounds` | boolean |  | Print each element's rectangle (in screenshot pixels when one is attached). |
| `include_offscreen` | boolean |  | Include elements scrolled out of view. |

## screenshot

**Take a screenshot** (looks).

Capture the display with the foreground window (default), one window, one display, or a region. Coordinates for click, scroll, drag and move_mouse are pixels of the latest screenshot. Password fields and private apps are blacked out.

| Argument | Type | Required | Meaning |
|---|---|---|---|
| `window` | string |  | Window ref (like w2) or part of a title or program name. |
| `display` | integer, 1 to 16 |  | Display number from windows (1 = first). |
| `region` | object (`x`, `y`, `width`, `height`) |  | Screen rectangle to capture. `x`: Left edge, screen pixels. `y`: Top edge, screen pixels. `width`: Width in pixels. `height`: Height in pixels. |
| `marks` | boolean |  | Label interactive elements with their refs. |
| `format` | one of `png`, `jpeg` |  | Image format (default from settings, png). |

## find

**Find elements** (looks).

Search UI elements by name, role, text or automation id in a window (default: foreground; all_windows=true for every window). Returns refs. Smaller and faster than observe when you know what you want.

| Argument | Type | Required | Meaning |
|---|---|---|---|
| `name` | string |  | Part of the element's name (case-insensitive), or the whole name with exact=true. |
| `role` | string |  | Role as the outline prints it: button, edit, link, checkbox, menuitem, tab, listitem, text, … |
| `text` | string |  | Text in the element's name or value. |
| `automation_id` | string |  | UI Automation id (exact). |
| `class_name` | string |  | Window class name (exact). |
| `exact` | boolean |  | Match the whole name exactly. |
| `window` | string |  | Window ref (like w2) or part of a window title or program name. Default: the foreground window. |
| `all_windows` | boolean |  | Search every window. |
| `limit` | integer, 1 to 500 |  | Most results (default 20). |
| `include_offscreen` | boolean |  | Include elements scrolled out of view. |

## read

**Read text** (looks).

Read text: an element's full text or value (ref), all text of a window, or text recognised from pixels (ocr=true) of a window, region or element when the UI exposes none. OCR lines come with refs like t3 that click accepts.

| Argument | Type | Required | Meaning |
|---|---|---|---|
| `ref` | string |  | Element ref (like e12). |
| `window` | string |  | Window ref (like w2) or part of a window title or program name. Default: the foreground window. |
| `ocr` | boolean |  | Recognise text in the pixels instead of reading the UI. |
| `region` | object (`x`, `y`, `width`, `height`) |  | Screen rectangle for ocr. `x`: Left edge, screen pixels. `y`: Top edge, screen pixels. `width`: Width in pixels. `height`: Height in pixels. |
| `max_chars` | integer, 1 to 1000000 |  | Most characters to return (default 20000). |

## windows

**List windows** (looks).

List open windows with refs (w1, w2, …), program, size, position and state, and the displays.

| Argument | Type | Required | Meaning |
|---|---|---|---|
| `filter` | string |  | Only windows whose title or program contains this. |

## status

**Diving status** (looks).

Diving's state: permission profile, whether the user stopped agents, emergency-stop readiness, and where the audit log is. Call it when an action is refused or stopped.

No arguments.

## wait

**Wait** (looks).

Wait some seconds, or until an element appears (until=element) or disappears (gone), a window appears (window), or the screen changes (change) or stops changing (idle). Use after actions that take time.

| Argument | Type | Required | Meaning |
|---|---|---|---|
| `seconds` | number |  | Plain wait, 0.1 to 30 seconds. |
| `until` | one of `element`, `gone`, `window`, `change`, `idle` |  | Condition to wait for. |
| `name` | string |  | Part of the element's name (case-insensitive), or the whole name with exact=true. |
| `role` | string |  | Role as the outline prints it: button, edit, link, checkbox, menuitem, tab, listitem, text, … |
| `text` | string |  | Text in the element's name or value. |
| `automation_id` | string |  | UI Automation id (exact). |
| `window` | string |  | For element/gone: the window to search (default foreground). For until=window: part of the title or program name. |
| `timeout` | number |  | Give up after this many seconds (default 10, at most 60). |

## click

**Click** (acts, may change or delete things).

Click an element (ref, preferred) or a point (x, y). Real mouse input. button: left (default), right or middle; count=2 double-clicks. method=auto falls back to UI Automation when the element is covered by another window.

| Argument | Type | Required | Meaning |
|---|---|---|---|
| `ref` | string |  | Element ref from observe or find (like e12), or a text ref from read with ocr (like t3). Preferred over coordinates. |
| `x` | number |  | Horizontal position in the pixels of the latest screenshot (or of the screen with space=screen). |
| `y` | number |  | Vertical position, like x. |
| `space` | one of `image`, `screen` |  | What x and y measure: image = the latest screenshot (default), screen = physical screen pixels. |
| `button` | one of `left`, `right`, `middle` |  | Mouse button (default left). |
| `count` | integer, 1 to 3 |  | Clicks: 1 (default), 2 = double-click, 3 = triple-click. |
| `modifiers` | array of one of `ctrl`, `shift`, `alt`, `win` |  | Keys held during the click. |
| `method` | one of `auto`, `mouse`, `invoke` |  | auto (default), mouse, or invoke (UI Automation, pointer does not move; ref only). |
| `screenshot` | boolean |  | Attach a screenshot taken after the action. |

## type

**Type text** (acts, may change or delete things).

Type text into the focused control, or into ref after focusing it. replace=true clears the field first; submit=true presses Enter after. Line breaks press Enter. method=value sets the text through UI Automation without typing; method=paste pastes it (the clipboard is restored).

| Argument | Type | Required | Meaning |
|---|---|---|---|
| `text` | string | yes | Text to type. |
| `ref` | string |  | Element to type into (default: whatever has keyboard focus). |
| `replace` | boolean |  | Select all existing text first, so the text replaces it. |
| `submit` | boolean |  | Press Enter after typing. |
| `method` | one of `keys`, `value`, `paste` |  | keys (default), value, or paste. |
| `screenshot` | boolean |  | Attach a screenshot taken after the action. |

## key

**Press keys** (acts, may change or delete things).

Press a key or shortcut ("enter", "ctrl+s", "alt+f4") or a sequence ("ctrl+a, delete"). Goes to the focused window, or to ref or window after focusing it.

| Argument | Type | Required | Meaning |
|---|---|---|---|
| `keys` | string | yes | Keys joined by +, sequences separated by commas. |
| `ref` | string |  | Element to focus first. |
| `window` | string |  | Window to focus first (ref like w2, or title). |
| `repeat` | integer, 1 to 50 |  | Press the whole sequence this many times (default 1). |
| `screenshot` | boolean |  | Attach a screenshot taken after the action. |

## scroll

**Scroll** (acts).

Scroll with the mouse wheel over an element (ref) or a point (x, y); default over the foreground window. amount is wheel notches (default 3).

| Argument | Type | Required | Meaning |
|---|---|---|---|
| `ref` | string |  | Element ref from observe or find (like e12), or a text ref from read with ocr (like t3). Preferred over coordinates. |
| `x` | number |  | Horizontal position in the pixels of the latest screenshot (or of the screen with space=screen). |
| `y` | number |  | Vertical position, like x. |
| `space` | one of `image`, `screen` |  | What x and y measure: image = the latest screenshot (default), screen = physical screen pixels. |
| `direction` | one of `up`, `down`, `left`, `right` | yes | Which way to scroll. |
| `amount` | integer, 1 to 50 |  | Wheel notches (default 3). |
| `screenshot` | boolean |  | Attach a screenshot taken after the action. |

## drag

**Drag** (acts, may change or delete things).

Drag with the mouse from an element or point to another (left button unless set).

| Argument | Type | Required | Meaning |
|---|---|---|---|
| `from_ref` | string |  | Start element ref. |
| `from_x` | number |  | Start x (latest screenshot pixels, or screen with space=screen). |
| `from_y` | number |  | Start y. |
| `to_ref` | string |  | End element ref. |
| `to_x` | number |  | End x. |
| `to_y` | number |  | End y. |
| `space` | one of `image`, `screen` |  | What x and y measure: image = the latest screenshot (default), screen = physical screen pixels. |
| `button` | one of `left`, `right`, `middle` |  | Mouse button (default left). |
| `screenshot` | boolean |  | Attach a screenshot taken after the action. |

## move_mouse

**Move the pointer** (acts).

Move the pointer to an element or point without clicking (hover, e.g. for tooltips or menus that open on hover).

| Argument | Type | Required | Meaning |
|---|---|---|---|
| `ref` | string |  | Element ref from observe or find (like e12), or a text ref from read with ocr (like t3). Preferred over coordinates. |
| `x` | number |  | Horizontal position in the pixels of the latest screenshot (or of the screen with space=screen). |
| `y` | number |  | Vertical position, like x. |
| `space` | one of `image`, `screen` |  | What x and y measure: image = the latest screenshot (default), screen = physical screen pixels. |
| `screenshot` | boolean |  | Attach a screenshot taken after the action. |

## element

**Element action** (acts, may change or delete things).

Act on an element through UI Automation without moving the pointer: invoke (press), toggle, select, expand, collapse, set_value, focus, scroll_into_view. Works on windows in the background; use when a click is unreliable.

| Argument | Type | Required | Meaning |
|---|---|---|---|
| `ref` | string | yes | Element ref (like e12). |
| `action` | one of `invoke`, `toggle`, `select`, `expand`, `collapse`, `set_value`, `focus`, `scroll_into_view` | yes | What to do. |
| `value` | string |  | The value for set_value. |
| `screenshot` | boolean |  | Attach a screenshot taken after the action. |

## window

**Window action** (acts, may change or delete things).

Focus, minimize, maximize, restore, close, or move and resize a window.

| Argument | Type | Required | Meaning |
|---|---|---|---|
| `window` | string | yes | Window ref (like w2) or part of a title or program name. |
| `action` | one of `focus`, `minimize`, `maximize`, `restore`, `close`, `move` | yes | What to do. |
| `x` | integer, -100000 to 100000 |  | For move: new left edge, screen pixels. |
| `y` | integer, -100000 to 100000 |  | For move: new top edge. |
| `width` | integer, 1 to 100000 |  | For move: new width. |
| `height` | integer, 1 to 100000 |  | For move: new height. |

## launch

**Start a program** (acts, reaches beyond the desktop).

Start a program (name like notepad, or a path), open a file or folder, or open a URL or URI (https://…, ms-settings:display). Waits for its window and returns the window ref.

| Argument | Type | Required | Meaning |
|---|---|---|---|
| `program` | string | yes | Program, file, folder, URL or URI. |
| `args` | array of string |  | Command-line arguments. |
| `cwd` | string |  | Working directory. |
| `wait` | boolean |  | Wait up to 10 s for a new window (default true). |

## clipboard

**Clipboard** (acts, may change or delete things).

Read or replace the clipboard text. Reading asks the user first by default, since the clipboard may hold passwords.

| Argument | Type | Required | Meaning |
|---|---|---|---|
| `action` | one of `read`, `write` | yes | read or write. |
| `text` | string |  | Text to put on the clipboard (write). |

## batch

**Run several steps** (acts, may change or delete things).

Run tool calls in order, stopping at the first error. Saves round trips for known sequences, e.g. click a field, type, press Enter.

| Argument | Type | Required | Meaning |
|---|---|---|---|
| `steps` | array of object (`tool`, `args`) | yes | The calls, in order (no nested batch). `tool`: Tool name, e.g. click. `args`: That tool's arguments. |
| `stop_on_error` | boolean |  | Stop at the first failed step (default true). |
