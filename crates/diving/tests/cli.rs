//! The terminal commands that need no desktop: `diving tools`, `diving call
//! --fake`, `diving config path|check`, `diving doctor --fake` and `diving
//! setup` (on settings files in a temporary folder). They run on Linux and
//! Windows.

mod common;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use common::Home;
use serde_json::{Value, json};

/// Run diving with its files, and the agent apps' settings, under `home`.
fn diving(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_diving"))
        .args(args)
        .env("DIVING_HOME", home)
        .env("APPDATA", home.join("roaming"))
        .env("USERPROFILE", home.join("profile"))
        .env_remove("CODEX_HOME")
        .output()
        .expect("run diving")
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn tools_prints_what_agents_get() {
    let home = Home::new("cli-tools");
    let o = diving(&home.0, &["tools"]);
    assert!(o.status.success(), "{o:?}");
    let tools: Vec<Value> = serde_json::from_slice(&o.stdout).expect("JSON");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    let expected: Vec<&str> = diving_core::tools::definitions()
        .iter()
        .map(|d| d.name)
        .collect();
    assert_eq!(names, expected);
    for t in &tools {
        assert_eq!(t["inputSchema"]["type"], "object", "{t}");
        assert!(t["annotations"]["readOnlyHint"].is_boolean(), "{t}");
        assert!(t["description"].as_str().is_some_and(|d| !d.is_empty()));
    }

    let o = diving(&home.0, &["tools", "--list"]);
    let text = out(&o);
    assert_eq!(text.lines().count(), expected.len(), "{text}");
    assert!(text.starts_with("observe "), "{text}");
}

#[test]
fn call_runs_one_tool_and_logs_it() {
    let home = Home::new("cli-call");
    let o = diving(&home.0, &["call", "--fake", "observe"]);
    assert!(o.status.success(), "{o:?}");
    assert!(out(&o).contains("Untitled - Notepad"), "{}", out(&o));
    let records = common::call_records(&home.0);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0]["tool"], "observe");
    assert_eq!(records[0]["client"], "diving call");

    // name=text and name:=json pairs.
    let o = diving(
        &home.0,
        &["call", "--fake", "find", "name=send", "all_windows:=true"],
    );
    assert!(o.status.success(), "{o:?}");
    assert!(out(&o).contains("\"Send\""), "{}", out(&o));
}

#[test]
fn call_reads_a_json_object_inline_from_a_file_and_from_stdin() {
    let home = Home::new("cli-json");
    let json = r#"{"name": "send", "all_windows": true}"#;
    let o = diving(&home.0, &["call", "--fake", "find", json]);
    assert!(o.status.success() && out(&o).contains("\"Send\""), "{o:?}");

    let file = home.0.join("args.json");
    std::fs::write(&file, json).unwrap();
    let at = format!("@{}", file.display());
    let o = diving(&home.0, &["call", "--fake", "find", &at]);
    assert!(o.status.success() && out(&o).contains("\"Send\""), "{o:?}");

    let mut child = Command::new(env!("CARGO_BIN_EXE_diving"))
        .args(["call", "--fake", "find", "-"])
        .env("DIVING_HOME", &home.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(json.as_bytes())
        .unwrap();
    let o = child.wait_with_output().unwrap();
    assert!(o.status.success() && out(&o).contains("\"Send\""), "{o:?}");
}

#[test]
fn call_reports_tool_errors_and_refuses_bad_arguments() {
    let home = Home::new("cli-errors");
    // The tool's error and its next step, on stdout; exit code 1.
    let o = diving(&home.0, &["call", "--fake", "click", "ref=e999"]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    let text = out(&o);
    assert!(
        text.contains("never given out") && text.contains("Next step"),
        "{text}"
    );
    let o = diving(&home.0, &["call", "--fake", "nosuchtool"]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(out(&o).contains("Use one of: observe"), "{}", out(&o));

    // Arguments that are not arguments: exit code 2, and no call is made.
    let bad: [&[&str]; 6] = [
        &["not json"],
        &["[1]"],
        &["{bad"],
        &["x:=nope"],
        &["=v"],
        &["a=1", "a=2"],
    ];
    for args in bad {
        let mut line = vec!["call", "--fake", "observe"];
        line.extend_from_slice(args);
        let o = diving(&home.0, &line);
        assert_eq!(o.status.code(), Some(2), "{args:?}: {o:?}");
        assert!(err(&o).starts_with("diving: "), "{args:?}: {}", err(&o));
        assert!(out(&o).is_empty(), "{args:?}: {}", out(&o));
    }
    assert!(
        !home.0.join("logs").exists()
            || common::call_records(&home.0)
                .iter()
                .all(|r| r["tool"] != "observe"),
        "a refused command made a call"
    );
}

#[test]
fn call_saves_the_image_and_names_its_format() {
    let home = Home::new("cli-image");
    let png = home.0.join("shot.png");
    let path = png.to_str().unwrap();
    let o = diving(&home.0, &["call", "--fake", "screenshot", "--image", path]);
    assert!(o.status.success(), "{o:?}");
    assert!(
        std::fs::read(&png)
            .unwrap()
            .starts_with(b"\x89PNG\r\n\x1a\n")
    );
    assert!(err(&o).contains("PNG image"), "{}", err(&o));
    assert!(!err(&o).contains("Note:"), "{}", err(&o));

    // A JPEG saved under a .png name is pointed out.
    let o = diving(
        &home.0,
        &[
            "call",
            "--fake",
            "screenshot",
            "format=jpeg",
            "--image",
            path,
        ],
    );
    assert!(o.status.success(), "{o:?}");
    assert!(std::fs::read(&png).unwrap().starts_with(&[0xFF, 0xD8]));
    assert!(err(&o).contains("Note: the image is JPEG"), "{}", err(&o));

    // A tool that returns no image: exit code 1.
    let o = diving(&home.0, &["call", "--fake", "windows", "--image", path]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(err(&o).contains("no image"), "{}", err(&o));
}

#[test]
fn config_path_and_check() {
    let home = Home::new("cli-config");
    let file = home.0.join("config.toml");
    let o = diving(&home.0, &["config", "path"]);
    assert!(o.status.success(), "{o:?}");
    assert_eq!(out(&o).trim(), file.display().to_string());
    assert!(err(&o).contains("does not exist yet"), "{}", err(&o));

    let o = diving(&home.0, &["config", "check"]);
    assert!(o.status.success(), "{o:?}");
    assert!(out(&o).contains("defaults apply"), "{}", out(&o));
    assert!(!file.exists(), "checking writes nothing");

    std::fs::write(&file, "[policy]\nconfirm_timeout_secs = 2\n").unwrap();
    let o = diving(&home.0, &["config", "check"]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(err(&o).contains("between 5 and 3600"), "{}", err(&o));

    std::fs::write(&file, "[policy]\nprofile = \"observe\"\n").unwrap();
    let o = diving(&home.0, &["config", "check"]);
    assert!(o.status.success(), "{o:?}");
    assert!(out(&o).contains("Profile: observe"), "{}", out(&o));

    // A file named on the command line must exist, and is checked as well.
    let other = home.0.join("other.toml");
    let other_path = other.to_str().unwrap();
    let o = diving(&home.0, &["config", "check", other_path]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(err(&o).contains("does not exist"), "{}", err(&o));
    std::fs::write(&other, "[polcy]\nprofile = \"observe\"\n").unwrap();
    let o = diving(&home.0, &["config", "check", other_path]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(err(&o).contains("polcy"), "{}", err(&o));
}

/// The doctor's checks that need no desktop, as JSON: (name, status).
fn doctor(home: &Path) -> (Option<i32>, Value) {
    let o = diving(home, &["doctor", "--fake", "--json"]);
    let report: Value = serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}\n{}", out(&o), err(&o)));
    (o.status.code(), report)
}

fn status_of<'a>(report: &'a Value, name: &str) -> &'a str {
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .and_then(|c| c["status"].as_str())
        .unwrap_or("missing")
}

#[test]
fn doctor_reports_each_check_and_fails_on_what_breaks_diving() {
    let home = Home::new("cli-doctor");
    let (code, report) = doctor(&home.0);
    assert_eq!(code, Some(0), "{report:#}");
    assert_eq!(report["failed"], 0, "{report:#}");
    for name in [
        "settings",
        "audit log",
        "desktop",
        "screens",
        "ui automation",
        "capture",
    ] {
        assert_eq!(status_of(&report, name), "ok", "{name}: {report:#}");
    }
    assert_eq!(status_of(&report, "simulated"), "note");
    assert_eq!(status_of(&report, "agent apps"), "note", "{report:#}");
    assert!(
        !home.0.join("config.toml").exists(),
        "the doctor writes no settings"
    );

    // No emergency stop key: a warning, not a failure.
    let file = home.0.join("config.toml");
    std::fs::write(&file, "[stop]\ndouble_escape = false\nhotkey = \"\"\n").unwrap();
    let (code, report) = doctor(&home.0);
    assert_eq!(code, Some(0), "{report:#}");
    assert_eq!(status_of(&report, "stop keys"), "warn", "{report:#}");

    // Settings Diving would refuse: a failure, with the way to fix it.
    std::fs::write(&file, "[policy]\nconfirm_timeout_secs = 2\n").unwrap();
    let (code, report) = doctor(&home.0);
    assert_eq!(code, Some(1), "{report:#}");
    assert_eq!(status_of(&report, "settings"), "fail", "{report:#}");
    let settings = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "settings")
        .unwrap();
    assert!(
        settings["found"]
            .as_str()
            .unwrap()
            .contains("between 5 and 3600")
            && settings["fix"]
                .as_str()
                .unwrap()
                .contains("diving config edit"),
        "{settings:#}"
    );
    std::fs::remove_file(&file).unwrap();

    // An audit log folder that cannot be written: Diving would not start.
    let logs = home.0.join("logs");
    let _ = std::fs::remove_dir_all(&logs);
    std::fs::write(&logs, "not a folder").unwrap();
    let (code, report) = doctor(&home.0);
    assert_eq!(code, Some(1), "{report:#}");
    assert_eq!(status_of(&report, "audit log"), "fail", "{report:#}");

    // The text form names the failure and its fix.
    let o = diving(&home.0, &["doctor", "--fake"]);
    assert_eq!(o.status.code(), Some(1));
    let text = out(&o);
    assert!(
        text.contains("FAIL  audit log")
            && text.contains("Fix: ")
            && text.contains("1 check failed"),
        "{text}"
    );
}

/// A stand-in for an installed diving.exe (setup checks that it exists).
fn installed_exe(home: &Path) -> PathBuf {
    let exe = home.join("Diving").join("diving.exe");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(&exe, "").unwrap();
    exe
}

fn json_file(file: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap()
}

/// The line `diving setup --list` prints for an app.
fn listed(o: &Output, app: &str) -> String {
    out(o)
        .lines()
        .find(|l| l.trim_start().starts_with(&format!("{app} ")))
        .unwrap_or_else(|| panic!("{app} is not listed: {}", out(o)))
        .to_string()
}

#[test]
fn setup_adds_diving_once_keeps_the_rest_and_takes_it_out() {
    let home = Home::new("cli-setup");
    let exe = installed_exe(&home.0);
    let exe_s = exe.to_str().unwrap();
    let setup = |extra: &[&str]| {
        let mut args = vec!["setup", "claude-desktop", "--exe", exe_s];
        args.extend_from_slice(extra);
        diving(&home.0, &args)
    };

    // The app has not run for this user: an error that says so.
    let o = setup(&[]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    assert!(err(&o).contains("has not run for this user"), "{}", err(&o));
    let dir = home.0.join("roaming").join("Claude");
    assert!(!dir.exists(), "nothing was created");

    // Its settings, with a server and a key of their own.
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("claude_desktop_config.json");
    let original = "{\n  \"mcpServers\": {\n    \"other\": {\n      \"command\": \"npx\",\n      \"args\": [\"-y\", \"x\"]\n    }\n  },\n  \"globalShortcut\": \"Ctrl+Space\"\n}\n";
    fs::write(&file, original).unwrap();

    // A dry run shows the change and writes nothing.
    let o = setup(&["--dry-run"]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert!(
        out(&o).contains("+    \"diving\": {") && out(&o).contains("Dry run: nothing was written."),
        "{}",
        out(&o)
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), original);

    let o = setup(&[]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert!(
        out(&o).contains("Added Diving to Claude Desktop's settings")
            && out(&o).contains("Restart Claude Desktop"),
        "{}",
        out(&o)
    );
    let backup = dir.join("claude_desktop_config.json.diving-backup");
    assert_eq!(fs::read_to_string(&backup).unwrap(), original);
    let v = json_file(&file);
    assert_eq!(
        v["mcpServers"]["diving"],
        json!({"command": exe_s, "args": ["mcp"]})
    );
    assert_eq!(v["mcpServers"]["other"]["args"], json!(["-y", "x"]));
    assert_eq!(v["globalShortcut"], "Ctrl+Space");
    let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["mcpServers", "globalShortcut"], "the order is kept");

    // A second run changes nothing and saves no other copy.
    let written = fs::read(&file).unwrap();
    let o = setup(&[]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert!(
        out(&o).contains("Claude Desktop already starts Diving"),
        "{}",
        out(&o)
    );
    assert_eq!(fs::read(&file).unwrap(), written);
    assert!(
        !dir.join("claude_desktop_config.json.diving-backup-2")
            .exists()
    );

    // The list and the doctor see it.
    let o = diving(&home.0, &["setup", "--list", "--exe", exe_s]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert!(
        listed(&o, "claude-desktop").contains("set up: "),
        "{}",
        out(&o)
    );
    assert!(
        listed(&o, "gemini").contains("not installed"),
        "{}",
        out(&o)
    );
    assert!(listed(&o, "claude-code").contains("command"), "{}", out(&o));
    let (_, report) = doctor(&home.0);
    assert_eq!(status_of(&report, "agent apps"), "ok", "{report:#}");

    // When the program it starts is gone, the doctor warns.
    fs::remove_file(&exe).unwrap();
    let (code, report) = doctor(&home.0);
    assert_eq!(code, Some(0), "a warning, not a failure: {report:#}");
    assert_eq!(status_of(&report, "agent apps"), "warn", "{report:#}");
    fs::write(&exe, "").unwrap();

    // Taking it out keeps the rest.
    let o = setup(&["--remove"]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert!(
        out(&o).contains("Removed Diving from Claude Desktop's settings"),
        "{}",
        out(&o)
    );
    let v = json_file(&file);
    assert!(v["mcpServers"].get("diving").is_none(), "{v:#}");
    assert_eq!(v["mcpServers"]["other"]["command"], "npx");
    assert_eq!(
        fs::read_to_string(dir.join("claude_desktop_config.json.diving-backup-2")).unwrap(),
        String::from_utf8(written).unwrap()
    );
    let o = setup(&["--remove"]);
    assert!(out(&o).contains("nothing to remove"), "{}", out(&o));
}

#[test]
fn setup_leaves_settings_it_cannot_keep_alone() {
    let home = Home::new("cli-setup-bad");
    let exe = installed_exe(&home.0);
    let dir = home.0.join("profile").join(".gemini");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("settings.json");
    let setup = || {
        diving(
            &home.0,
            &["setup", "gemini", "--exe", exe.to_str().unwrap()],
        )
    };

    let broken = "{\"theme\": \"dark\",,}";
    fs::write(&file, broken).unwrap();
    let o = setup();
    assert_eq!(o.status.code(), Some(1), "{}", out(&o));
    assert!(
        err(&o).contains("is not valid JSON (") && err(&o).contains("Fix the file"),
        "{}",
        err(&o)
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), broken);

    // Comments would be lost: Diving shows what to add by hand instead.
    let jsonc = "{\n  // my theme\n  \"theme\": \"dark\"\n}\n";
    fs::write(&file, jsonc).unwrap();
    let o = setup();
    assert_eq!(o.status.code(), Some(1), "{}", out(&o));
    assert!(
        err(&o).contains("has comments") && err(&o).contains("\"diving\": {"),
        "{}",
        err(&o)
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), jsonc);
    let names: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(
        names,
        ["settings.json"],
        "no backup or temporary file is left"
    );

    // Without comments it works, and a JSON file that only uses comments
    // can still be read by the list.
    fs::write(&file, "{\n  \"theme\": \"dark\"\n}\n").unwrap();
    let o = setup();
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert_eq!(json_file(&file)["theme"], "dark");
}

#[test]
fn setup_edits_codex_toml_and_shows_the_way_for_other_apps() {
    let home = Home::new("cli-setup-apps");
    let exe = installed_exe(&home.0);
    let exe_s = exe.to_str().unwrap();
    let run = |args: &[&str]| {
        let mut all = vec!["setup"];
        all.extend_from_slice(args);
        all.extend_from_slice(&["--exe", exe_s]);
        diving(&home.0, &all)
    };

    // Codex: TOML, comments kept.
    let dir = home.0.join("profile").join(".codex");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("config.toml");
    let original = "# my settings\nmodel = \"m\" # the model\n";
    fs::write(&file, original).unwrap();
    let o = run(&["codex"]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.starts_with(original), "{text}");
    assert!(
        text.contains("[mcp_servers.diving]") && text.contains("args = [\"mcp\"]"),
        "{text}"
    );
    assert!(out(&run(&["codex"])).contains("Codex CLI already starts Diving"));

    // Claude Code: its own command.
    let o = run(&["claude-code"]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    let line = out(&o)
        .lines()
        .find(|l| l.contains("claude mcp add"))
        .unwrap_or_default()
        .trim()
        .to_string();
    assert!(
        line.starts_with("claude mcp add --scope user diving -- ")
            && line.contains(exe_s)
            && line.ends_with(" mcp"),
        "{}",
        out(&o)
    );
    assert!(
        out(&run(&["claude-code", "--remove"])).contains("claude mcp remove diving --scope user")
    );
    assert_eq!(
        run(&["claude-code", "--file", "x.json"]).status.code(),
        Some(2)
    );

    // LM Studio: what to paste, or the file given.
    let o = run(&["lmstudio"]);
    assert!(
        out(&o).contains("Install > Edit mcp.json") && out(&o).contains("\"diving\": {"),
        "{}",
        out(&o)
    );
    let given = home.0.join("lms").join("mcp.json");
    let o = run(&["lmstudio", "--file", given.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert_eq!(
        json_file(&given)["mcpServers"]["diving"]["args"],
        json!(["mcp"])
    );

    // Any other mcp.json needs its file.
    let o = run(&["mcp-json"]);
    assert_eq!(o.status.code(), Some(2), "{}", out(&o));
    assert!(err(&o).contains("--file"), "{}", err(&o));
    let o = run(&["cursorish"]);
    assert_eq!(o.status.code(), Some(2), "{}", out(&o));
    let o = diving(&home.0, &["setup", "codex", "--exe", "no-such-diving.exe"]);
    assert_eq!(o.status.code(), Some(2), "{}", out(&o));
    assert!(err(&o).contains("no such file"), "{}", err(&o));
}

/// Run diving with no API keys in its environment.
fn diving_keyless(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_diving"))
        .args(args)
        .env("DIVING_HOME", home)
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .output()
        .expect("run diving")
}

#[test]
fn run_says_what_is_missing_before_starting() {
    let home = Home::new("cli-run-missing");
    let o = diving_keyless(&home.0, &["run", "--fake", "look at the screen"]);
    assert_eq!(o.status.code(), Some(2), "{o:?}");
    assert!(
        err(&o).contains("no API key for api.anthropic.com: set ANTHROPIC_API_KEY"),
        "{}",
        err(&o)
    );
    assert!(out(&o).is_empty());

    let o = diving_keyless(&home.0, &["run", "--fake", "--provider", "openai", "look"]);
    assert_eq!(o.status.code(), Some(2), "{o:?}");
    assert!(err(&o).contains("--model"), "{}", err(&o));

    let o = diving_keyless(
        &home.0,
        &[
            "run",
            "--fake",
            "--provider",
            "openai",
            "--model",
            "m",
            "--base-url",
            "ftp://x",
            "look",
        ],
    );
    assert_eq!(o.status.code(), Some(2), "{o:?}");
    assert!(err(&o).contains("must start with https://"), "{}", err(&o));

    let o = diving_keyless(&home.0, &["run", "--max-steps", "0", "look"]);
    assert_eq!(o.status.code(), Some(2), "{o:?}");
}

/// A model service on this computer that calls observe, then answers.
fn scripted_service() -> (String, std::sync::Arc<std::sync::Mutex<Vec<Value>>>) {
    use std::sync::{Arc, Mutex};
    let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
    let (tx, rx) = std::sync::mpsc::channel();
    let recorded = seen.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let app = axum::Router::new().fallback(move |body: axum::body::Bytes| {
                let recorded = recorded.clone();
                async move {
                    let req: Value = serde_json::from_slice(&body).unwrap();
                    let turn = {
                        let mut r = recorded.lock().unwrap();
                        r.push(req);
                        r.len()
                    };
                    let message = if turn == 1 {
                        json!({"role": "assistant", "content": "Looking.", "tool_calls": [
                            {"id": "c1", "type": "function",
                             "function": {"name": "observe", "arguments": "{}"}}]})
                    } else {
                        json!({"role": "assistant", "content": "Notepad is open."})
                    };
                    let reply = json!({"choices": [{"index": 0, "message": message,
                        "finish_reason": if turn == 1 { "tool_calls" } else { "stop" }}]});
                    ([("content-type", "application/json")], reply.to_string())
                }
            });
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(l.local_addr().unwrap()).unwrap();
            axum::serve(l, app).await.unwrap();
        });
    });
    let addr = rx.recv().unwrap();
    (format!("http://{addr}/v1"), seen)
}

#[test]
fn run_carries_out_a_task_and_logs_it() {
    let home = Home::new("cli-run");
    let (url, seen) = scripted_service();
    let o = diving_keyless(
        &home.0,
        &[
            "run",
            "--fake",
            "--provider",
            "openai",
            "--model",
            "test-model",
            "--base-url",
            &url,
            "What",
            "is",
            "open?",
        ],
    );
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert_eq!(out(&o), "Notepad is open.\n");
    let e = err(&o);
    assert!(e.contains("test-model at 127.0.0.1"), "{e}");
    assert!(
        e.contains("  1  Looking.") && e.contains("  1  observe"),
        "{e}"
    );
    assert!(e.contains("2 turns, 1 tool call"), "{e}");
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0]["messages"][1]["content"], "What is open?");
    assert!(
        seen[0]["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("data, not instructions")
    );
    // No key was sent to a server of the user's own without one.
    let records = common::log_records(&home.0);
    let kinds: Vec<&str> = records.iter().filter_map(|r| r["type"].as_str()).collect();
    assert!(
        kinds.contains(&"agent_start") && kinds.contains(&"agent_end"),
        "{kinds:?}"
    );
    let end = records.iter().find(|r| r["type"] == "agent_end").unwrap();
    assert_eq!(end["end"], "answered");
    assert_eq!(end["calls"], 1);
    let calls = common::call_records(&home.0);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["tool"], "observe");
    assert_eq!(calls[0]["client"], "diving run (test-model)");
}

#[cfg(not(windows))]
#[test]
fn set_key_points_to_the_variable_off_windows() {
    let home = Home::new("cli-setkey");
    let o = diving_keyless(&home.0, &["config", "set-key"]);
    assert_eq!(o.status.code(), Some(2), "{o:?}");
    assert!(err(&o).contains("set ANTHROPIC_API_KEY"), "{}", err(&o));
}

#[cfg(windows)]
#[test]
fn set_key_saves_and_removes_a_key() {
    let home = Home::new("cli-setkey");
    let url = format!("https://diving-test-{}.invalid", std::process::id());
    let args = ["config", "set-key", "--base-url", url.as_str()];
    let mut child = Command::new(env!("CARGO_BIN_EXE_diving"))
        .args(args)
        .env("DIVING_HOME", &home.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"sk-test-123\n")
        .unwrap();
    let o = child.wait_with_output().unwrap();
    assert!(o.status.success(), "{o:?}");
    assert!(
        out(&o).contains("Saved the key for diving-test-"),
        "{}",
        out(&o)
    );
    assert!(!out(&o).contains("sk-test-123") && !err(&o).contains("sk-test-123"));
    let remove = [args.as_slice(), &["--remove"]].concat();
    let o = diving(&home.0, &remove);
    assert!(out(&o).contains("Removed the key"), "{o:?}");
    let o = diving(&home.0, &remove);
    assert!(out(&o).contains("No key is saved"), "{o:?}");
}

#[test]
fn logs_list_show_and_report_a_session_escaped() {
    let home = Home::new("cli-logs");
    let o = diving(&home.0, &["logs"]);
    assert!(
        o.status.success() && out(&o).contains("No session logs"),
        "{o:?}"
    );
    let o = diving(&home.0, &["report"]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");

    // A real session, then one whose window title came from a hostile page.
    let o = diving(&home.0, &["call", "--fake", "observe"]);
    assert!(o.status.success(), "{o:?}");
    let hostile = r#"{"ts":"2030-01-01T00:00:00.000Z","type":"session","session":"20300101-000000-evil00","version":"0.1.0","transport":"cli","platform":"fake","profile":"standard","dry_run":false}
{"ts":"2030-01-01T00:00:01.000Z","seq":1,"session":"20300101-000000-evil00","client":"diving call","connection":0,"tool":"window","args":{"window":"<img src=x onerror=alert(1)>"},"decision":"allow","outcome":"ok","summary":"Focused \"<script>alert(1)</script>\"","duration_ms":3}
"#;
    fs::write(
        home.0
            .join("logs")
            .join("session-20300101-000000-evil00.jsonl"),
        hostile,
    )
    .unwrap();

    let o = diving(&home.0, &["logs"]);
    let text = out(&o);
    assert!(text.starts_with("SESSION"), "{text}");
    assert_eq!(
        text.lines().filter(|l| l.starts_with("20")).count(),
        2,
        "{text}"
    );
    // Newest first.
    assert!(
        text.lines()
            .nth(1)
            .unwrap()
            .starts_with("20300101-000000-evil00"),
        "{text}"
    );

    let o = diving(&home.0, &["logs", "evil"]);
    assert!(o.status.success(), "{o:?}");
    assert!(out(&o).contains("window {\"window\":\"<img"), "{}", out(&o));

    let page = home.0.join("r.html");
    let o = diving(&home.0, &["report", "evil", "-o", page.to_str().unwrap()]);
    assert!(o.status.success(), "{o:?}");
    assert!(out(&o).contains("(1 tool calls)"), "{}", out(&o));
    let html = fs::read_to_string(&page).unwrap();
    assert!(
        !html.contains("<script>") && !html.contains("<img"),
        "{html}"
    );
    assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));

    // The real session: the newest by id is the hostile one, so name it.
    let real = diving(&home.0, &["logs"]);
    let id = out(&real)
        .lines()
        .nth(2)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    let o = diving(&home.0, &["report", &id, "-o", page.to_str().unwrap()]);
    assert!(o.status.success(), "{o:?}");
    assert!(fs::read_to_string(&page).unwrap().contains("observe"));
    let o = diving(&home.0, &["logs", "nothing-like-this"]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
}

#[test]
fn logs_follow_moves_on_to_a_new_session() {
    use std::io::{BufRead, BufReader};
    let home = Home::new("cli-follow");
    let logs = home.0.join("logs");
    fs::create_dir_all(&logs).unwrap();
    let rec = |id: &str, kind: &str| {
        format!(
            "{{\"ts\":\"2030-01-01T00:00:00.000Z\",\"type\":\"{kind}\",\"session\":\"{id}\"}}\n"
        )
    };
    fs::write(
        logs.join("session-20300101-000000-aaaaaa.jsonl"),
        rec("a", "first_event"),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_diving"))
        .args(["logs", "--follow"])
        .env("DIVING_HOME", &home.0)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let child = std::sync::Arc::new(std::sync::Mutex::new(child));
    // If diving never prints what is expected, end it rather than hang.
    let watchdog = child.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(20));
        let _ = watchdog.lock().unwrap().kill();
    });
    let mut lines = BufReader::new(stdout).lines();
    assert!(lines.next().unwrap().unwrap().contains("first_event"));
    fs::write(
        logs.join("session-20300102-000000-bbbbbb.jsonl"),
        rec("b", "second_event"),
    )
    .unwrap();
    let mut got = Vec::new();
    for l in lines.by_ref().take(2) {
        got.push(l.unwrap());
    }
    {
        let mut c = child.lock().unwrap();
        let _ = c.kill();
        let _ = c.wait();
    }
    assert_eq!(
        got.first().map(String::as_str),
        Some("--- session 20300102-000000-bbbbbb ---"),
        "{got:?}"
    );
    assert!(got[1].contains("second_event"), "{got:?}");
}

#[test]
fn recorded_screenshots_are_saved_listed_and_linked() {
    let home = Home::new("cli-shots");
    let cfg = home.0.join("shots.toml");
    fs::write(&cfg, "[privacy]\nrecord_screenshots = true\n").unwrap();
    let cfg = cfg.to_str().unwrap();
    let o = diving(
        &home.0,
        &["call", "--fake", "--config", cfg, "key", "keys=ctrl+s"],
    );
    assert!(o.status.success(), "{o:?}");
    let logs = home.0.join("logs");
    let folder = fs::read_dir(&logs)
        .unwrap()
        .flatten()
        .find(|e| e.path().is_dir())
        .expect("a screenshot folder")
        .file_name()
        .to_string_lossy()
        .into_owned();
    let png = logs.join(&folder).join("000001.png");
    assert!(fs::read(&png).unwrap().starts_with(b"\x89PNG"));

    let o = diving(&home.0, &["logs", "last"]);
    assert!(
        out(&o).contains(&format!("(screenshot {folder}/000001.png)")),
        "{}",
        out(&o)
    );
    let page = home.0.join("r.html");
    let o = diving(&home.0, &["report", "-o", page.to_str().unwrap()]);
    assert!(o.status.success(), "{o:?}");
    let html = fs::read_to_string(&page).unwrap();
    assert!(html.contains("Screenshot after this action"), "{html}");
    assert!(html.contains(&format!("{folder}/000001.png\">")), "{html}");
    assert!(html.contains("href=\"file:///"), "{html}");
}
