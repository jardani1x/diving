//! MCP sessions with `diving mcp --fake` (a simulated desktop), driven by the
//! rmcp client the way an agent app drives Diving.

mod common;

use std::process::Stdio;
use std::time::{Duration, Instant};

use common::{Home, TestClient, call_records};
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::RunningService;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{Value, json};
use tokio::process::{Child, Command};

async fn start(home: &Home) -> (RunningService<RoleClient, TestClient>, Child) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_diving"))
        .args(["mcp", "--fake"])
        .env("DIVING_HOME", &home.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .expect("start diving mcp");
    let stdout = child.stdout.take().unwrap();
    let stdin = child.stdin.take().unwrap();
    let client = TestClient
        .serve((stdout, stdin))
        .await
        .expect("an MCP session");
    (client, child)
}

fn call(name: &str, args: Value) -> CallToolRequestParams {
    let p = CallToolRequestParams::new(name.to_string());
    match args {
        Value::Object(m) => p.with_arguments(m),
        _ => p,
    }
}

fn content(r: &CallToolResult) -> Value {
    serde_json::to_value(&r.content).unwrap()
}

fn text(r: &CallToolResult) -> String {
    content(r)[0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_tools_and_answers_calls() {
    let home = Home::new("calls");
    let (client, _child) = start(&home).await;

    let info = client.peer_info().expect("server info");
    let server = info.server_info.as_ref().expect("server implementation");
    assert_eq!(server.name, "diving");
    let guide = info.instructions.clone().unwrap_or_default();
    assert!(guide.contains("Esc twice"), "{guide}");

    let tools = client.list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 18);
    assert!(tools.iter().any(|t| t.name == "observe"));

    let status = client.call_tool(call("status", json!({}))).await.unwrap();
    assert_eq!(status.is_error, Some(false));
    assert!(text(&status).contains("Stopped: no"), "{}", text(&status));

    let seen = client
        .call_tool(call("observe", json!({"screenshot": true})))
        .await
        .unwrap();
    assert_eq!(seen.is_error, Some(false), "{}", text(&seen));
    let c = content(&seen);
    assert!(
        text(&seen).contains("[ref=e"),
        "no element refs: {}",
        text(&seen)
    );
    assert_eq!(c[1]["type"], "image");
    assert!(
        c[1]["mimeType"]
            .as_str()
            .unwrap_or("")
            .starts_with("image/"),
        "{c}"
    );

    let bad = client.call_tool(call("type", json!({}))).await.unwrap();
    assert_eq!(bad.is_error, Some(true));
    assert!(
        text(&bad).starts_with("invalid_arguments:"),
        "{}",
        text(&bad)
    );
    assert!(text(&bad).contains("Next step:"), "{}", text(&bad));

    let unknown = client.call_tool(call("nope", json!({}))).await.unwrap();
    assert_eq!(unknown.is_error, Some(true), "{}", text(&unknown));

    client.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_call_ends_and_frees_the_engine() {
    let home = Home::new("cancel");
    let (client, _child) = start(&home).await;
    // Dropping the pending call makes the client send notifications/cancelled.
    let waited = tokio::time::timeout(
        Duration::from_millis(400),
        client.call_tool(call("wait", json!({"seconds": 20}))),
    )
    .await;
    assert!(waited.is_err(), "the wait should still have been running");
    // The engine runs one call at a time: this only answers quickly if the
    // wait really ended.
    let t = Instant::now();
    let status = client.call_tool(call("status", json!({}))).await.unwrap();
    assert!(
        t.elapsed() < Duration::from_secs(3),
        "the engine stayed busy for {:?}",
        t.elapsed()
    );
    assert!(text(&status).contains("Stopped: no"), "{}", text(&status));
    client.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_cancelled_in_the_queue_is_logged_and_never_runs() {
    let home = Home::new("queue");
    let (client, mut child) = start(&home).await;
    let peer = client.peer().clone();
    // The wait holds the engine; the click queues behind it.
    let first =
        tokio::spawn(async move { peer.call_tool(call("wait", json!({"seconds": 1.5}))).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let queued = tokio::time::timeout(
        Duration::from_millis(300),
        client.call_tool(call("click", json!({"x": 10, "y": 10, "space": "screen"}))),
    )
    .await;
    assert!(queued.is_err(), "the click should still have been waiting");
    first.await.unwrap().unwrap();
    // Queued after the cancelled click, so it answers once the click's turn
    // has passed.
    client.call_tool(call("status", json!({}))).await.unwrap();
    client.cancel().await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(10), child.wait()).await;
    let seen: Vec<(String, String)> = call_records(&home.0)
        .iter()
        .map(|r| {
            (
                r["tool"].as_str().unwrap().to_string(),
                r["outcome"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let expected = [("wait", "ok"), ("click", "cancelled"), ("status", "ok")]
        .map(|(t, o)| (t.to_string(), o.to_string()));
    assert_eq!(seen, expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_audit_log_records_each_call_and_the_client() {
    let home = Home::new("audit");
    let (client, mut child) = start(&home).await;
    client.call_tool(call("status", json!({}))).await.unwrap();
    client.call_tool(call("windows", json!({}))).await.unwrap();
    client.cancel().await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(10), child.wait()).await;

    assert!(
        home.0.join("config.toml").exists(),
        "the first run leaves a config file to edit"
    );
    let log = std::fs::read_dir(home.0.join("logs"))
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .expect("a session log");
    let lines: Vec<Value> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines[0]["type"], "session");
    assert_eq!(lines[0]["transport"], "stdio");
    assert_eq!(lines[0]["platform"], "fake");
    let calls: Vec<&Value> = lines.iter().filter(|l| l.get("tool").is_some()).collect();
    let tools: Vec<&str> = calls.iter().filter_map(|c| c["tool"].as_str()).collect();
    assert_eq!(tools, ["status", "windows"], "{lines:#?}");
    for c in calls {
        assert_eq!(c["client"], "diving-test", "{c}");
        assert_eq!(c["connection"], 1, "{c}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_exits_soon_after_the_client_leaves_mid_call() {
    let home = Home::new("exit");
    let (client, mut child) = start(&home).await;
    let peer = client.peer().clone();
    let pending =
        tokio::spawn(async move { peer.call_tool(call("wait", json!({"seconds": 20}))).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let t = Instant::now();
    // Closing the session closes the server's stdin.
    client.cancel().await.unwrap();
    let status = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("the server should exit")
        .unwrap();
    assert!(status.success(), "{status:?}");
    // Under 2.5 s: the running wait was cancelled, not waited out (the
    // server gives running calls at most 3 s).
    assert!(
        t.elapsed() < Duration::from_millis(2500),
        "exit took {:?}",
        t.elapsed()
    );
    pending.abort();
}
