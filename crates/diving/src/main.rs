//! `diving`: lets AI agents see and operate the Windows desktop, safely.

// In `diving mcp`, stdout carries the MCP protocol: only the terminal
// commands in `control` print to it.
#![deny(clippy::print_stdout)]

mod control;
mod http;
mod mcp;
mod setup;

use std::process::ExitCode;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use rmcp::ServiceExt;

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
