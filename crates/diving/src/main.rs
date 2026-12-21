//! `diving`: lets AI agents see and operate the Windows desktop, safely.

// In `diving mcp`, stdout carries the MCP protocol: only the terminal
// commands in `control` print to it.
#![deny(clippy::print_stdout)]

mod accepted;
mod agent;
mod clients;
mod control;
mod doctor;
mod http;
mod logs;
mod mcp;
mod setup;
mod textdiff;
mod tooldoc;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use rmcp::ServiceExt;

use crate::agent::settings::Overrides;
use crate::clients::ClientId;
use crate::mcp::Hub;
use crate::setup::ServeOpts;

#[derive(Parser)]
#[command(
    name = "diving",
    version,
    about = "Lets AI agents see and operate the Windows desktop, safely."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve the desktop tools to one agent over stdin and stdout (MCP).
    /// Agent apps start this command themselves.
    Mcp(ServeOpts),
    /// Serve the desktop tools over HTTP on this computer only, for agent
    /// apps that connect to a URL. Every request needs Diving's token.
    Serve(ServeOpts),
    /// Stop every agent now, like pressing Esc twice.
    Stop,
    /// Ask on screen whether stopped agents may act again. Only your own
    /// click or key press on the question's Resume button resumes them.
    /// Exits with 0 if agents can act when it ends, 1 if they stay stopped.
    Resume {
        /// Seconds to wait for your answer.
        #[arg(long, value_name = "SECS", default_value_t = 60,
              value_parser = clap::value_parser!(u64).range(5..=3600))]
        timeout: u64,
    },
    /// Show whether agents are stopped and which one is acting.
    Status,
    /// Run one tool call as an agent would, and print the tool's answer.
    /// The same settings, questions and audit log apply as for agents.
    /// Exits with 0 if it worked, 1 if the tool refused or failed, 2 if the
    /// call could not be made. Ctrl+C cancels it.
    ///
    /// Each call is a Diving process of its own: element refs (e12) and
    /// screenshot coordinates from one call mean nothing to the next. Across
    /// calls, name windows by title and use x and y with space=screen; for
    /// several steps in one process, use the batch tool.
    Call {
        /// The tool (`diving tools --list` lists them).
        tool: String,
        /// Its arguments: name=text and name:=json pairs, such as
        /// `window=Notepad all_windows:=true`; or one JSON object, inline,
        /// as @FILE, or - to read it from stdin (handy when a shell changes
        /// the quotes in JSON).
        #[arg(value_name = "ARGS")]
        args: Vec<String>,
        /// Save the image the tool returns (such as a screenshot) to FILE.
        #[arg(long, value_name = "FILE")]
        image: Option<PathBuf>,
        #[command(flatten)]
        opts: ServeOpts,
    },
    /// Give the built-in agent a task: a model service (Claude by default)
    /// decides each step, and Diving carries it out with the same settings,
    /// questions, stop and audit log as for any agent. The answer goes to
    /// stdout, the steps to stderr. Exits with 0 when the agent answered, 1
    /// when the run ended without an answer (stopped, cancelled, out of
    /// turns, declined, or the service failed), 2 when it could not start.
    /// The [agent] settings choose the service; see `diving config edit`.
    Run {
        /// The task in your own words (several words need no quotes), or -
        /// to read it from stdin.
        #[arg(required = true, value_name = "TASK")]
        task: Vec<String>,
        /// The model service: anthropic (Claude) or openai (OpenAI's API, or
        /// a model server such as Ollama). Another one than the settings
        /// file's leaves out the file's model, base_url, api_key_env, effort
        /// and refusal_fallback.
        #[arg(long, value_enum)]
        provider: Option<ProviderArg>,
        /// The model (default: model under [agent], or claude-opus-5-5).
        #[arg(long)]
        model: Option<String>,
        /// The service's address, such as http://localhost:11434/v1 (Ollama).
        #[arg(long, value_name = "URL")]
        base_url: Option<String>,
        /// Most model turns (default: max_steps under [agent], 50).
        #[arg(long, value_name = "N",
              value_parser = clap::value_parser!(u32).range(1..=1000))]
        max_steps: Option<u32>,
        #[command(flatten)]
        opts: ServeOpts,
    },
    /// List the audit logs (one per Diving session, newest first), or show
    /// one session's records, or follow the newest as it grows.
    Logs {
        /// The session to show: its id, a part of it, or `last`.
        #[arg(value_name = "SESSION")]
        session: Option<String>,
        /// Keep showing new records as they are written (the given session,
        /// or the newest); Ctrl+C ends it.
        #[arg(long, short = 'f')]
        follow: bool,
        /// Open the logs folder in Explorer.
        #[arg(long, conflicts_with_all = ["session", "follow"])]
        open: bool,
        /// Most sessions to list.
        #[arg(long, value_name = "N", default_value_t = 20)]
        limit: usize,
    },
    /// Write one session's audit log as an HTML page you can open in a
    /// browser or share: every call, decision, stop and run, in order.
    Report {
        /// The session: its id, a part of it, or `last` (the default).
        #[arg(value_name = "SESSION")]
        session: Option<String>,
        /// The file to write (default: diving-report-SESSION.html here).
        #[arg(long, short = 'o', value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Print the tools agents get, as JSON in MCP's form: for agent apps
    /// that run `diving call` instead of connecting over MCP.
    Tools {
        /// One line per tool instead: its name and title.
        #[arg(long)]
        list: bool,
        /// The reference page (docs/TOOLS.md) instead, as Markdown.
        #[arg(long, conflicts_with = "list")]
        markdown: bool,
    },
    /// Show, check or open Diving's settings file.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Check whether Diving can work on this computer, and say how to fix
    /// what is wrong. Exits with 1 if a check failed. The checks change
    /// nothing you would notice.
    Doctor {
        /// Print the results as JSON.
        #[arg(long)]
        json: bool,
        /// Wait for Enter before exiting (for a console window of its own,
        /// as the tray's "Run doctor" opens).
        #[arg(long)]
        pause: bool,
        #[command(flatten)]
        opts: ServeOpts,
    },
    /// Add Diving to an agent app's MCP servers, so the app starts
    /// `diving mcp` (or take it out with --remove). The app's settings file
    /// is saved next to it first, and nothing else in it changes. Restart
    /// the app afterwards.
    Setup {
        /// The agent app.
        #[arg(value_enum, required_unless_present = "list")]
        app: Option<ClientId>,
        /// List the apps, where each keeps its settings, and whether Diving
        /// is in them.
        #[arg(long, conflicts_with_all = ["app", "remove", "dry_run", "file"])]
        list: bool,
        /// Take Diving out of the app's settings instead.
        #[arg(long)]
        remove: bool,
        /// Show what would change in the settings file, as a diff, and
        /// write nothing.
        #[arg(long)]
        dry_run: bool,
        /// The settings file to change instead of the app's usual one (such
        /// as a project's own mcp.json).
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
        /// The diving.exe the app should start (default: this one).
        #[arg(long, value_name = "PATH")]
        exe: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Print where Diving's settings file is.
    Path,
    /// Check a settings file (Diving's own unless FILE is given) and say
    /// what is wrong with it. Exits with 1 if it is not valid.
    Check {
        #[arg(value_name = "FILE")]
        file: Option<PathBuf>,
    },
    /// Open Diving's settings file in an editor, writing the commented
    /// defaults first if it does not exist yet.
    Edit,
    /// Use settings that let agents do more. Diving keeps its current
    /// values for such changes in the settings file (an agent could have
    /// made them) until you accept them here, with a click or key press of
    /// your own on Diving's question. Exits with 1 if they stay held back.
    Accept {
        #[arg(value_name = "FILE")]
        file: Option<PathBuf>,
        /// Seconds to wait for your answer.
        #[arg(long, value_name = "SECS", default_value_t = 120,
              value_parser = clap::value_parser!(u64).range(5..=3600))]
        timeout: u64,
    },
    /// Save the API key `diving run` uses, in Windows Credential Manager
    /// (for this Windows user on this computer), or remove it with --remove.
    /// The key is read without being shown, or from stdin when piped. It is
    /// sent only to the service it is saved for.
    SetKey {
        /// The service the key is for (default: provider under [agent]).
        #[arg(long, value_enum)]
        provider: Option<ProviderArg>,
        /// Its address (default: base_url under [agent], or the provider's).
        #[arg(long, value_name = "URL")]
        base_url: Option<String>,
        /// Settings file to read instead of Diving's own.
        #[arg(long, value_name = "FILE")]
        config: Option<PathBuf>,
        /// Remove the saved key instead.
        #[arg(long)]
        remove: bool,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum ProviderArg {
    Anthropic,
    Openai,
}

impl ProviderArg {
    fn provider(self) -> diving_core::config::Provider {
        match self {
            ProviderArg::Anthropic => diving_core::config::Provider::Anthropic,
            ProviderArg::Openai => diving_core::config::Provider::Openai,
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    init_logging();
    match cli.command {
        Command::Mcp(opts) => run_mcp(&opts),
        Command::Serve(opts) => http::run(&opts),
        Command::Stop => control::stop(),
        Command::Resume { timeout } => control::resume(Duration::from_secs(timeout)),
        Command::Status => control::status(),
        Command::Call {
            tool,
            args,
            image,
            opts,
        } => control::call(&tool, &args, image.as_deref(), &opts),
        Command::Run {
            task,
            provider,
            model,
            base_url,
            max_steps,
            opts,
        } => control::run(&agent::RunArgs {
            task,
            overrides: Overrides {
                provider: provider.map(ProviderArg::provider),
                model,
                base_url,
                max_steps,
            },
            opts,
        }),
        Command::Tools { list, markdown } => control::tools(list, markdown),
        Command::Logs {
            session,
            follow,
            open,
            limit,
        } => control::logs(session.as_deref(), follow, open, limit),
        Command::Report { session, output } => {
            control::report(session.as_deref(), output.as_deref())
        }
        Command::Doctor { json, pause, opts } => {
            let code = control::doctor(json, &opts);
            if pause {
                control::pause();
            }
            code
        }
        Command::Setup {
            app,
            list,
            remove,
            dry_run,
            file,
            exe,
        } => control::setup(&control::SetupArgs {
            app,
            list,
            remove,
            dry_run,
            file,
            exe,
        }),
        Command::Config { action } => match action {
            ConfigAction::Path => control::config_path(),
            ConfigAction::Check { file } => control::config_check(file.as_deref()),
            ConfigAction::Edit => control::config_edit(),
            ConfigAction::Accept { file, timeout } => {
                control::config_accept(file.as_deref(), Duration::from_secs(timeout))
            }
            ConfigAction::SetKey {
                provider,
                base_url,
                config,
                remove,
            } => control::config_set_key(
                &Overrides {
                    provider: provider.map(ProviderArg::provider),
                    base_url,
                    ..Overrides::default()
                },
                config.as_deref(),
                remove,
            ),
        },
    }
}

/// Warnings and errors go to stderr (agent apps keep it in their logs);
/// stdout belongs to the protocol. `DIVING_LOG=debug` shows more.
fn init_logging() {
    let level = std::env::var("DIVING_LOG")
        .ok()
        .and_then(|v| v.parse::<tracing::Level>().ok())
        .unwrap_or(tracing::Level::WARN);
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_target(false)
        .with_max_level(level)
        .try_init();
}

fn run_mcp(opts: &ServeOpts) -> ExitCode {
    let setup = match setup::build(opts, "stdio") {
        Ok(s) => s,
        Err(e) => {
            eprintln!("diving: {e}");
            return ExitCode::from(2);
        }
    };
    let hub = Hub::new(setup.engine.clone());
    let inflight = hub.inflight();
    let server = hub.connect();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("diving: cannot start: {e}");
            return ExitCode::from(2);
        }
    };
    let code = runtime.block_on(async move {
        let (stdin, stdout) = rmcp::transport::io::stdio_pipes();
        let watcher = server.clone();
        let stdin = mcp::WatchEnd::new(stdin, move || watcher.cancel_calls());
        let running = match server.serve((stdin, stdout)).await {
            Ok(r) => r,
            // The client went away before saying anything: nothing to do.
            Err(e) => {
                tracing::info!("no MCP session: {e}");
                return ExitCode::SUCCESS;
            }
        };
        let cancel = running.cancellation_token();
        let waiting = running.waiting();
        tokio::pin!(waiting);
        let result = tokio::select! {
            r = &mut waiting => r,
            _ = tokio::signal::ctrl_c() => {
                cancel.cancel();
                waiting.await
            }
        };
        match result {
            Ok(_) => ExitCode::SUCCESS,
            Err(e) => {
                tracing::error!("the MCP session failed: {e}");
                ExitCode::from(1)
            }
        }
    });
    // A pending read on stdin cannot be cancelled; do not wait for it.
    runtime.shutdown_timeout(Duration::from_millis(200));
    // Calls still running were cancelled when their requests went away; give
    // them a moment to release any held key or button before exiting.
    let deadline = Instant::now() + Duration::from_secs(3);
    while inflight.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    setup.engine.close();
    drop(setup);
    code
}
