//! `diving serve --fake`: the token, Host and Origin checks, and an MCP
//! session over Streamable HTTP with the rmcp client.

mod common;

use std::process::Stdio;
use std::time::{Duration, Instant};

use common::{Home, Named, TestClient, call_records};
use rmcp::model::CallToolRequestParams;
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{ClientHandler, RoleClient, ServiceExt};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};

struct Server {
    _child: Child,
    url: String,
    addr: String,
    token: String,
    home: Home,
}

impl Server {
    async fn connect<C: ClientHandler>(&self, client: C) -> RunningService<RoleClient, C> {
        let transport = StreamableHttpClientTransport::from_config(
            StreamableHttpClientTransportConfig::with_uri(self.url.clone())
                .auth_header(self.token.clone()),
        );
        client.serve(transport).await.expect("an MCP session")
    }
}

fn call(tool: &str, args: serde_json::Value) -> CallToolRequestParams {
    let p = CallToolRequestParams::new(tool.to_string());
    match args {
        serde_json::Value::Object(m) => p.with_arguments(m),
        _ => p,
    }
}

async fn start(name: &str) -> Server {
    let home = Home::new(name);
    std::fs::write(
        home.0.join("config.toml"),
        "[http]\nbind = \"127.0.0.1:0\"\n",
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_diving"))
        .args(["serve", "--fake"])
        .env("DIVING_HOME", &home.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("start diving serve");
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let url = tokio::time::timeout(Duration::from_secs(30), async {
        while let Ok(Some(line)) = lines.next_line().await {
            eprintln!("server: {line}");
            if let Some(i) = line.find("http://") {
                return line[i..].split_whitespace().next().unwrap().to_string();
            }
        }
        panic!("diving serve exited without printing its address");
    })
    .await
    .expect("the server should print its address");
    // Keep reading stderr so the server never blocks on a full pipe.
    tokio::spawn(async move {
        while let Ok(Some(line)) = lines.next_line().await {
            eprintln!("server: {line}");
        }
    });
    let addr = url
        .trim_start_matches("http://")
        .trim_end_matches("/mcp")
        .to_string();
    let token = std::fs::read_to_string(home.0.join("http-token"))
        .unwrap()
        .trim()
        .to_string();
    Server {
        _child: child,
        url,
        addr,
        token,
        home,
    }
}

/// POST a tools/list request with these headers; returns the status code.
async fn status_of(addr: &str, headers: &[(&str, &str)]) -> u16 {
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#;
    let mut req = format!(
        "POST /mcp HTTP/1.1\r\nContent-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\nContent-Length: {}\r\n\
         Connection: close\r\n",
        body.len()
    );
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        req.push_str(&format!("Host: {addr}\r\n"));
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = vec![0u8; 64];
    let n = tokio::time::timeout(Duration::from_secs(10), s.read(&mut buf))
        .await
        .expect("an answer")
        .unwrap();
    let head = String::from_utf8_lossy(&buf[..n]);
    head.split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_without_the_token_or_from_elsewhere_are_refused() {
    let s = start("refuse").await;
    let bearer = format!("Bearer {}", s.token);
    assert_eq!(status_of(&s.addr, &[]).await, 401, "no token");
    assert_eq!(
        status_of(&s.addr, &[("Authorization", "Bearer 0123")]).await,
        401,
        "wrong token"
    );
    assert_eq!(
        status_of(
            &s.addr,
            &[
                ("Authorization", &bearer),
                ("Origin", "https://evil.example")
            ]
        )
        .await,
        403,
        "a web page's request"
    );
    assert_eq!(
        status_of(
            &s.addr,
            &[("Authorization", &bearer), ("Host", "evil.example")]
        )
        .await,
        403,
        "DNS rebinding"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_with_the_token_can_work() {
    let s = start("session").await;
    let client = s.connect(TestClient).await;
    let tools = client.list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 18);
    let status = client
        .call_tool(CallToolRequestParams::new("status"))
        .await
        .unwrap();
    assert_eq!(status.is_error, Some(false));
    let text = serde_json::to_value(&status.content).unwrap()[0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(text.contains("Stopped: no"), "{text}");
    let _ = client.cancel().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_on_one_server_are_told_apart() {
    let s = start("two").await;
    let a = s.connect(Named("agent-a")).await;
    let b = s.connect(Named("agent-b")).await;
    // Interleaved, and at the same time, so that a name set by one call
    // could leak into the other's record if the caller were not per call.
    for _ in 0..3 {
        let (ra, rb) = tokio::join!(
            a.call_tool(call("windows", serde_json::json!({}))),
            b.call_tool(call("status", serde_json::json!({}))),
        );
        assert_eq!(ra.unwrap().is_error, Some(false));
        assert_eq!(rb.unwrap().is_error, Some(false));
    }
    let records = call_records(&s.home.0);
    assert_eq!(records.len(), 6, "{records:#?}");
    let conn = |name: &str| -> Vec<u64> {
        records
            .iter()
            .filter(|r| r["client"] == name)
            .map(|r| r["connection"].as_u64().unwrap())
            .collect()
    };
    let (ca, cb) = (conn("agent-a"), conn("agent-b"));
    assert_eq!((ca.len(), cb.len()), (3, 3), "{records:#?}");
    assert!(ca.iter().all(|c| *c == ca[0]), "{ca:?}");
    assert!(cb.iter().all(|c| *c == cb[0]), "{cb:?}");
    assert_ne!(ca[0], cb[0], "each agent is its own connection");
    for r in &records {
        let expected = if r["client"] == "agent-a" {
            "windows"
        } else {
            "status"
        };
        assert_eq!(r["tool"], expected, "{r}");
    }
    let _ = a.cancel().await;
    let _ = b.cancel().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_that_leaves_does_not_keep_the_engine_busy() {
    let s = start("leave").await;
    let a = s.connect(Named("agent-a")).await;
    let b = s.connect(Named("agent-b")).await;
    let peer = a.peer().clone();
    let pending = tokio::spawn(async move {
        peer.call_tool(call("wait", serde_json::json!({"seconds": 20})))
            .await
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let t = Instant::now();
    let _ = a.cancel().await;
    // B's call waits for its turn behind A's: it must not wait 20 s.
    let status = tokio::time::timeout(
        Duration::from_secs(15),
        b.call_tool(call("status", serde_json::json!({}))),
    )
    .await
    .expect("the engine was freed")
    .unwrap();
    eprintln!("status answered {:?} after A left", t.elapsed());
    assert_eq!(status.is_error, Some(false));
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    pending.abort();
    let _ = b.cancel().await;
}
