//! The commands for a terminal, the only code that prints to stdout:
//! `diving stop`, `resume` and `status` (the shared stop), `diving call` and
//! `tools` (the tools without MCP), `diving config`, `diving doctor` and
//! `diving setup` (agent apps' settings).
//!
//! `diving resume` does not resume by itself: it shows Diving's question,
//! and only the user's own click or key press on its Resume button resumes
//! (docs/HANDOFF.md, invariant 12). An agent that can run commands can make
//! the question appear, but cannot answer it.

#![allow(clippy::print_stdout)]

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use diving_core::config::{Config, Paths};
use diving_core::{CancelToken, Engine, ToolOutput};
use serde_json::{Map, Value};

use crate::clients::{self, ClientId, Kind, Op, Outcome};
use crate::doctor::{Check, Status};
use crate::setup::{self, ServeOpts};

/// The name `diving call` gives itself, in questions and in the log.
pub const CALLER: &str = "diving call";

/// `diving call`: one tool call, as an agent would make it. Prints the
/// tool's answer; exits with 0 if it worked, 1 if the tool refused or
/// failed, 2 if the call could not be made.
pub fn call(tool: &str, args: &[String], image: Option<&Path>, opts: &ServeOpts) -> ExitCode {
    let args = match call_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("diving: {e}");
            return ExitCode::from(2);
        }
    };
    let setup = match setup::build(opts, "cli") {
        Ok(s) => s,
        Err(e) => {
            eprintln!("diving: {e}");
            return ExitCode::from(2);
        }
    };
    setup.engine.set_client(CALLER);
    let out = run_cancellable(&setup.engine, tool, args);
    setup.engine.close();
    drop(setup);
    let out = match out {
        Ok(o) => o,
        Err(e) => {
            eprintln!("diving: {e}");
            return ExitCode::from(2);
        }
    };
    println!("{}", out.text);
    let mut code = if out.is_error { 1 } else { 0 };
    if let Some(file) = image {
        match &out.image {
            Some(img) => match std::fs::write(file, &img.data) {
                Ok(()) => {
                    let (kind, extensions) = image_kind(img.mime);
                    eprintln!(
                        "Saved the {}x{} {kind} image to {}",
                        img.width,
                        img.height,
                        file.display()
                    );
                    if let Some(ext) = file.extension().map(|e| e.to_string_lossy())
                        && !extensions.is_empty()
                        && !extensions.iter().any(|x| ext.eq_ignore_ascii_case(x))
                    {
                        eprintln!(
                            "Note: the image is {kind}, but the file name ends in .{ext} \
                             (ask for another with format=png or format=jpeg)."
                        );
                    }
                }
                Err(e) => {
                    eprintln!("diving: cannot save the image to {}: {e}", file.display());
                    code = 1;
                }
            },
            None if !out.is_error => {
                eprintln!("diving: the tool returned no image to save");
                code = 1;
            }
            None => {}
        }
    }
    ExitCode::from(code)
}

/// A short name for an image type, and the file extensions that suit it.
fn image_kind(mime: &str) -> (&str, &'static [&'static str]) {
    match mime {
        "image/png" => ("PNG", &["png"]),
        "image/jpeg" => ("JPEG", &["jpg", "jpeg"]),
        other => (other, &[]),
    }
}

/// The arguments of `diving call`: `name=text` and `name:=json` pairs, or
/// one JSON object, given inline, as `@FILE`, or as `-` (stdin).
fn call_args(given: &[String]) -> Result<Value, String> {
    const EXAMPLE: &str = "such as window=Notepad or '{\"window\": \"Notepad\"}'";
    let json = match given {
        [] => return Ok(Value::Object(Map::new())),
        [one] if one == "-" => {
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .map_err(|e| format!("cannot read the arguments from stdin: {e}"))?;
            Some(text)
        }
        [one] if one.starts_with('@') => Some(
            std::fs::read_to_string(&one[1..])
                .map_err(|e| format!("cannot read the arguments from {}: {e}", &one[1..]))?,
        ),
        [one] if one.trim_start().starts_with('{') => Some(one.clone()),
        _ => None,
    };
    if let Some(text) = json {
        return match serde_json::from_str::<Value>(&text) {
            Ok(v @ Value::Object(_)) => Ok(v),
            Ok(_) => Err(format!("the arguments must be a JSON object, {EXAMPLE}")),
            Err(e) => Err(format!("the arguments are not valid JSON ({e}), {EXAMPLE}")),
        };
    }
    let mut map = Map::new();
    for pair in given {
        let Some((name, value)) = pair.split_once('=') else {
            return Err(format!(
                "`{pair}` is not an argument: give name=text or name:=json, {EXAMPLE}"
            ));
        };
        let (name, value) = match name.strip_suffix(':') {
            Some(name) => (
                name,
                serde_json::from_str::<Value>(value)
                    .map_err(|e| format!("the value of {name} is not valid JSON ({e})"))?,
            ),
            None => (name, Value::String(value.to_string())),
        };
        if name.is_empty() {
            return Err(format!("`{pair}` has no argument name"));
        }
        if map.insert(name.to_string(), value).is_some() {
            return Err(format!("the argument {name} is given twice"));
        }
    }
    Ok(Value::Object(map))
}

/// Run the call; Ctrl+C cancels it, as an agent's client would, so input
/// stops and held keys are released instead of Diving ending mid-action.
fn run_cancellable(engine: &Arc<Engine>, tool: &str, args: Value) -> Result<ToolOutput, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start: {e}"))?;
    let cancel = CancelToken::new();
    let (engine, tool, token) = (engine.clone(), tool.to_string(), cancel.clone());
    runtime.block_on(async move {
        let call = tokio::task::spawn_blocking(move || engine.call_with(&tool, args, &token));
        tokio::pin!(call);
        let joined = tokio::select! {
            r = &mut call => r,
            signal = tokio::signal::ctrl_c() => {
                // Without a Ctrl+C handler, let the call finish.
                if signal.is_ok() {
                    cancel.cancel();
                }
                call.await
            }
        };
        joined.map_err(|e| format!("the call failed: {e}"))
    })
}

/// `diving run`: the answer on stdout, the closing lines on stderr.
pub fn run(args: &crate::agent::RunArgs) -> ExitCode {
    let f = crate::agent::run(args);
    if let Some(answer) = &f.answer {
        println!("{answer}");
    }
    eprintln!("{}", f.note);
    f.code
}

/// `diving config set-key`: 0 when the key is saved (or removed), 1 when
/// Credential Manager failed, 2 for wrong arguments or input.
pub fn config_set_key(
    overrides: &crate::agent::settings::Overrides,
    config: Option<&Path>,
    remove: bool,
) -> ExitCode {
    let (service, key_env) = match crate::agent::key_service(overrides, config) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("diving: {e}");
            return ExitCode::from(2);
        }
    };
    set_key_in(&service, key_env.as_deref(), remove)
}

#[cfg(windows)]
fn set_key_in(
    service: &crate::agent::settings::Service,
    key_env: Option<&str>,
    remove: bool,
) -> ExitCode {
    use diving_windows::secret;
    let (target, host) = (service.key_target(), service.host());
    if remove {
        return match secret::delete(&target) {
            Ok(true) => {
                println!("Removed the key saved for {host}.");
                ExitCode::SUCCESS
            }
            Ok(false) => {
                println!("No key is saved for {host}: nothing to remove.");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("diving: {e}");
                ExitCode::from(1)
            }
        };
    }
    eprint!("API key for {host} (not shown as you type or paste it): ");
    let line = match secret::read_hidden_line() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("diving: cannot read the key: {e}");
            return ExitCode::from(2);
        }
    };
    let key = match crate::agent::settings::check_key(&line, "the key you entered") {
        Ok(k) => k,
        Err(e) => {
            eprintln!("diving: {e}");
            return ExitCode::from(2);
        }
    };
    if let Err(e) = secret::write(&target, "api-key", &key) {
        eprintln!("diving: {e}");
        return ExitCode::from(1);
    }
    println!(
        "Saved the key for {host} in Windows Credential Manager, for this Windows user on this computer."
    );
    let usual = service.usual_variable();
    if let Some(var) = key_env {
        println!(
            "Note: api_key_env under [agent] is {var}, so `diving run` reads the key from {var} instead."
        );
    } else if service.is_default && std::env::var(usual).is_ok_and(|v| !v.trim().is_empty()) {
        println!("Note: {usual} is set, and `diving run` uses it instead of the saved key.");
    }
    ExitCode::SUCCESS
}

#[cfg(not(windows))]
fn set_key_in(
    service: &crate::agent::settings::Service,
    _key_env: Option<&str>,
    _remove: bool,
) -> ExitCode {
    eprintln!(
        "diving: saving a key works on Windows only: set {} (or name a variable with api_key_env under [agent])",
        service.usual_variable()
    );
    ExitCode::from(2)
}

/// `diving logs`: 0, or 1 when the log cannot be read or found.
pub fn logs(session: Option<&str>, follow: bool, open: bool, limit: usize) -> ExitCode {
    use crate::logs;
    let dir = Paths::current().logs_dir();
    if open {
        let _ = std::fs::create_dir_all(&dir);
        if open_folder(&dir) {
            println!("Opened {}.", dir.display());
            return ExitCode::SUCCESS;
        }
        println!("{}", dir.display());
        eprintln!("diving: cannot open the folder: open it in Explorer");
        return ExitCode::from(1);
    }
    if session.is_none() && !follow {
        let all = logs::sessions(&dir);
        if all.is_empty() {
            println!("No session logs in {} yet.", dir.display());
        } else {
            print!("{}", logs::listing(&all, limit.max(1)));
            println!("Logs: {}", dir.display());
        }
        return ExitCode::SUCCESS;
    }
    let file = match logs::find(&dir, session) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("diving: {e}");
            return ExitCode::from(1);
        }
    };
    if follow {
        // Without a session named, move on to each newer session as it
        // starts: every agent app launch begins one.
        let switch = session.is_none();
        eprintln!("Following {} (Ctrl+C ends it).", file.path.display());
        let mut current = file;
        let mut start = logs::offset_of_last_lines(&current.path, 10).unwrap_or(0);
        loop {
            let id = current.id.clone();
            let newer = || {
                logs::sessions(&dir)
                    .into_iter()
                    .next()
                    .filter(|s| switch && s.id > id)
            };
            let r = logs::follow(
                &current.path,
                start,
                &mut |v| println!("{}", logs::line(v)),
                &|| newer().is_none(),
            );
            if let Err(e) = r {
                eprintln!("diving: cannot read {}: {e}", current.path.display());
                return ExitCode::from(1);
            }
            match newer() {
                Some(next) => {
                    println!("--- session {} ---", next.id);
                    current = next;
                    start = 0;
                }
                None => return ExitCode::SUCCESS,
            }
        }
    }
    match logs::Log::read(&file.path) {
        Ok(log) => {
            for r in &log.records {
                println!("{}", logs::line(r));
            }
            if log.bad_lines > 0 {
                eprintln!("({} line(s) could not be read)", log.bad_lines);
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("diving: cannot read {}: {e}", file.path.display());
            ExitCode::from(1)
        }
    }
}

/// `diving report`: 0 when the page is written, 1 when not.
pub fn report(session: Option<&str>, output: Option<&Path>) -> ExitCode {
    use crate::logs;
    let dir = Paths::current().logs_dir();
    let written = logs::find(&dir, session).and_then(|f| {
        let log = logs::Log::read(&f.path)
            .map_err(|e| format!("cannot read {}: {e}", f.path.display()))?;
        let out = output.map_or_else(
            || PathBuf::from(format!("diving-report-{}.html", f.id)),
            Path::to_path_buf,
        );
        std::fs::write(&out, logs::html(&f.id, &log, &logs::folder_url(&dir)))
            .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
        Ok((out, log.overview().calls))
    });
    match written {
        Ok((out, calls)) => {
            println!("Wrote {} ({calls} tool calls).", out.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("diving: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(windows)]
fn open_folder(dir: &Path) -> bool {
    diving_windows::tray::open_folder(dir)
}

#[cfg(not(windows))]
fn open_folder(_dir: &Path) -> bool {
    false
}

/// `diving tools`: the tools agents get, as JSON in MCP's form, or one line
/// each.
pub fn tools(list: bool, markdown: bool) -> ExitCode {
    if markdown {
        print!("{}", crate::tooldoc::markdown());
        return ExitCode::SUCCESS;
    }
    if list {
        for d in diving_core::tools::definitions() {
            println!("{:<12} {}", d.name, d.title);
        }
        return ExitCode::SUCCESS;
    }
    match serde_json::to_string_pretty(&crate::mcp::tool_list()) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("diving: {e}");
            ExitCode::from(2)
        }
    }
}

/// `diving doctor`: every check, as text or JSON. Exits with 1 if one
/// failed.
pub fn doctor(as_json: bool, opts: &ServeOpts) -> ExitCode {
    let checks = crate::doctor::run(opts);
    let count = |s: Status| checks.iter().filter(|c| c.status == s).count();
    let (failed, warnings) = (count(Status::Fail), count(Status::Warn));
    if as_json {
        let report = serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "checks": checks.iter().map(Check::to_json).collect::<Vec<_>>(),
            "failed": failed,
            "warnings": warnings,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else {
        println!(
            "Diving {}: checking this computer",
            env!("CARGO_PKG_VERSION")
        );
        let width = checks.iter().map(|c| c.name.len()).max().unwrap_or(0);
        for c in &checks {
            let tag = match c.status {
                Status::Ok => "ok",
                Status::Note => "note",
                Status::Warn => "WARN",
                Status::Fail => "FAIL",
            };
            println!("  {tag:<4}  {:<width$}  {}", c.name, c.found);
            if let Some(fix) = &c.fix {
                println!("  {:<4}  {:<width$}  Fix: {fix}", "", "");
            }
        }
        println!();
        let s = |n: usize| if n == 1 { "" } else { "s" };
        println!(
            "{}",
            match (failed, warnings) {
                (0, 0) => "Everything Diving needs is in place.".to_string(),
                (0, w) => format!("Diving can work here; see the warning{} above.", s(w)),
                (f, _) => format!(
                    "{f} check{} failed: Diving cannot work as intended until {} fixed.",
                    s(f),
                    if f == 1 { "it is" } else { "they are" }
                ),
            }
        );
    }
    if failed > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// Wait for Enter (or the end of input).
pub fn pause() {
    println!();
    println!("Press Enter to close this window.");
    let _ = std::io::stdin().read_line(&mut String::new());
}

/// `diving config path`.
pub fn config_path() -> ExitCode {
    let file = Paths::current().config_file();
    println!("{}", file.display());
    if !file.exists() {
        eprintln!(
            "It does not exist yet: Diving writes it, with comments, when it first starts, \
             and `diving config edit` writes it now."
        );
    }
    ExitCode::SUCCESS
}

/// `diving config check [FILE]`: 0 if the settings are valid (or there are
/// none yet, so the defaults apply), 1 if not.
pub fn config_check(file: Option<&Path>) -> ExitCode {
    let own = file.is_none();
    let file = file.map_or_else(|| Paths::current().config_file(), Path::to_path_buf);
    if !file.exists() {
        if own {
            println!(
                "There is no settings file yet ({}): Diving's defaults apply.",
                file.display()
            );
            return ExitCode::SUCCESS;
        }
        eprintln!("diving: {} does not exist", file.display());
        return ExitCode::from(1);
    }
    match Config::load(&file) {
        Ok(c) => {
            println!("The settings in {} are valid.", file.display());
            let g = crate::accepted::view(&Paths::current(), &c);
            println!(
                "Profile: {}{}",
                g.config.policy.profile.as_str(),
                if g.config.policy.dry_run {
                    " (dry run: agents' actions are not carried out)"
                } else {
                    ""
                }
            );
            print_held(&g.held);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("diving: {e}");
            ExitCode::from(1)
        }
    }
}

fn print_held(held: &[String]) {
    if held.is_empty() {
        return;
    }
    println!();
    println!(
        "These changes let agents do more, so Diving keeps its current values for them until you accept them:"
    );
    for h in held {
        println!("  - {h}");
    }
    println!(
        "If you made them yourself, run `diving config accept`. Otherwise undo them in the file."
    );
}

/// `diving config accept`: ask the user, with Diving's own question, before
/// settings that loosen Diving's safety are used. Exit codes: 0 if nothing
/// is held back when it ends, 1 if the changes stay held back, 2 if Diving
/// could not ask.
#[cfg(windows)]
pub fn config_accept(file: Option<&Path>, timeout: Duration) -> ExitCode {
    use diving_windows::confirm::{self, Outcome};
    use diving_windows::confirm_model::{ID_ACCEPT, accept_question};
    let paths = Paths::current();
    let config = match setup::load_config(&paths, file) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("diving: {e}");
            return ExitCode::from(2);
        }
    };
    let g = crate::accepted::view(&paths, &config);
    if g.held.is_empty() {
        println!("Nothing to accept: Diving already uses these settings.");
        return ExitCode::SUCCESS;
    }
    println!("These changes let agents do more than the settings Diving uses now:");
    for h in &g.held {
        println!("  - {h}");
    }
    println!("Answer Diving's question on the screen.");
    let asked = confirm::ask(&accept_question(&g.held, timeout), &|| false);
    for why in &asked.ignored {
        println!("{}", why.explain());
    }
    match asked.outcome {
        // Granting: `confirm` returns it only for the user's own press.
        Outcome::Chosen(ID_ACCEPT) => {
            match crate::accepted::save(&paths.accepted_file(), &config) {
                Ok(()) => {
                    println!(
                        "Accepted. Diving uses these settings from its next start: restart your agent apps to apply them."
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("diving: cannot record the accepted settings: {e}");
                    ExitCode::from(2)
                }
            }
        }
        Outcome::Chosen(_) | Outcome::Ended => {
            println!("Diving keeps its current settings.");
            ExitCode::from(1)
        }
        Outcome::TimedOut => {
            println!("No answer in time: Diving keeps its current settings.");
            ExitCode::from(1)
        }
        Outcome::Failed(e) => {
            eprintln!("diving: could not ask: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(not(windows))]
pub fn config_accept(_file: Option<&Path>, _timeout: Duration) -> ExitCode {
    eprintln!("diving: `diving config accept` works on Windows only");
    ExitCode::from(2)
}

/// `diving config edit`: open the settings file, writing the commented
/// defaults first if there is none.
pub fn config_edit() -> ExitCode {
    let file = Paths::current().config_file();
    setup::write_default_config(&file);
    if !file.exists() {
        eprintln!("diving: cannot write {}", file.display());
        return ExitCode::from(1);
    }
    if !open_in_editor(&file) {
        eprintln!(
            "diving: cannot open {}: open it with any text editor",
            file.display()
        );
        return ExitCode::from(1);
    }
    println!("Opened {}.", file.display());
    println!(
        "Diving reads its settings when it starts: after saving, run `diving config check`, \
         then restart your agent apps."
    );
    ExitCode::SUCCESS
}

#[cfg(windows)]
fn open_in_editor(file: &Path) -> bool {
    diving_windows::tray::open_settings_file(file)
}

#[cfg(not(windows))]
fn open_in_editor(_file: &Path) -> bool {
    false
}

#[cfg(windows)]
pub fn stop() -> ExitCode {
    // Only an event some Diving process holds outlives this command.
    match diving_windows::StopBridge::open_existing() {
        Ok(Some(bridge)) => {
            bridge.signal("the `diving stop` command");
            println!("Stopped every agent that uses Diving.");
            ExitCode::SUCCESS
        }
        Ok(None) => {
            println!(
                "No agent is using Diving now, so there is nothing to stop. A stop lasts while a Diving process runs: an agent app that starts Diving later starts unstopped."
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("diving: {}", e.summary());
            ExitCode::from(1)
        }
    }
}

#[cfg(windows)]
pub fn status() -> ExitCode {
    let bridge = match diving_windows::StopBridge::open() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("diving: {}", e.summary());
            return ExitCode::from(1);
        }
    };
    if bridge.is_signaled() {
        println!("Stopped: yes ({})", bridge.reason());
    } else {
        println!("Stopped: no");
    }
    match diving_windows::Lease::holder() {
        Some(h) => println!("Acting: {h}"),
        None => println!("Acting: nobody"),
    }
    ExitCode::SUCCESS
}

/// Exit codes: 0 if agents can act when it ends, 1 if they stay stopped,
/// 2 if Diving could not ask.
#[cfg(windows)]
pub fn resume(timeout: Duration) -> ExitCode {
    use diving_windows::resume::{self, Resumed};
    let bridge = match diving_windows::StopBridge::open() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("diving: {}", e.summary());
            return ExitCode::from(2);
        }
    };
    if !bridge.is_signaled() {
        println!("Agents are not stopped.");
        return ExitCode::SUCCESS;
    }
    println!("Stopped: {}", bridge.reason());
    println!("Answer Diving's question on the screen to let agents act again.");
    let asked = resume::ask(&*bridge, timeout, &|| false);
    for why in &asked.ignored {
        println!("{}", why.explain());
    }
    let (text, code) = match asked.answer {
        Resumed::Yes => ("Resumed: agents can act again.", 0),
        Resumed::NotStopped => ("Agents are no longer stopped.", 0),
        Resumed::No => ("Agents stay stopped.", 1),
        Resumed::TimedOut => ("No answer in time: agents stay stopped.", 1),
        Resumed::AlreadyAsking => (
            "Diving is already asking whether agents may act again: answer that question.",
            1,
        ),
        Resumed::Ended => ("Agents stay stopped.", 1),
        Resumed::Failed(e) => {
            eprintln!("diving: could not ask whether to resume: {e}");
            return ExitCode::from(2);
        }
    };
    println!("{text}");
    ExitCode::from(code)
}

#[cfg(not(windows))]
pub fn stop() -> ExitCode {
    eprintln!("diving: `diving stop` works on Windows only");
    ExitCode::from(2)
}

#[cfg(not(windows))]
pub fn resume(_timeout: Duration) -> ExitCode {
    eprintln!("diving: `diving resume` works on Windows only");
    ExitCode::from(2)
}

#[cfg(not(windows))]
pub fn status() -> ExitCode {
    eprintln!("diving: `diving status` works on Windows only");
    ExitCode::from(2)
}

pub struct SetupArgs {
    pub app: Option<ClientId>,
    pub list: bool,
    pub remove: bool,
    pub dry_run: bool,
    pub file: Option<PathBuf>,
    pub exe: Option<PathBuf>,
}

/// `diving setup`: exits with 0 when the app's settings are as asked (or
/// it printed what to do), 1 when they could not be changed, 2 for wrong
/// arguments.
pub fn setup(a: &SetupArgs) -> ExitCode {
    let exe = match setup_exe(a.exe.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("diving: {e}");
            return ExitCode::from(2);
        }
    };
    let env = clients::Env::current();
    if a.list {
        setup_list(&env, &exe);
        return ExitCode::SUCCESS;
    }
    let Some(id) = a.app else {
        eprintln!("diving: name an agent app, or use --list");
        return ExitCode::from(2);
    };
    let client = clients::client(id);
    let entry = clients::Entry::for_exe(&exe);
    let op = if a.remove {
        Op::Remove
    } else {
        Op::Add(&entry)
    };
    if !a.remove && clients::in_build_folder(&exe) {
        eprintln!(
            "Note: {} is in a Cargo build folder. {} will start that file, so rebuilding or cleaning breaks it: install Diving and run this from the installed diving.exe, or choose one with --exe.",
            exe.display(),
            client.name
        );
    }
    let file = match (client.kind, a.file.as_deref()) {
        (Kind::Command, Some(_)) => {
            eprintln!(
                "diving: {} keeps its own settings, so --file does not apply",
                client.name
            );
            return ExitCode::from(2);
        }
        (Kind::Command, None) => {
            setup_by_command(client.name, &entry, a.remove);
            return ExitCode::SUCCESS;
        }
        (Kind::Paste, None) => {
            setup_by_hand(client.name, &entry, a.remove);
            return ExitCode::SUCCESS;
        }
        (_, Some(f)) => f.to_path_buf(),
        (_, None) => match clients::location(id, &env) {
            Some(loc) if loc.app_dir.is_dir() => loc.file,
            Some(loc) if a.remove => {
                println!(
                    "Diving is not in {}'s settings ({} does not exist): nothing to remove.",
                    client.name,
                    loc.app_dir.display()
                );
                return ExitCode::SUCCESS;
            }
            Some(loc) => {
                eprintln!(
                    "diving: {} has not run for this user ({} does not exist). Install it and start it once, then run this again, or give its settings file with --file.",
                    client.name,
                    loc.app_dir.display()
                );
                return ExitCode::from(1);
            }
            None if id == ClientId::McpJson => {
                eprintln!("diving: give the file to change: diving setup mcp-json --file FILE");
                return ExitCode::from(2);
            }
            None => {
                eprintln!(
                    "diving: cannot tell where {} keeps its settings (APPDATA or USERPROFILE is not set): give the file with --file",
                    client.name
                );
                return ExitCode::from(1);
            }
        },
    };
    let kind = match client.kind {
        Kind::Toml => Kind::Toml,
        _ => Kind::Json,
    };
    let shown = file.display();
    match clients::apply(kind, &file, op, a.dry_run) {
        Ok(Outcome::Unchanged) if a.remove => {
            println!(
                "Diving is not in {}'s settings ({shown}): nothing to remove.",
                client.name
            );
        }
        Ok(Outcome::Unchanged) => {
            println!(
                "{} already starts Diving ({shown}): nothing to change.",
                capitalized(client.name)
            );
        }
        Ok(Outcome::WouldChange { diff }) => {
            print!("{diff}");
            println!("Dry run: nothing was written.");
        }
        Ok(Outcome::Written { backup }) => {
            if a.remove {
                println!("Removed Diving from {}'s settings: {shown}", client.name);
            } else {
                println!("Added Diving to {}'s settings: {shown}", client.name);
            }
            if let Some(b) = backup {
                println!("The previous file is saved as {}", b.display());
            }
            if client.cli {
                println!("New {} sessions load the change.", client.name);
            } else {
                println!("Restart {} so that it loads the change.", client.name);
            }
        }
        Err(e) => {
            eprintln!("diving: cannot change {shown}: {e}.");
            if e.contains("comments") && !a.remove {
                eprintln!(
                    "Add this inside its \"mcpServers\" object by hand (with a comma after the entry before it):\n{}",
                    entry.snippet()
                );
            } else if e.contains("not valid") {
                eprintln!(
                    "Fix the file, or move it away so that Diving starts a new one, then run this again."
                );
            }
            return ExitCode::from(1);
        }
    }
    ExitCode::SUCCESS
}

fn capitalized(name: &str) -> String {
    let mut c = name.chars();
    match c.next() {
        Some(first) => first.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

fn setup_exe(given: Option<&Path>) -> Result<PathBuf, String> {
    match given {
        Some(p) => {
            let abs = std::path::absolute(p).map_err(|e| format!("--exe {}: {e}", p.display()))?;
            if abs.is_file() {
                Ok(abs)
            } else {
                Err(format!("--exe {}: there is no such file", abs.display()))
            }
        }
        None => std::env::current_exe()
            .map_err(|e| format!("cannot tell where diving.exe is ({e}): give it with --exe")),
    }
}

fn setup_list(env: &clients::Env, exe: &Path) {
    println!("Agent apps that `diving setup APP` knows:");
    let starts = exe.display().to_string();
    for c in &clients::CLIENTS {
        let state = match c.kind {
            Kind::Command => "shows its own command to run".to_string(),
            Kind::Paste => "shows what to paste in it (or edits --file)".to_string(),
            _ => match clients::app_status(c.id, env) {
                None if c.id == ClientId::McpJson => {
                    "edits the mcp.json given with --file (Cursor's notation)".to_string()
                }
                None => "cannot tell where its settings are: use --file".to_string(),
                Some((loc, status)) => {
                    let file = loc.file.display();
                    match status {
                        clients::Status::NotInstalled => {
                            format!("not installed ({} does not exist)", loc.app_dir.display())
                        }
                        clients::Status::NotSetUp => format!("not set up: {file}"),
                        clients::Status::SetUp { command } if command == starts => {
                            format!("set up: {file}")
                        }
                        clients::Status::SetUp { command } if Path::new(&command).is_file() => {
                            format!("set up, starting another diving.exe ({command}): {file}")
                        }
                        clients::Status::SetUp { command } => {
                            format!("set up, but {command} does not exist: {file}")
                        }
                        clients::Status::Unreadable(e) => format!("cannot read {file}: {e}"),
                    }
                }
            },
        };
        let name = if c.id == ClientId::McpJson {
            "other apps"
        } else {
            c.name
        };
        println!("  {:<15} {:<15} {state}", c.id.as_str(), name);
    }
}

fn setup_by_command(name: &str, entry: &clients::Entry, remove: bool) {
    if remove {
        println!("{name} removes servers with its own command. Run this in a terminal:");
        println!("  claude mcp remove {} --scope user", clients::NAME);
    } else {
        println!("{name} adds servers with its own command. Run this in a terminal:");
        println!(
            "  claude mcp add --scope user {} -- {}",
            clients::NAME,
            entry.command_line()
        );
    }
}

fn setup_by_hand(name: &str, entry: &clients::Entry, remove: bool) {
    let open = format!(
        "In {name}, switch to the Program tab in the right-hand sidebar and click Install > Edit mcp.json"
    );
    if remove {
        println!(
            "{open}, then delete the \"{}\" entry. (Or give the file with --file, and Diving removes it.)",
            clients::NAME
        );
    } else {
        println!(
            "{open}, then add this inside \"mcpServers\" (with a comma after the entry before it):"
        );
        println!("{}", entry.snippet());
        println!("(Or give the file with --file, and Diving edits it.)");
    }
}
