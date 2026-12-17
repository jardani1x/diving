//! The terminal commands that need no desktop: `diving tools`, `diving call
//! --fake` and `diving config path|check`. They run on Linux and Windows.

mod common;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use common::Home;
use serde_json::Value;

fn diving(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_diving"))
        .args(args)
        .env("DIVING_HOME", home)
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
