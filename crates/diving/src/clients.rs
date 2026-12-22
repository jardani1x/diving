//! `diving setup <app>`: puts Diving's MCP server (`diving mcp`) into an
//! agent app's own settings, or takes it out.
//!
//! Each app keeps its servers in its own file and format. [`CLIENTS`] says
//! how, and the comment on each entry names the documentation it was checked
//! against (on 2026-12-17). An edit keeps everything else in the file:
//! unknown keys and their order, the indentation, line endings and a
//! byte-order mark, and in TOML the comments. It saves the previous file
//! next to it first, replaces the file in one step, and changes nothing when
//! Diving's entry is already right. Nothing secret is written: the entry is
//! diving.exe's path and `mcp`.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// The name of Diving's entry in each app's list of servers.
pub const NAME: &str = "diving";

/// The key of the server list in JSON settings ("Cursor's notation").
const SERVERS_JSON: &str = "mcpServers";

/// The table of the server list in Codex's TOML settings.
const SERVERS_TOML: &str = "mcp_servers";

/// The apps `diving setup` knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum ClientId {
    /// Claude Desktop: edits its claude_desktop_config.json
    ClaudeDesktop,
    /// Claude Code: shows the `claude mcp` command to run
    ClaudeCode,
    /// OpenAI Codex CLI: edits its config.toml
    Codex,
    /// Gemini CLI: edits its settings.json
    Gemini,
    /// LM Studio: shows what to paste in it, or edits the --file given
    Lmstudio,
    /// Any app whose mcp.json uses Cursor's notation: edits the --file given
    McpJson,
}

impl ClientId {
    /// The name on the command line.
    pub fn as_str(self) -> &'static str {
        match self {
            ClientId::ClaudeDesktop => "claude-desktop",
            ClientId::ClaudeCode => "claude-code",
            ClientId::Codex => "codex",
            ClientId::Gemini => "gemini",
            ClientId::Lmstudio => "lmstudio",
            ClientId::McpJson => "mcp-json",
        }
    }
}

/// How an app keeps its servers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A JSON file with the servers under "mcpServers".
    Json,
    /// A TOML file with the servers under `[mcp_servers]`.
    Toml,
    /// The app's own command adds and removes servers.
    Command,
    /// The app edits its file in its own window: Diving shows the entry to
    /// paste, or edits the file given with `--file` as [`Kind::Json`].
    Paste,
}

pub struct Client {
    pub id: ClientId,
    /// The name people know the app by.
    pub name: &'static str,
    pub kind: Kind,
    /// A command-line app: each new session reads the settings.
    pub cli: bool,
}

pub static CLIENTS: [Client; 6] = [
    // modelcontextprotocol/docs, quickstart/user.mdx: "Windows:
    // `%APPDATA%\Claude\claude_desktop_config.json`", with the servers under
    // "mcpServers" as {"command", "args"}.
    Client {
        id: ClientId::ClaudeDesktop,
        name: "Claude Desktop",
        kind: Kind::Json,
        cli: false,
    },
    // code.claude.com/docs/en/mcp: `claude mcp add [options] <name> --
    // <command> [args...]`, `--scope` among the options, and `claude mcp
    // remove <name> --scope <scope>`. The scope value "user" is from the
    // page's description of scopes, not a quoted command. Claude Code
    // rewrites its own settings file while it runs, so Diving leaves the
    // change to that command.
    Client {
        id: ClientId::ClaudeCode,
        name: "Claude Code",
        kind: Kind::Command,
        cli: true,
    },
    // openai/codex, codex-rs/core/src/config/mod.rs: CONFIG_TOML_FILE =
    // "config.toml" in codex_home, which "defaults to `~/.codex` but can be
    // overridden by the `CODEX_HOME` environment variable".
    // mcp_edit_tests.rs there writes `[mcp_servers.docs]` with `command`
    // and `args`.
    Client {
        id: ClientId::Codex,
        name: "Codex CLI",
        kind: Kind::Toml,
        cli: true,
    },
    // google-gemini/gemini-cli, docs/tools/mcp-server.md: "Add an
    // `mcpServers` object to your `settings.json` file"; the user file is
    // ~/.gemini/settings.json; entries take "command" and "args".
    Client {
        id: ClientId::Gemini,
        name: "Gemini CLI",
        kind: Kind::Json,
        cli: true,
    },
    // lmstudio-ai/docs, 0_app/2_mcp/index.mdx: "LM Studio currently follows
    // Cursor's `mcp.json` notation", edited in the app: "Switch to the
    // "Program" tab in the right hand sidebar. Click `Install > Edit
    // mcp.json`." The page names no path.
    Client {
        id: ClientId::Lmstudio,
        name: "LM Studio",
        kind: Kind::Paste,
        cli: false,
    },
    Client {
        id: ClientId::McpJson,
        name: "the app",
        kind: Kind::Json,
        cli: false,
    },
];

pub fn client(id: ClientId) -> &'static Client {
    CLIENTS
        .iter()
        .find(|c| c.id == id)
        .expect("every app is in CLIENTS")
}

/// The parts of the environment that say where apps keep their settings.
#[derive(Clone, Debug, Default)]
pub struct Env {
    pub appdata: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub codex_home: Option<PathBuf>,
}

impl Env {
    pub fn current() -> Env {
        Env::from_vars(&|k| std::env::var_os(k))
    }

    pub fn from_vars(get: &dyn Fn(&str) -> Option<OsString>) -> Env {
        let path = |k: &str| get(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        Env {
            appdata: path("APPDATA"),
            // The home folder that Node and Rust programs use on Windows.
            home: path("USERPROFILE").or_else(|| path("HOME")),
            codex_home: path("CODEX_HOME"),
        }
    }
}

/// Where an app keeps its settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub file: PathBuf,
    /// The app's own folder: it exists once the app has run for this user.
    pub app_dir: PathBuf,
}

/// The settings file of an app that has a known one.
pub fn location(id: ClientId, env: &Env) -> Option<Location> {
    let (app_dir, file) = match id {
        ClientId::ClaudeDesktop => {
            let dir = env.appdata.as_ref()?.join("Claude");
            let file = dir.join("claude_desktop_config.json");
            (dir, file)
        }
        ClientId::Codex => {
            let dir = match &env.codex_home {
                Some(d) => d.clone(),
                None => env.home.as_ref()?.join(".codex"),
            };
            let file = dir.join("config.toml");
            (dir, file)
        }
        ClientId::Gemini => {
            let dir = env.home.as_ref()?.join(".gemini");
            let file = dir.join("settings.json");
            (dir, file)
        }
        ClientId::ClaudeCode | ClientId::Lmstudio | ClientId::McpJson => return None,
    };
    Some(Location { file, app_dir })
}

/// Diving's server entry: the program to start and its arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub command: String,
    pub args: Vec<String>,
}

impl Entry {
    pub fn for_exe(exe: &Path) -> Entry {
        Entry {
            command: exe.display().to_string(),
            args: vec!["mcp".to_string()],
        }
    }

    fn json(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("command".into(), Value::from(self.command.clone()));
        m.insert("args".into(), Value::from(self.args.clone()));
        m
    }

    /// The entry as people paste it into a "mcpServers" object.
    pub fn snippet(&self) -> String {
        let body = serde_json::to_string_pretty(&Value::Object(self.json()))
            .expect("a map of strings serializes");
        format!("\"{NAME}\": {body}")
    }

    /// The program and its arguments as one command line, quoted where a
    /// part has spaces (as cmd and PowerShell read it).
    pub fn command_line(&self) -> String {
        std::iter::once(&self.command)
            .chain(&self.args)
            .map(|p| {
                if p.is_empty() || p.contains([' ', '\t', '&', '(', ')', '^', ';']) {
                    format!("\"{p}\"")
                } else {
                    p.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// What to do to Diving's entry.
#[derive(Clone, Copy, Debug)]
pub enum Op<'a> {
    Add(&'a Entry),
    Remove,
}

/// A settings file's new text, or None when it needs no change. `text` is
/// None for a file that does not exist yet. The error says what is wrong
/// with the file, to follow "cannot change FILE: ".
pub fn edit(kind: Kind, text: Option<&str>, op: Op) -> Result<Option<String>, String> {
    let text = text.unwrap_or("");
    let (bom, body) = match text.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", text),
    };
    let edited = match kind {
        Kind::Toml => edit_toml(body, op)?,
        Kind::Json | Kind::Paste | Kind::Command => edit_json(body, op)?,
    };
    Ok(edited.map(|new| {
        let new = if body.contains("\r\n") {
            new.replace("\r\n", "\n").replace('\n', "\r\n")
        } else {
            new
        };
        format!("{bom}{new}")
    }))
}

fn edit_json(body: &str, op: Op) -> Result<Option<String>, String> {
    let mut root = if body.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str::<Value>(body).map_err(|e| {
            if has_comments(body) {
                "it has comments, which Diving would lose by rewriting it".to_string()
            } else {
                format!("it is not valid JSON ({e})")
            }
        })?
    };
    let Some(top) = root.as_object_mut() else {
        return Err("it does not hold a JSON object".to_string());
    };
    match op {
        Op::Add(entry) => {
            let servers = top
                .entry(SERVERS_JSON)
                .or_insert_with(|| Value::Object(Map::new()));
            let Some(servers) = servers.as_object_mut() else {
                return Err(format!("its \"{SERVERS_JSON}\" is not a JSON object"));
            };
            let want = entry.json();
            if let Some(Value::Object(have)) = servers.get_mut(NAME) {
                if want.iter().all(|(k, v)| have.get(k) == Some(v)) {
                    return Ok(None);
                }
                // Keep what else the entry has (an "env", say).
                for (k, v) in want {
                    have.insert(k, v);
                }
            } else {
                servers.insert(NAME.to_string(), Value::Object(want));
            }
        }
        Op::Remove => {
            let Some(servers) = top.get_mut(SERVERS_JSON).and_then(Value::as_object_mut) else {
                return Ok(None);
            };
            if servers.shift_remove(NAME).is_none() {
                return Ok(None);
            }
        }
    }
    let pretty = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    // serde_json indents by two spaces, and only indentation starts a line
    // (strings cannot hold a raw line break): re-indent in the file's unit.
    let unit = indent_unit(body);
    let mut out = String::with_capacity(pretty.len() + pretty.len() / 4);
    for line in pretty.lines() {
        let text = line.trim_start_matches(' ');
        for _ in 0..(line.len() - text.len()) / 2 {
            out.push_str(unit);
        }
        out.push_str(text);
        out.push('\n');
    }
    Ok(Some(out))
}

/// One level of indentation as the file has it: that of its first indented
/// line that is not blank, or two spaces.
fn indent_unit(body: &str) -> &str {
    body.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| &l[..l.len() - l.trim_start_matches([' ', '\t']).len()])
        .find(|ws| !ws.is_empty())
        .unwrap_or("  ")
}

/// Whether JSON text has `//` or `/* */` comments outside its strings.
fn has_comments(text: &str) -> bool {
    comment_spans(text).next().is_some()
}

/// The byte ranges of the comments in JSON text (outside strings).
fn comment_spans(text: &str) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    let bytes = text.as_bytes();
    let mut i = 0;
    std::iter::from_fn(move || {
        let mut in_string = false;
        while i < bytes.len() {
            let b = bytes[i];
            if in_string {
                match b {
                    b'\\' => i += 1,
                    b'"' => in_string = false,
                    _ => {}
                }
                i += 1;
                continue;
            }
            match (b, bytes.get(i + 1)) {
                (b'"', _) => in_string = true,
                (b'/', Some(b'/')) => {
                    let start = i;
                    while i < bytes.len() && bytes[i] != b'\n' {
                        i += 1;
                    }
                    return Some(start..i);
                }
                (b'/', Some(b'*')) => {
                    let start = i;
                    i += 2;
                    while i < bytes.len() && !(bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/'))
                    {
                        i += 1;
                    }
                    i = (i + 2).min(bytes.len());
                    return Some(start..i);
                }
                _ => {}
            }
            i += 1;
        }
        None
    })
}

/// JSON text with its comments blanked out, for reading settings that have
/// them (some apps allow comments). Never written back.
fn without_comments(text: &str) -> String {
    let mut out = text.to_string();
    let spans: Vec<_> = comment_spans(text).collect();
    for span in spans.into_iter().rev() {
        // Keep line breaks so error positions still match the file.
        let blank: String = text[span.clone()]
            .chars()
            .map(|c| if c == '\n' { '\n' } else { ' ' })
            .collect();
        out.replace_range(span, &blank);
    }
    out
}

fn edit_toml(body: &str, op: Op) -> Result<Option<String>, String> {
    use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, value};
    let mut doc: DocumentMut = body
        .parse()
        .map_err(|e| format!("it is not valid TOML ({})", toml_error(body, &e)))?;
    match op {
        Op::Add(entry) => {
            let servers = doc.entry(SERVERS_TOML).or_insert_with(|| {
                // `[mcp_servers.diving]` alone, without an empty `[mcp_servers]`.
                let mut t = Table::new();
                t.set_implicit(true);
                Item::Table(t)
            });
            let inline = servers.is_inline_table();
            let Some(servers) = servers.as_table_like_mut() else {
                return Err(format!("its {SERVERS_TOML} is not a table"));
            };
            let args = || Array::from_iter(entry.args.iter().map(String::as_str));
            if let Some(have) = servers.get_mut(NAME).and_then(Item::as_table_like_mut) {
                let same_command =
                    have.get("command").and_then(Item::as_str) == Some(entry.command.as_str());
                let same_args = have.get("args").and_then(Item::as_array).is_some_and(|a| {
                    a.iter()
                        .map(|v| v.as_str())
                        .eq(entry.args.iter().map(|s| Some(s.as_str())))
                });
                if same_command && same_args {
                    return Ok(None);
                }
                have.insert("command", value(entry.command.as_str()));
                have.insert("args", value(args()));
            } else {
                let mut t = Table::new();
                t.insert("command", value(entry.command.as_str()));
                t.insert("args", value(args()));
                let item = if inline {
                    let t: InlineTable = t.into_inline_table();
                    Item::Value(t.into())
                } else {
                    Item::Table(t)
                };
                servers.insert(NAME, item);
            }
        }
        Op::Remove => {
            let Some(servers) = doc.get_mut(SERVERS_TOML).and_then(Item::as_table_like_mut) else {
                return Ok(None);
            };
            if servers.remove(NAME).is_none() {
                return Ok(None);
            }
        }
    }
    Ok(Some(doc.to_string()))
}

/// A TOML error as its message and position only: the full error quotes
/// the line, and settings can hold secrets that must not reach the screen
/// or a bug report.
fn toml_error(body: &str, e: &toml_edit::TomlError) -> String {
    let message = e.message().split_whitespace().collect::<Vec<_>>().join(" ");
    match e.span() {
        Some(span) => {
            let before = &body[..span.start.min(body.len())];
            let line = before.matches('\n').count() + 1;
            let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
            format!("{message} at line {line} column {column}")
        }
        None => message,
    }
}

/// Whether an app starts Diving, by its settings file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// The app's folder is missing: it has not run for this user.
    NotInstalled,
    /// Diving's entry is not there (or there is no settings file yet).
    NotSetUp,
    /// Diving's entry is there: the app starts `command`.
    SetUp { command: String },
    /// The file could not be read or understood.
    Unreadable(String),
}

/// Whether the settings file has Diving's entry.
pub fn status(kind: Kind, file: &Path) -> Status {
    let text = match fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound => return Status::NotSetUp,
        Err(e) => return Status::Unreadable(e.to_string()),
    };
    let body = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let command = match kind {
        Kind::Toml => match body.parse::<toml_edit::DocumentMut>() {
            Ok(doc) => doc.get(SERVERS_TOML).and_then(|s| s.get(NAME)).map(|e| {
                e.get("command")
                    .and_then(|c| c.as_str())
                    .unwrap_or("")
                    .to_string()
            }),
            Err(e) => {
                return Status::Unreadable(format!("not valid TOML ({})", toml_error(body, &e)));
            }
        },
        Kind::Json | Kind::Paste | Kind::Command => {
            match serde_json::from_str::<Value>(&without_comments(body)) {
                Ok(v) => v.get(SERVERS_JSON).and_then(|s| s.get(NAME)).map(|e| {
                    e.get("command")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                }),
                Err(e) => return Status::Unreadable(format!("not valid JSON ({e})")),
            }
        }
    };
    match command {
        Some(command) => Status::SetUp { command },
        None => Status::NotSetUp,
    }
}

/// Whether an app's settings file has Diving's entry, by the app.
pub fn app_status(id: ClientId, env: &Env) -> Option<(Location, Status)> {
    let loc = location(id, env)?;
    let status = if loc.app_dir.is_dir() {
        status(client(id).kind, &loc.file)
    } else {
        Status::NotInstalled
    };
    Some((loc, status))
}

/// What [`apply`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The file needs no change, and was not touched.
    Unchanged,
    /// The file was written; the previous one, if any, was saved first.
    Written { backup: Option<PathBuf> },
    /// A dry run: what would change, as a unified diff.
    WouldChange { diff: String },
}

/// Change a settings file, or with `dry_run` show how it would change. A
/// file that is a symbolic link (as dotfile managers make them) is changed
/// where the link points, so the link stays.
pub fn apply(kind: Kind, file: &Path, op: Op, dry_run: bool) -> Result<Outcome, String> {
    let file = &resolve_links(file);
    let before = match fs::read(file) {
        Ok(bytes) => {
            Some(String::from_utf8(bytes).map_err(|_| "it is not UTF-8 text".to_string())?)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(format!("Diving could not read it ({e})")),
    };
    let Some(after) = edit(kind, before.as_deref(), op)? else {
        return Ok(Outcome::Unchanged);
    };
    if dry_run {
        let label = file.display().to_string();
        let diff = crate::textdiff::unified(before.as_deref().unwrap_or(""), &after, &label, 3);
        return Ok(Outcome::WouldChange { diff });
    }
    if let Some(dir) = file.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(|e| format!("Diving could not create its folder ({e})"))?;
    }
    let backup = match &before {
        Some(text) => Some(backup(file, text.as_bytes()).map_err(|e| {
            format!("Diving could not save a copy of it first ({e}), so it changed nothing")
        })?),
        None => None,
    };
    replace(file, &after).map_err(|e| format!("Diving could not write it ({e})"))?;
    Ok(Outcome::Written { backup })
}

/// The file a chain of symbolic links ends at (the path itself if it is
/// not a link).
fn resolve_links(file: &Path) -> PathBuf {
    let mut path = file.to_path_buf();
    for _ in 0..40 {
        let is_link = fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink());
        let Some(target) = is_link.then(|| fs::read_link(&path).ok()).flatten() else {
            break;
        };
        // A relative target is relative to the link's folder.
        path = match path.parent() {
            Some(dir) => dir.join(target),
            None => target,
        };
    }
    path
}

fn with_suffix(file: &Path, suffix: &str) -> PathBuf {
    let mut name = file.file_name().map(OsString::from).unwrap_or_default();
    name.push(suffix);
    file.with_file_name(name)
}

/// Save `bytes` (the file as it was read) next to it, under a name no
/// earlier backup has: FILE.diving-backup, then FILE.diving-backup-2, ...
fn backup(file: &Path, bytes: &[u8]) -> std::io::Result<PathBuf> {
    for n in 1..=1000 {
        let path = if n == 1 {
            with_suffix(file, ".diving-backup")
        } else {
            with_suffix(file, &format!(".diving-backup-{n}"))
        };
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                f.write_all(bytes)?;
                f.sync_all()?;
                return Ok(path);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("there are 1000 backups already"))
}

/// Replace the file in one step: the app reads the old file or the new
/// one, never a part.
fn replace(file: &Path, text: &str) -> std::io::Result<()> {
    let tmp = with_suffix(file, ".diving-tmp");
    let _ = fs::remove_file(&tmp);
    let written = (|| {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, file)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// Whether the program is a Cargo build output (target\debug or
/// target\release, possibly under a target triple): apps set up to start
/// it break when it is rebuilt or cleaned.
pub fn in_build_folder(exe: &Path) -> bool {
    let parts: Vec<String> = exe
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    let build = |s: &str| s == "debug" || s == "release";
    parts.windows(2).any(|w| w[0] == "target" && build(&w[1]))
        || parts.windows(3).any(|w| w[0] == "target" && build(&w[2]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(command: &str) -> Entry {
        Entry {
            command: command.to_string(),
            args: vec!["mcp".to_string()],
        }
    }

    fn add(kind: Kind, text: Option<&str>, e: &Entry) -> Option<String> {
        edit(kind, text, Op::Add(e)).unwrap()
    }

    #[test]
    fn the_names_are_the_command_line_names() {
        use clap::ValueEnum;
        for id in ClientId::value_variants() {
            let name = id.to_possible_value().unwrap();
            assert_eq!(name.get_name(), id.as_str());
            assert!(CLIENTS.iter().any(|c| c.id == *id));
        }
    }

    #[test]
    fn a_new_json_file_gets_the_entry() {
        let e = entry(r"C:\Program Files\Diving\diving.exe");
        let text = add(Kind::Json, None, &e).unwrap();
        assert_eq!(
            text,
            "{\n  \"mcpServers\": {\n    \"diving\": {\n      \"command\": \"C:\\\\Program Files\\\\Diving\\\\diving.exe\",\n      \"args\": [\n        \"mcp\"\n      ]\n    }\n  }\n}\n"
        );
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["mcpServers"]["diving"]["command"], e.command);
        // An empty file counts as a new one.
        assert_eq!(
            add(Kind::Json, Some(" \n"), &e).as_deref(),
            Some(text.as_str())
        );
    }

    #[test]
    fn json_edits_keep_the_rest_of_the_file_as_it_was() {
        let before = "\u{feff}{\r\n    \"zeta\": 1,\r\n    \"mcpServers\": {\r\n        \"other\": {\r\n            \"command\": \"x\"\r\n        }\r\n    },\r\n    \"alpha\": [true, null]\r\n}\r\n";
        let e = entry(r"C:\d\diving.exe");
        let after = add(Kind::Json, Some(before), &e).unwrap();
        assert!(
            after.starts_with("\u{feff}{\r\n    \"zeta\": 1,\r\n"),
            "{after:?}"
        );
        assert!(
            !after.replace("\r\n", "").contains('\n'),
            "a lone LF: {after:?}"
        );
        let v: Value = serde_json::from_str(after.trim_start_matches('\u{feff}')).unwrap();
        let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["zeta", "mcpServers", "alpha"], "key order");
        let servers: Vec<_> = v["mcpServers"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert_eq!(servers, ["other", "diving"], "added after the others");
        assert_eq!(v["alpha"], serde_json::json!([true, null]));
        assert!(
            after.contains("\r\n        \"diving\": {\r\n            \"command\""),
            "{after:?}"
        );

        // A second run changes nothing.
        assert_eq!(add(Kind::Json, Some(&after), &e), None);
        // Removing gives back the original, but for the array's layout.
        let removed = edit(Kind::Json, Some(&after), Op::Remove).unwrap().unwrap();
        let v: Value = serde_json::from_str(removed.trim_start_matches('\u{feff}')).unwrap();
        let w: Value = serde_json::from_str(before.trim_start_matches('\u{feff}')).unwrap();
        assert_eq!(v, w);
        assert_eq!(edit(Kind::Json, Some(&removed), Op::Remove).unwrap(), None);
    }

    #[test]
    fn an_entry_with_more_keys_keeps_them() {
        let before = r#"{"mcpServers": {"diving": {"command": "C:\\old\\diving.exe", "args": ["mcp"], "env": {"A": "1"}}}}"#;
        let same = r#"{"mcpServers": {"diving": {"command": "C:\\new\\diving.exe", "args": ["mcp"], "env": {"A": "1"}}}}"#;
        assert_eq!(
            add(Kind::Json, Some(same), &entry(r"C:\new\diving.exe")),
            None
        );
        let after = add(Kind::Json, Some(before), &entry(r"C:\new\diving.exe")).unwrap();
        let v: Value = serde_json::from_str(&after).unwrap();
        assert_eq!(v["mcpServers"]["diving"]["command"], r"C:\new\diving.exe");
        assert_eq!(v["mcpServers"]["diving"]["env"]["A"], "1");
    }

    #[test]
    fn json_that_cannot_be_kept_is_refused() {
        let e = entry("d.exe");
        let err = |text: &str| edit(Kind::Json, Some(text), Op::Add(&e)).unwrap_err();
        let broken = err("{\"a\": 1,}");
        assert!(broken.starts_with("it is not valid JSON ("), "{broken}");
        assert!(broken.contains("line 1 column"), "{broken}");
        assert!(err("[1, 2]").contains("does not hold a JSON object"));
        assert!(err("{\"mcpServers\": []}").contains("\"mcpServers\" is not a JSON object"));
        let commented = "{\n  // my servers\n  \"mcpServers\": {}\n}";
        assert!(
            err(commented).contains("has comments"),
            "{}",
            err(commented)
        );
        assert!(err("{/* x */ \"mcpServers\": {}}").contains("has comments"));
        // Removing from a file that cannot be read is refused too.
        assert!(edit(Kind::Json, Some("{oops"), Op::Remove).is_err());
    }

    #[test]
    fn comments_are_found_outside_strings_only() {
        assert!(!has_comments(
            r#"{"url": "https://example.com/a//b", "s": "/* no */"}"#
        ));
        assert!(!has_comments(r#"{"q": "say \"//\" twice"}"#));
        assert!(has_comments("{\n// yes\n}"));
        let jsonc =
            "{\n  // servers\n  \"mcpServers\": {\"diving\": {\"command\": \"a//b\"}} /* end */\n}";
        let clean = without_comments(jsonc);
        let v: Value = serde_json::from_str(&clean).unwrap();
        assert_eq!(v["mcpServers"]["diving"]["command"], "a//b");
        assert_eq!(clean.lines().count(), jsonc.lines().count());
    }

    #[test]
    fn the_indentation_follows_the_file() {
        let tabs = "{\n\t\"mcpServers\": {}\n}\n";
        let after = add(Kind::Json, Some(tabs), &entry("d.exe")).unwrap();
        assert!(
            after.contains("\n\t\t\"diving\": {\n\t\t\t\"command\": \"d.exe\""),
            "{after:?}"
        );
        // One line in, pretty out.
        let after = add(Kind::Json, Some(r#"{"mcpServers":{}}"#), &entry("d.exe")).unwrap();
        assert!(
            after.starts_with("{\n  \"mcpServers\": {\n    \"diving\""),
            "{after:?}"
        );
    }

    #[test]
    fn a_new_toml_file_gets_a_table() {
        let e = entry(r"C:\Program Files\Diving\diving.exe");
        let text = add(Kind::Toml, None, &e).unwrap();
        let doc: toml_edit::DocumentMut = text.parse().unwrap();
        assert_eq!(
            doc["mcp_servers"]["diving"]["command"].as_str(),
            Some(e.command.as_str())
        );
        assert_eq!(
            doc["mcp_servers"]["diving"]["args"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(text.starts_with("[mcp_servers.diving]\n"), "{text}");
        assert!(!text.contains("[mcp_servers]\n"), "{text}");
    }

    #[test]
    fn toml_edits_keep_comments_and_other_servers() {
        let before = "# my settings\nmodel = \"x\" # the model\n\n[mcp_servers.docs]\ncommand = \"docs-server\"\nargs = [\"--verbose\"]\n\n[mcp_servers.docs.env]\nA = \"1\"\n";
        let e = entry(r"C:\d\diving.exe");
        let after = add(Kind::Toml, Some(before), &e).unwrap();
        assert!(after.starts_with(before), "{after}");
        assert!(after.contains("[mcp_servers.diving]"), "{after}");
        assert_eq!(add(Kind::Toml, Some(&after), &e), None, "second run");
        let moved = add(Kind::Toml, Some(&after), &entry(r"D:\diving.exe")).unwrap();
        assert!(
            moved.contains(r#"command = 'D:\diving.exe'"#)
                || moved.contains(r#"command = "D:\\diving.exe""#),
            "{moved}"
        );
        let removed = edit(Kind::Toml, Some(&after), Op::Remove).unwrap().unwrap();
        assert_eq!(removed.trim_end(), before.trim_end());
        assert_eq!(edit(Kind::Toml, Some(before), Op::Remove).unwrap(), None);
        // Line endings follow the file.
        let crlf = before.replace('\n', "\r\n");
        let after = add(Kind::Toml, Some(&crlf), &e).unwrap();
        assert!(!after.replace("\r\n", "").contains('\n'), "{after:?}");
    }

    #[test]
    fn toml_inline_server_tables_stay_inline() {
        let before = "mcp_servers = { docs = { command = \"d\" } }\n";
        let after = add(Kind::Toml, Some(before), &entry("x.exe")).unwrap();
        let doc: toml_edit::DocumentMut = after.parse().unwrap();
        assert_eq!(
            doc["mcp_servers"]["diving"]["command"].as_str(),
            Some("x.exe")
        );
        assert_eq!(doc["mcp_servers"]["docs"]["command"].as_str(), Some("d"));
        assert_eq!(after.lines().count(), 1, "{after}");
    }

    #[test]
    fn toml_that_cannot_be_read_is_refused() {
        let e = entry("d.exe");
        let err = edit(Kind::Toml, Some("[mcp_servers\ncommand = 1"), Op::Add(&e)).unwrap_err();
        assert!(err.starts_with("it is not valid TOML ("), "{err}");
        assert!(err.contains("at line 1 column"), "{err}");
        // The position, never the line: settings can hold secrets.
        let err = edit(
            Kind::Toml,
            Some("model = \"m\"\napi_key = sk-secret-123\n"),
            Op::Add(&e),
        )
        .unwrap_err();
        assert!(err.contains("at line 2 column 11"), "{err}");
        assert!(!err.contains("sk-secret"), "{err}");
        let dir = temp_dir("toml-secret");
        let file = dir.join("config.toml");
        fs::write(&file, "api_key = sk-secret-123\n").unwrap();
        let Status::Unreadable(why) = status(Kind::Toml, &file) else {
            panic!("read");
        };
        assert!(!why.contains("sk-secret"), "{why}");
        let _ = fs::remove_dir_all(&dir);
        let err = edit(Kind::Toml, Some("mcp_servers = 3\n"), Op::Add(&e)).unwrap_err();
        assert!(err.contains("mcp_servers is not a table"), "{err}");
    }

    #[test]
    fn the_snippet_and_command_line_quote_paths() {
        let e = entry(r"C:\Program Files\Diving\diving.exe");
        assert_eq!(
            e.command_line(),
            r#""C:\Program Files\Diving\diving.exe" mcp"#
        );
        assert_eq!(
            entry(r"C:\d\diving.exe").command_line(),
            r"C:\d\diving.exe mcp"
        );
        let s = e.snippet();
        assert!(s.starts_with("\"diving\": {"), "{s}");
        let v: Value = serde_json::from_str(&format!("{{{s}}}")).unwrap();
        assert_eq!(v["diving"]["command"], e.command);
    }

    #[test]
    fn locations_follow_the_environment() {
        let env = Env::from_vars(&|k| match k {
            "APPDATA" => Some(r"C:\Users\a\AppData\Roaming".into()),
            "USERPROFILE" => Some(r"C:\Users\a".into()),
            _ => None,
        });
        let file = |id| location(id, &env).unwrap().file;
        assert_eq!(
            file(ClientId::ClaudeDesktop),
            Path::new(r"C:\Users\a\AppData\Roaming")
                .join("Claude")
                .join("claude_desktop_config.json")
        );
        assert_eq!(
            file(ClientId::Codex),
            Path::new(r"C:\Users\a").join(".codex").join("config.toml")
        );
        assert_eq!(
            file(ClientId::Gemini),
            Path::new(r"C:\Users\a")
                .join(".gemini")
                .join("settings.json")
        );
        assert_eq!(location(ClientId::ClaudeCode, &env), None);
        assert_eq!(location(ClientId::McpJson, &env), None);
        let codex = Env {
            codex_home: Some(PathBuf::from(r"D:\codex")),
            ..env.clone()
        };
        assert_eq!(
            location(ClientId::Codex, &codex).unwrap().file,
            Path::new(r"D:\codex").join("config.toml")
        );
        // Without the variables, no location rather than a guess.
        assert_eq!(location(ClientId::ClaudeDesktop, &Env::default()), None);
    }

    #[test]
    #[cfg(unix)]
    fn a_linked_settings_file_is_changed_where_it_points() {
        let dir = temp_dir("link");
        let real = dir.join("dotfiles").join("settings.json");
        fs::create_dir_all(real.parent().unwrap()).unwrap();
        fs::write(&real, "{}\n").unwrap();
        let link = dir.join("settings.json");
        std::os::unix::fs::symlink(Path::new("dotfiles").join("settings.json"), &link).unwrap();
        let e = entry("d.exe");
        let Ok(Outcome::Written { backup: Some(b) }) = apply(Kind::Json, &link, Op::Add(&e), false)
        else {
            panic!("not written");
        };
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the link stays"
        );
        assert_eq!(b, dir.join("dotfiles").join("settings.json.diving-backup"));
        assert_eq!(
            status(Kind::Json, &real),
            Status::SetUp {
                command: "d.exe".into()
            }
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_folders_are_recognized() {
        assert!(in_build_folder(Path::new(
            "/src/diving/target/debug/diving"
        )));
        assert!(in_build_folder(Path::new(
            "/src/diving/target/x86_64-pc-windows-msvc/release/diving.exe"
        )));
        assert!(in_build_folder(Path::new(
            "/src/diving/Target/Release/diving.exe"
        )));
        assert!(!in_build_folder(Path::new("/opt/diving/bin/diving")));
        assert!(!in_build_folder(Path::new("/target/practice/diving")));
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("diving-clients-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn apply_backs_up_writes_whole_files_and_reports_status() {
        let dir = temp_dir("apply");
        let file = dir.join("settings.json");
        let e = entry(r"C:\d\diving.exe");
        assert_eq!(status(Kind::Json, &file), Status::NotSetUp);

        // A new file: written, nothing to back up.
        assert_eq!(
            apply(Kind::Json, &file, Op::Add(&e), false),
            Ok(Outcome::Written { backup: None })
        );
        assert_eq!(
            status(Kind::Json, &file),
            Status::SetUp {
                command: e.command.clone()
            }
        );
        assert_eq!(
            apply(Kind::Json, &file, Op::Add(&e), false),
            Ok(Outcome::Unchanged)
        );

        // A dry run shows the change and writes nothing.
        let before = fs::read(&file).unwrap();
        let Ok(Outcome::WouldChange { diff }) = apply(Kind::Json, &file, Op::Remove, true) else {
            panic!("no diff");
        };
        assert!(diff.contains("-    \"diving\": {"), "{diff}");
        assert_eq!(fs::read(&file).unwrap(), before);

        // Each change saves the file as it was, under a new name.
        let Ok(Outcome::Written {
            backup: Some(first),
        }) = apply(Kind::Json, &file, Op::Remove, false)
        else {
            panic!("no backup");
        };
        assert_eq!(first, dir.join("settings.json.diving-backup"));
        assert_eq!(fs::read(&first).unwrap(), before);
        let Ok(Outcome::Written {
            backup: Some(second),
        }) = apply(Kind::Json, &file, Op::Add(&e), false)
        else {
            panic!("no second backup");
        };
        assert_eq!(second, dir.join("settings.json.diving-backup-2"));
        assert_eq!(
            fs::read(&first).unwrap(),
            before,
            "the first backup was kept"
        );
        assert!(!dir.join("settings.json.diving-tmp").exists());

        // A broken file is left alone.
        fs::write(&file, "{broken").unwrap();
        let err = apply(Kind::Json, &file, Op::Add(&e), false).unwrap_err();
        assert!(err.contains("not valid JSON"), "{err}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "{broken");
        assert!(matches!(status(Kind::Json, &file), Status::Unreadable(_)));

        // Settings with comments can still be read.
        fs::write(
            &file,
            "{\n // mine\n \"mcpServers\": {\"diving\": {\"command\": \"z\"}}\n}",
        )
        .unwrap();
        assert_eq!(
            status(Kind::Json, &file),
            Status::SetUp {
                command: "z".into()
            }
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
