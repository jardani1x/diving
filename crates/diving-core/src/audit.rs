//! The audit log: one JSON object per line, one file per agent session, in
//! `%LOCALAPPDATA%\Diving\logs`. Every tool call is recorded with its
//! arguments (secrets redacted), the policy decision, the outcome and its
//! duration, so what an agent did can be reviewed afterwards; so is every
//! stop and resume ([`stop_recorder`]).

use crate::safety::SafetyListener;
use serde::Serialize;
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// UTC timestamp in RFC 3339 with milliseconds: 2026-12-16T12:34:56.789Z.
pub fn rfc3339(t: SystemTime) -> String {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (y, m, day) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60,
        d.subsec_millis()
    )
}

/// Compact form for file names: 20261216-123456.
pub fn compact_timestamp(t: SystemTime) -> String {
    let s = rfc3339(t);
    format!(
        "{}{}{}-{}{}{}",
        &s[0..4],
        &s[5..7],
        &s[8..10],
        &s[11..13],
        &s[14..16],
        &s[17..19]
    )
}

/// Days since 1970-01-01 to (year, month, day) in the proleptic Gregorian
/// calendar (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// A random hex string from the OS generator.
pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    if getrandom::fill(&mut buf).is_err() {
        // Fall back to time-derived bits; ids only need to be unlikely to collide.
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        for (i, b) in buf.iter_mut().enumerate() {
            *b = (n >> ((i % 16) * 8)) as u8 ^ (std::process::id() as u8);
        }
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// A session id that sorts by start time: 20261216-123456-1a2b3c.
pub fn new_session_id() -> String {
    format!("{}-{}", compact_timestamp(SystemTime::now()), random_hex(3))
}

#[derive(Clone, Debug, Serialize)]
pub struct Record {
    pub ts: String,
    pub seq: u64,
    pub session: String,
    pub client: String,
    /// Which agent connection made the call: 1 for the first agent to
    /// connect to this Diving process, 2 for the next, and so on.
    pub connection: u64,
    pub tool: String,
    pub args: Value,
    /// allow, confirmed, declined, denied, dry_run, or none for observations.
    pub decision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasons: Option<Vec<String>>,
    /// ok or an error code.
    pub outcome: String,
    pub summary: String,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screenshot: Option<String>,
}

pub struct AuditLog {
    dir: PathBuf,
    path: PathBuf,
    session: String,
    client: Mutex<String>,
    file: Mutex<Option<File>>,
    seq: AtomicU64,
}

impl AuditLog {
    /// Create the session's log file (and the directory).
    pub fn open(dir: &Path, session: &str, header: Value) -> io::Result<AuditLog> {
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("session-{session}.jsonl"));
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        let mut head = serde_json::json!({"ts": rfc3339(SystemTime::now()), "type": "session", "session": session});
        if let (Some(h), Value::Object(extra)) = (head.as_object_mut(), header) {
            h.extend(extra);
        }
        writeln!(file, "{head}")?;
        Ok(AuditLog {
            dir: dir.to_path_buf(),
            path,
            session: session.to_string(),
            client: Mutex::new(String::new()),
            file: Mutex::new(Some(file)),
            seq: AtomicU64::new(0),
        })
    }

    /// A log that writes nothing (tests, or when the log directory fails).
    pub fn disabled(session: &str) -> AuditLog {
        AuditLog {
            dir: PathBuf::new(),
            path: PathBuf::new(),
            session: session.to_string(),
            client: Mutex::new(String::new()),
            file: Mutex::new(None),
            seq: AtomicU64::new(0),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    /// Save the image recorded after action `seq` in the session's folder
    /// next to the log, and return its path relative to the log directory
    /// (always with `/`). Fails when the log is disabled.
    pub fn save_image(&self, seq: u64, ext: &str, data: &[u8]) -> io::Result<String> {
        if !self.is_enabled() {
            return Err(io::Error::other("the audit log is off"));
        }
        let folder = format!("session-{}", self.session);
        let name = format!("{seq:06}.{ext}");
        let dir = self.dir.join(&folder);
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(&name), data)?;
        Ok(format!("{folder}/{name}"))
    }

    pub fn is_enabled(&self) -> bool {
        self.file.lock().map(|f| f.is_some()).unwrap_or(false)
    }

    pub fn set_client(&self, client: &str) {
        if let Ok(mut c) = self.client.lock() {
            *c = client.to_string();
        }
    }

    pub fn client(&self) -> String {
        self.client.lock().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Append one record. Failures to write are reported once on stderr
    /// and then the log stops (never the action).
    pub fn write(&self, rec: &Record) {
        let Ok(mut guard) = self.file.lock() else {
            return;
        };
        let Some(f) = guard.as_mut() else { return };
        let line = match serde_json::to_string(rec) {
            Ok(l) => l,
            Err(_) => return,
        };
        if writeln!(f, "{line}").is_err() {
            eprintln!(
                "diving: cannot write the audit log {}; logging stops",
                self.path.display()
            );
            *guard = None;
        }
    }

    /// Append a free-form event (stop, resume, lease changes).
    pub fn event(&self, kind: &str, detail: Value) {
        self.event_at(SystemTime::now(), kind, detail)
    }

    /// Append a free-form event that happened at `ts`.
    pub fn event_at(&self, ts: SystemTime, kind: &str, detail: Value) {
        let Ok(mut guard) = self.file.lock() else {
            return;
        };
        let Some(f) = guard.as_mut() else { return };
        let mut v = serde_json::json!({"ts": rfc3339(ts), "type": kind, "session": self.session});
        if let (Some(o), Value::Object(extra)) = (v.as_object_mut(), detail) {
            o.extend(extra);
        }
        let _ = writeln!(f, "{v}");
    }
}

/// Records stops and resumes in an audit log: see [`stop_recorder`].
pub struct StopRecorder {
    /// For [`crate::safety::SafetyState::set_observer`].
    pub observer: SafetyListener,
    /// Writes the records. It ends, after writing all it was sent, once
    /// every copy of `observer` is dropped (clear the observer, then join).
    pub writer: JoinHandle<()>,
}

/// Record each stop (`{"type": "stop", "reason": ...}`) and resume
/// (`{"type": "resume"}`) in `log`, in order and with the time of the
/// change. A thread of its own writes them: a stop can come from a keyboard
/// hook, which must not wait for a disk. `None` if the log is off or the
/// thread could not start.
pub fn stop_recorder(log: Arc<AuditLog>) -> Option<StopRecorder> {
    if !log.is_enabled() {
        return None;
    }
    let (tx, rx) = mpsc::channel::<(SystemTime, Option<String>)>();
    let writer = std::thread::Builder::new()
        .name("diving-audit".into())
        .spawn(move || {
            for (ts, reason) in rx {
                match reason {
                    Some(r) => log.event_at(ts, "stop", serde_json::json!({"reason": r})),
                    None => log.event_at(ts, "resume", serde_json::json!({})),
                }
            }
        })
        .ok()?;
    Some(StopRecorder {
        observer: Arc::new(move |reason: Option<&str>| {
            let _ = tx.send((SystemTime::now(), reason.map(str::to_string)));
        }),
        writer,
    })
}

/// Delete session logs (and their screenshot folders) older than `days`.
/// Returns how many sessions were removed.
pub fn prune(dir: &Path, days: u32, now: SystemTime) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let max_age = Duration::from_secs(days as u64 * 86_400);
    let mut removed = 0;
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !name.starts_with("session-") {
            continue;
        }
        let Ok(meta) = e.metadata() else { continue };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if now.duration_since(modified).unwrap_or_default() <= max_age {
            continue;
        }
        let ok = if meta.is_dir() {
            fs::remove_dir_all(e.path())
        } else {
            fs::remove_file(e.path())
        };
        if ok.is_ok() && name.ends_with(".jsonl") {
            removed += 1;
        }
    }
    removed
}

/// Replace the text-bearing fields of logged arguments.
pub fn redact_args(mut args: Value, fields: &[&str]) -> Value {
    if let Value::Object(map) = &mut args {
        for f in fields {
            if let Some(v) = map.get_mut(*f)
                && let Value::String(s) = v
            {
                *v = Value::String(format!("[redacted, {} characters]", s.chars().count()));
            }
        }
        // Steps of a batch.
        if let Some(Value::Array(steps)) = map.get_mut("steps") {
            for s in steps.iter_mut() {
                *s = redact_args(s.take(), fields);
            }
        }
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps() {
        assert_eq!(rfc3339(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        // 2026-12-16T12:34:56.789Z
        let t = UNIX_EPOCH + Duration::from_millis(1_797_424_496_789);
        assert_eq!(rfc3339(t), "2026-12-16T12:34:56.789Z");
        assert_eq!(compact_timestamp(t), "20261216-123456");
        // Leap day and year boundaries.
        assert_eq!(
            rfc3339(UNIX_EPOCH + Duration::from_secs(951_782_400)),
            "2000-02-29T00:00:00.000Z"
        );
        assert_eq!(
            rfc3339(UNIX_EPOCH + Duration::from_secs(1_767_225_599)),
            "2025-12-31T23:59:59.000Z"
        );
    }

    #[test]
    fn civil_dates_match_a_day_by_day_count() {
        // Walk forward one day at a time from 1970 and compare.
        let (mut y, mut m, mut d) = (1970i64, 1u32, 1u32);
        let leap = |y: i64| (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
        for days in 0..(366 * 80) {
            assert_eq!(civil_from_days(days), (y, m, d), "day {days}");
            let len = match m {
                1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
                4 | 6 | 9 | 11 => 30,
                _ if leap(y) => 29,
                _ => 28,
            };
            d += 1;
            if d > len {
                d = 1;
                m += 1;
                if m > 12 {
                    m = 1;
                    y += 1;
                }
            }
        }
    }

    #[test]
    fn ids_are_unique_and_sortable() {
        let a = new_session_id();
        let b = new_session_id();
        assert_ne!(a, b);
        assert_eq!(a.len(), "20261216-123456-1a2b3c".len());
        assert_eq!(random_hex(16).len(), 32);
    }

    #[test]
    fn log_writes_jsonl() {
        let dir = std::env::temp_dir().join(format!("diving-audit-test-{}", random_hex(4)));
        let log = AuditLog::open(&dir, "s1", serde_json::json!({"client": "test"})).unwrap();
        log.set_client("tester");
        let rec = Record {
            ts: rfc3339(SystemTime::now()),
            seq: log.next_seq(),
            session: "s1".into(),
            client: log.client(),
            connection: 1,
            tool: "click".into(),
            args: serde_json::json!({"ref": "e3"}),
            decision: "allow".into(),
            reasons: None,
            outcome: "ok".into(),
            summary: "clicked".into(),
            duration_ms: 12,
            target: None,
            screenshot: None,
        };
        log.write(&rec);
        log.event("stop", serde_json::json!({"reason": "Esc"}));
        let text = fs::read_to_string(log.path()).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["type"], "session");
        assert_eq!(lines[0]["client"], "test");
        assert_eq!(lines[1]["tool"], "click");
        assert_eq!(lines[1]["seq"], 1);
        assert_eq!(lines[2]["type"], "stop");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_recorder_for_a_log_that_is_off() {
        assert!(stop_recorder(Arc::new(AuditLog::disabled("off"))).is_none());
    }

    #[test]
    fn redaction() {
        let args = serde_json::json!({"text": "secret", "ref": "e1", "steps": [{"tool": "type", "text": "abc"}]});
        let r = redact_args(args, &["text"]);
        assert_eq!(r["text"], "[redacted, 6 characters]");
        assert_eq!(r["ref"], "e1");
        assert_eq!(r["steps"][0]["text"], "[redacted, 3 characters]");
    }

    #[test]
    fn prune_removes_only_old_sessions() {
        let dir = std::env::temp_dir().join(format!("diving-prune-test-{}", random_hex(4)));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("session-old.jsonl"), "{}").unwrap();
        fs::write(dir.join("other.txt"), "keep").unwrap();
        let future = SystemTime::now() + Duration::from_secs(30 * 86_400);
        assert_eq!(prune(&dir, 14, SystemTime::now()), 0);
        assert_eq!(prune(&dir, 14, future), 1);
        assert!(dir.join("other.txt").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
