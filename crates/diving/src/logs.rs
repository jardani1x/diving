//! Reading the audit logs back: `diving logs` (list, show, follow) and
//! `diving report` (one session as a self-contained HTML page).
//!
//! Everything in a log came from agents or from the screen (window titles,
//! typed text, model answers): it is shown with control characters removed
//! in a terminal, and escaped in HTML, where the page also forbids scripts
//! and any outside content.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use diving_core::text::{one_line_cut, printable};
use serde_json::Value;

/// One session's log file.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionFile {
    pub id: String,
    pub path: PathBuf,
    pub size: u64,
}

/// The session logs in `dir`, newest first (ids begin with their start time).
pub fn sessions(dir: &Path) -> Vec<SessionFile> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<SessionFile> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let id = name
                .strip_prefix("session-")?
                .strip_suffix(".jsonl")?
                .to_string();
            let meta = e.metadata().ok().filter(|m| m.is_file())?;
            Some(SessionFile {
                id,
                path: e.path(),
                size: meta.len(),
            })
        })
        .collect();
    out.sort_by(|a, b| b.id.cmp(&a.id));
    out
}

/// The session `query` names: `last` (or nothing) for the newest, else its
/// id or a part of it that only one id contains.
pub fn find(dir: &Path, query: Option<&str>) -> Result<SessionFile, String> {
    let all = sessions(dir);
    let none = || format!("there are no session logs in {} yet", dir.display());
    match query.map(str::trim) {
        None | Some("") | Some("last") => all.into_iter().next().ok_or_else(none),
        Some(q) => {
            if let Some(s) = all.iter().find(|s| s.id == q) {
                return Ok(s.clone());
            }
            let mut hits: Vec<SessionFile> = all.into_iter().filter(|s| s.id.contains(q)).collect();
            match hits.len() {
                0 => Err(format!(
                    "no session log matches '{}' (`diving logs` lists them)",
                    one_line_cut(q, 60)
                )),
                1 => Ok(hits.remove(0)),
                n => Err(format!(
                    "'{}' matches {n} sessions, such as {}: give more of the id",
                    one_line_cut(q, 60),
                    hits.iter()
                        .take(3)
                        .map(|s| s.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
            }
        }
    }
}

/// A session's records; lines that are not JSON objects are counted, not
/// shown (a log cut off mid-line by a crash ends with one).
#[derive(Clone, Debug, Default)]
pub struct Log {
    pub records: Vec<Value>,
    pub bad_lines: usize,
}

impl Log {
    pub fn parse(text: &str) -> Log {
        let mut log = Log::default();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            match serde_json::from_str::<Value>(line) {
                Ok(v @ Value::Object(_)) => log.records.push(v),
                _ => log.bad_lines += 1,
            }
        }
        log
    }

    pub fn read(path: &Path) -> io::Result<Log> {
        let mut text = String::new();
        File::open(path)?.read_to_string(&mut text)?;
        Ok(Log::parse(&text))
    }

    /// The `session` record that starts the file.
    fn header(&self) -> Option<&Value> {
        self.records.iter().find(|r| r["type"] == "session")
    }

    pub fn overview(&self) -> Overview {
        let mut o = Overview::default();
        if let Some(h) = self.header() {
            o.started = s(h, "ts");
            o.transport = s(h, "transport");
        }
        for r in &self.records {
            if r.get("tool").is_some() {
                o.calls += 1;
                if r["outcome"].as_str().is_some_and(|x| x != "ok") {
                    o.failed += 1;
                }
                let client = s(r, "client");
                if !client.is_empty() {
                    o.agents.insert(one_line_cut(&client, 60));
                }
            } else if r["type"] == "stop" {
                o.stops += 1;
            }
        }
        o
    }
}

/// What a session was, in a few numbers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overview {
    pub started: String,
    pub transport: String,
    pub agents: BTreeSet<String>,
    pub calls: usize,
    pub failed: usize,
    pub stops: usize,
}

/// A record's string field ("" when it is missing or not a string).
fn s(r: &Value, key: &str) -> String {
    r.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// "2026-12-16T12:34:56.789Z" as "2026-12-16 12:34".
pub fn short_date(ts: &str) -> String {
    match (ts.get(..10), ts.get(11..16)) {
        (Some(d), Some(t)) => format!("{d} {t}"),
        _ => one_line_cut(ts, 20),
    }
}

/// "2026-12-16T12:34:56.789Z" as "12:34:56".
fn clock(ts: &str) -> String {
    ts.get(11..19)
        .map_or_else(|| one_line_cut(ts, 20), str::to_string)
}

/// The listing of `diving logs`.
pub fn listing(files: &[SessionFile], limit: usize) -> String {
    let mut out = format!(
        "{:<22}  {:<16}  {:<6}  {:>5}  {:>6}  {:>5}  AGENTS\n",
        "SESSION", "STARTED (UTC)", "VIA", "CALLS", "FAILED", "STOPS"
    );
    for f in files.iter().take(limit) {
        let o = Log::read(&f.path).map(|l| l.overview()).unwrap_or_default();
        let agents = o.agents.into_iter().collect::<Vec<_>>().join(", ");
        out.push_str(&format!(
            "{:<22}  {:<16}  {:<6}  {:>5}  {:>6}  {:>5}  {}\n",
            one_line_cut(&f.id, 22),
            short_date(&o.started),
            one_line_cut(&o.transport, 6),
            o.calls,
            o.failed,
            o.stops,
            one_line_cut(&agents, 80)
        ));
    }
    if files.len() > limit {
        out.push_str(&format!(
            "... and {} older (--limit shows more)\n",
            files.len() - limit
        ));
    }
    out
}

/// One record as a terminal line (on one line, control characters removed).
pub fn line(r: &Value) -> String {
    let t = clock(&s(r, "ts"));
    if r.get("tool").is_some() {
        let args = match r.get("args") {
            Some(Value::Object(m)) if m.is_empty() => String::new(),
            Some(a) => format!(" {}", one_line_cut(&a.to_string(), 120)),
            None => String::new(),
        };
        let decision = s(r, "decision");
        let outcome = s(r, "outcome");
        let verdict = match decision.as_str() {
            "" | "allow" | "none" => outcome,
            d => format!("{d}, {outcome}"),
        };
        let shot = screenshot_of(r)
            .map(|p| format!("  (screenshot {p})"))
            .unwrap_or_default();
        return format!(
            "{t}  {}  {}{args}  [{}]  {}{shot}",
            one_line_cut(&s(r, "client"), 40),
            one_line_cut(&s(r, "tool"), 30),
            one_line_cut(&verdict, 40),
            one_line_cut(&s(r, "summary"), 160)
        );
    }
    format!("{t}  {}", one_line_cut(&event_text(r), 240))
}

/// What an event record (not a tool call) says.
fn event_text(r: &Value) -> String {
    let kind = s(r, "type");
    match kind.as_str() {
        "session" => format!(
            "session started: Diving {}, {} on {}, profile {}{}",
            s(r, "version"),
            s(r, "transport"),
            s(r, "platform"),
            s(r, "profile"),
            if r["dry_run"] == true {
                " (dry run)"
            } else {
                ""
            }
        ),
        "stop" => format!("STOP: {}", s(r, "reason")),
        "resume" => "resumed".into(),
        "agent_start" => format!(
            "diving run started: {} at {}, up to {} turns. Task: {}",
            s(r, "model"),
            s(r, "host"),
            r["max_steps"],
            s(r, "task")
        ),
        "agent_turn" => format!(
            "turn {}: {}{}",
            r["step"],
            s(r, "stop"),
            match r["calls"].as_array() {
                Some(c) if !c.is_empty() => format!(
                    ", calls {}",
                    c.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                _ => String::new(),
            }
        ),
        "agent_end" => {
            let detail = s(r, "detail");
            format!(
                "diving run ended: {}{} after {} turns and {} tool calls",
                s(r, "end"),
                if detail.is_empty() {
                    String::new()
                } else {
                    format!(" ({detail})")
                },
                r["steps"],
                r["calls"]
            )
        }
        other => {
            let mut rest = r.clone();
            if let Some(m) = rest.as_object_mut() {
                for k in ["ts", "type", "session"] {
                    m.remove(k);
                }
            }
            format!("{other} {rest}")
        }
    }
}

/// Follow a growing log: give every complete line from `start` on to
/// `each`, then wait for more while `keep_going` says so.
pub fn follow(
    path: &Path,
    start: u64,
    each: &mut dyn FnMut(&Value),
    keep_going: &dyn Fn() -> bool,
) -> io::Result<()> {
    let mut file = BufReader::new(File::open(path)?);
    file.seek(SeekFrom::Start(start))?;
    let mut partial = String::new();
    loop {
        let mut chunk = String::new();
        let n = file.read_line(&mut chunk)?;
        if n == 0 {
            if !keep_going() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(250));
            continue;
        }
        partial.push_str(&chunk);
        if !partial.ends_with('\n') {
            // A line still being written: wait for its end.
            continue;
        }
        let complete = std::mem::take(&mut partial);
        if let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(complete.trim()) {
            each(&v);
        }
    }
}

/// Where following should start to show the last `n` lines first.
pub fn offset_of_last_lines(path: &Path, n: usize) -> io::Result<u64> {
    let mut text = Vec::new();
    File::open(path)?.read_to_end(&mut text)?;
    let mut starts: Vec<usize> = vec![0];
    for (i, b) in text.iter().enumerate() {
        if *b == b'\n' && i + 1 < text.len() {
            starts.push(i + 1);
        }
    }
    let keep = starts.len().saturating_sub(n);
    Ok(starts[keep] as u64)
}

/// `s` safe as HTML text and in attribute values.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in printable(s).chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

const STYLE: &str = "\
body{font:14px/1.45 system-ui,'Segoe UI',sans-serif;margin:2em;color:#1b1b1b;background:#fff}
h1{font-size:1.4em;margin:0 0 .3em}
.meta{color:#555;margin-bottom:1.2em}
table{border-collapse:collapse;width:100%}
th,td{text-align:left;vertical-align:top;padding:.35em .6em;border-bottom:1px solid #e4e4e4}
th{background:#f4f4f4;position:sticky;top:0}
td.t{white-space:nowrap;color:#666;font-variant-numeric:tabular-nums}
code{font:12px/1.4 Consolas,monospace;white-space:pre-wrap;word-break:break-word;color:#444}
tr.bad td{background:#fff3f2}
tr.stop td{background:#fff0d9;font-weight:600}
tr.event td{color:#555}
.v{font-weight:600}
@media (prefers-color-scheme:dark){body{background:#1d1d1d;color:#e8e8e8}th{background:#2a2a2a}
th,td{border-color:#333}.meta,td.t,tr.event td{color:#aaa}code{color:#ccc}
tr.bad td{background:#3a2422}tr.stop td{background:#3d3019}}";

/// The `file:` URL of a folder, ending in `/`, for links in a report.
pub fn folder_url(dir: &Path) -> String {
    let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    let text = dir.to_string_lossy().replace('\\', "/");
    let mut url = String::from("file://");
    if !text.starts_with('/') {
        url.push('/');
    }
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                url.push(b as char)
            }
            _ => url.push_str(&format!("%{b:02X}")),
        }
    }
    if !url.ends_with('/') {
        url.push('/');
    }
    url
}

/// A recorded screenshot's path, if it has the form Diving writes
/// (`session-<id>/<seq>.png`): anything else in a log is not linked.
fn screenshot_of(r: &Value) -> Option<&str> {
    let p = r.get("screenshot")?.as_str()?;
    let (folder, file) = p.split_once('/')?;
    let (seq, ext) = file.split_once('.')?;
    let id = folder.strip_prefix("session-")?;
    let ok = !id.is_empty()
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !seq.is_empty()
        && seq.bytes().all(|b| b.is_ascii_digit())
        && matches!(ext, "png" | "jpg");
    ok.then_some(p)
}

/// One session as a self-contained HTML page: no scripts, nothing loaded
/// from anywhere (the Content-Security-Policy forbids both). `shots` is the
/// `file:` URL of the log folder (see [`folder_url`]): recorded screenshots
/// are links to files there, never embedded.
pub fn html(id: &str, log: &Log, shots: &str) -> String {
    let o = log.overview();
    let header = log.header();
    let field = |k: &str| header.map(|h| s(h, k)).unwrap_or_default();
    let mut rows = String::new();
    for r in &log.records {
        let t = escape(&clock(&s(r, "ts")));
        if r.get("tool").is_some() {
            let outcome = s(r, "outcome");
            let decision = s(r, "decision");
            let bad = outcome != "ok" || matches!(decision.as_str(), "declined" | "denied");
            let args = match r.get("args") {
                Some(Value::Object(m)) if m.is_empty() => String::new(),
                Some(a) => format!(
                    "<br><code>{}</code>",
                    escape(&serde_json::to_string_pretty(a).unwrap_or_default())
                ),
                None => String::new(),
            };
            let reasons = r["reasons"]
                .as_array()
                .map(|rs| {
                    rs.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("; ")
                })
                .filter(|x| !x.is_empty())
                .map(|x| format!("<br>Why: {}", escape(&x)))
                .unwrap_or_default();
            let shot = screenshot_of(r)
                .map(|p| {
                    format!(
                        "<br><a href=\"{}\">Screenshot after this action</a>",
                        escape(&format!("{shots}{p}"))
                    )
                })
                .unwrap_or_default();
            rows.push_str(&format!(
                "<tr{}><td class=t>{t}</td><td>{}</td><td class=v>{}</td><td>{}</td><td>{}</td><td>{}{reasons}{shot}{args}</td></tr>\n",
                if bad { " class=bad" } else { "" },
                escape(&s(r, "client")),
                escape(&s(r, "tool")),
                escape(&decision),
                escape(&outcome),
                escape(&s(r, "summary")),
            ));
        } else {
            let class = if r["type"] == "stop" { "stop" } else { "event" };
            rows.push_str(&format!(
                "<tr class={class}><td class=t>{t}</td><td colspan=5>{}</td></tr>\n",
                escape(&event_text(r))
            ));
        }
    }
    let agents = o.agents.iter().cloned().collect::<Vec<_>>().join(", ");
    let damaged = if log.bad_lines > 0 {
        format!(
            "<br>{} line(s) of the log could not be read and are left out.",
            log.bad_lines
        )
    } else {
        String::new()
    };
    format!(
        "<!DOCTYPE html>
<html lang=en>
<head>
<meta charset=utf-8>
<meta http-equiv=Content-Security-Policy content=\"default-src 'none'; style-src 'unsafe-inline'\">
<meta name=viewport content=\"width=device-width,initial-scale=1\">
<title>Diving session {id}</title>
<style>{STYLE}</style>
</head>
<body>
<h1>Diving session {id}</h1>
<div class=meta>Started {started} UTC · Diving {version} · {transport} on {platform} · profile {profile}{dry}<br>
Agents: {agents} · {calls} tool calls, {failed} failed or refused · {stops} stops{damaged}</div>
<table>
<thead><tr><th>Time (UTC)</th><th>Agent</th><th>Tool or event</th><th>Decision</th><th>Outcome</th><th>Details</th></tr></thead>
<tbody>
{rows}</tbody>
</table>
</body>
</html>
",
        id = escape(id),
        started = escape(&short_date(&o.started)),
        version = escape(&field("version")),
        transport = escape(&o.transport),
        platform = escape(&field("platform")),
        profile = escape(&field("profile")),
        dry = if header.is_some_and(|h| h["dry_run"] == true) {
            " (dry run)"
        } else {
            ""
        },
        agents = if agents.is_empty() {
            "none".to_string()
        } else {
            escape(&agents)
        },
        calls = o.calls,
        failed = o.failed,
        stops = o.stops,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const LOG: &str = r#"{"ts":"2026-12-16T12:00:00.000Z","type":"session","session":"20261216-120000-aaaaaa","version":"0.1.0","transport":"stdio","platform":"windows","profile":"standard","dry_run":false}
{"ts":"2026-12-16T12:00:01.500Z","seq":1,"session":"20261216-120000-aaaaaa","client":"Claude <b>","connection":1,"tool":"window","args":{"window":"<script>alert(1)</script>"},"decision":"allow","outcome":"ok","summary":"Focused \"<script>alert(1)</script> - Notepad\"","duration_ms":4,"screenshot":"session-20261216-120000-aaaaaa/000001.png"}
{"ts":"2026-12-16T12:00:02.000Z","seq":2,"session":"20261216-120000-aaaaaa","client":"Claude <b>","connection":1,"tool":"click","args":{"ref":"e3"},"decision":"declined","reasons":["sends a message"],"outcome":"declined","summary":"The user declined","duration_ms":900,"screenshot":"javascript:alert(1)//x/1.png"}
{"ts":"2026-12-16T12:00:03.000Z","type":"stop","session":"20261216-120000-aaaaaa","reason":"Esc pressed twice\u001b[2J"}
{"ts":"2026-12-16T12:00:04.000Z","seq":3,"sess"#;

    #[test]
    fn folder_urls_are_percent_encoded() {
        #[cfg(windows)]
        let (plain, odd, root) = (r"C:\a b\logs", "C:\\x\\\u{e9}&#", "file:///C:/");
        #[cfg(not(windows))]
        let (plain, odd, root) = ("/a b/logs", "/x/\u{e9}&#", "file:///");
        assert_eq!(folder_url(Path::new(plain)), format!("{root}a%20b/logs/"));
        assert_eq!(folder_url(Path::new(odd)), format!("{root}x/%C3%A9%26%23/"));
    }

    #[test]
    fn only_paths_diving_writes_count_as_screenshots() {
        let shot = |p: &str| screenshot_of(&json!({ "screenshot": p })).is_some();
        assert!(shot("session-20261216-120000-aaaaaa/000012.png"));
        assert!(shot("session-x/1.jpg"));
        for bad in [
            "../secret/000001.png",
            "session-x/../../a.png",
            "session-x/000001.exe",
            "session-/1.png",
            "session-x/a/1.png",
            "C:/session-x/1.png",
            "session-x/.png",
        ] {
            assert!(!shot(bad), "{bad}");
        }
    }

    #[test]
    fn titles_from_the_screen_come_out_escaped() {
        let log = Log::parse(LOG);
        assert_eq!((log.records.len(), log.bad_lines), (4, 1));
        let page = html("20261216-120000-aaaaaa", &log, "file:///logs/");
        assert!(!page.contains("<script>"), "{page}");
        assert!(!page.contains("<b>"));
        assert!(page.contains("&lt;script&gt;alert(1)&lt;/script&gt; - Notepad"));
        assert!(page.contains("Claude &lt;b&gt;"));
        assert!(!page.contains('\u{1b}'));
        assert!(page.contains("default-src 'none'"));
        assert!(
            page.contains("<tr class=bad>"),
            "the declined click stands out"
        );
        assert!(page.contains("Why: sends a message"));
        // A recorded screenshot is a link; a path Diving never writes is not.
        assert_eq!(page.matches("<a href").count(), 1, "{page}");
        assert!(
            page.contains("<a href=\"file:///logs/session-20261216-120000-aaaaaa/000001.png\">")
        );
        assert!(!page.contains("javascript"));
        assert!(page.contains("1 line(s) of the log could not be read"));
        assert!(
            page.contains("2 tool calls, 1 failed or refused · 1 stops"),
            "{page}"
        );
        // Every `<` in the page is one of the page's own tags.
        for (i, _) in page.match_indices('<') {
            let tag: String = page[i + 1..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '/' || *c == '!')
                .collect();
            assert!(
                [
                    "!DOCTYPE", "html", "/html", "head", "/head", "meta", "title", "/title",
                    "style", "/style", "body", "/body", "h1", "/h1", "div", "/div", "br", "table",
                    "/table", "thead", "/thead", "tbody", "/tbody", "tr", "/tr", "th", "/th", "td",
                    "/td", "code", "/code", "a", "/a"
                ]
                .contains(&tag.as_str()),
                "unexpected tag <{tag}"
            );
        }
    }

    #[test]
    fn overview_and_lines() {
        let log = Log::parse(LOG);
        let o = log.overview();
        assert_eq!((o.calls, o.failed, o.stops), (2, 1, 1));
        assert_eq!(o.transport, "stdio");
        assert_eq!(short_date(&o.started), "2026-12-16 12:00");
        let lines: Vec<String> = log.records.iter().map(line).collect();
        assert_eq!(
            lines[0],
            "12:00:00  session started: Diving 0.1.0, stdio on windows, profile standard"
        );
        assert!(
            lines[1].starts_with("12:00:01  Claude <b>  window {\"window\":"),
            "{}",
            lines[1]
        );
        assert!(lines[2].contains("[declined, declined]"), "{}", lines[2]);
        assert_eq!(lines[3], "12:00:03  STOP: Esc pressed twice [2J");
        let run = line(
            &json!({"ts": "2026-12-16T12:01:00Z", "type": "agent_end", "end": "answered",
                               "detail": "", "steps": 2, "calls": 1}),
        );
        assert_eq!(
            run,
            "12:01:00  diving run ended: answered after 2 turns and 1 tool calls"
        );
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "diving-logs-{name}-{}-{}",
            std::process::id(),
            diving_core::audit::random_hex(3)
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn sessions_are_found_newest_first_by_id_or_part() {
        let d = temp_dir("find");
        for id in [
            "20261215-090000-abc123",
            "20261216-100000-def456",
            "20261216-110000-def789",
        ] {
            std::fs::write(d.join(format!("session-{id}.jsonl")), "{}\n").unwrap();
        }
        std::fs::write(d.join("notes.txt"), "x").unwrap();
        let all = sessions(&d);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].id, "20261216-110000-def789");
        assert_eq!(find(&d, None).unwrap().id, "20261216-110000-def789");
        assert_eq!(find(&d, Some("last")).unwrap().id, "20261216-110000-def789");
        assert_eq!(find(&d, Some("abc")).unwrap().id, "20261215-090000-abc123");
        assert!(
            find(&d, Some("def"))
                .unwrap_err()
                .contains("matches 2 sessions")
        );
        assert!(
            find(&d, Some("zzz"))
                .unwrap_err()
                .contains("no session log matches")
        );
        let listing = listing(&all, 2);
        assert!(listing.contains("and 1 older"), "{listing}");
        let _ = std::fs::remove_dir_all(&d);
        assert!(find(&d, None).unwrap_err().contains("no session logs"));
    }

    #[test]
    fn follow_shows_lines_as_they_are_completed() {
        let d = temp_dir("follow");
        let p = d.join("session-x.jsonl");
        std::fs::write(&p, "{\"type\":\"a\"}\n{\"type\":\"b\"}\n{\"type\":\"c\"}\n").unwrap();
        assert_eq!(offset_of_last_lines(&p, 2).unwrap(), 13);
        assert_eq!(offset_of_last_lines(&p, 10).unwrap(), 0);
        let writer = {
            let p = p.clone();
            std::thread::spawn(move || {
                use std::io::Write;
                let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
                std::thread::sleep(Duration::from_millis(300));
                f.write_all(b"{\"type\":\"d\"").unwrap();
                f.flush().unwrap();
                std::thread::sleep(Duration::from_millis(400));
                f.write_all(b"}\n").unwrap();
            })
        };
        let mut seen = Vec::new();
        let started = std::time::Instant::now();
        follow(
            &p,
            offset_of_last_lines(&p, 1).unwrap(),
            &mut |v| seen.push(s(v, "type")),
            &|| started.elapsed() < Duration::from_millis(1500),
        )
        .unwrap();
        writer.join().unwrap();
        assert_eq!(seen, ["c", "d"]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
