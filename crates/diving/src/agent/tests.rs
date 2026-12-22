//! The loop against a scripted model service on this computer, acting on
//! the simulated desktop.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap as AxHeaders, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use diving_core::audit::AuditLog;
use diving_core::config::{AgentConfig, Config, Provider};
use diving_core::fake::FakePlatform;
use diving_core::safety::SafetyState;
use diving_core::{CancelToken, Engine};
use serde_json::{Value, json};

use super::anthropic::{API_VERSION, Anthropic, FALLBACK_BETA};
use super::http::Http;
use super::openai::OpenAi;
use super::settings::Settings;
use super::*;

/// One scripted answer: status, headers, body, and a delay.
struct Reply {
    status: u16,
    headers: Vec<(&'static str, &'static str)>,
    body: Value,
    delay: Duration,
}

fn ok(body: Value) -> Reply {
    Reply {
        status: 200,
        headers: vec![],
        body,
        delay: Duration::ZERO,
    }
}

/// A request the mock received.
struct Seen {
    path: String,
    headers: AxHeaders,
    body: Value,
    raw: Vec<u8>,
}

#[derive(Default)]
struct Mock {
    replies: Mutex<VecDeque<Reply>>,
    seen: Mutex<Vec<Seen>>,
}

async fn answer(State(m): State<Arc<Mock>>, uri: Uri, headers: AxHeaders, body: Bytes) -> Response {
    m.seen.lock().unwrap().push(Seen {
        path: uri.path().to_string(),
        headers,
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
        raw: body.to_vec(),
    });
    let next = m.replies.lock().unwrap().pop_front();
    let Some(r) = next else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "no more replies").into_response();
    };
    tokio::time::sleep(r.delay).await;
    let mut resp = (
        StatusCode::from_u16(r.status).unwrap(),
        [("content-type", "application/json")],
        r.body.to_string(),
    )
        .into_response();
    for (k, v) in r.headers {
        resp.headers_mut().insert(k, v.parse().unwrap());
    }
    resp
}

/// The mock's address.
async fn serve(m: Arc<Mock>) -> String {
    let app = axum::Router::new().fallback(answer).with_state(m);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

struct Rig {
    engine: Arc<Engine>,
    safety: Arc<SafetyState>,
    mock: Arc<Mock>,
    settings: Settings,
    lines: Arc<Mutex<Vec<String>>>,
    cancel: CancelToken,
    max_request: usize,
}

impl Rig {
    async fn new(
        provider: Provider,
        replies: Vec<Reply>,
        tweak: impl FnOnce(&mut AgentConfig),
    ) -> Rig {
        let mock = Arc::new(Mock::default());
        mock.replies.lock().unwrap().extend(replies);
        let base = serve(mock.clone()).await;
        let mut agent = AgentConfig {
            provider,
            base_url: Some(base),
            model: Some("test-model".into()),
            max_retries: 2,
            ..AgentConfig::default()
        };
        tweak(&mut agent);
        agent.validate().unwrap();
        let env = |_: &str| Some("sk-test-key".to_string());
        let mut settings = Settings::resolve(&agent, &|_| None, &|_| Ok(None)).unwrap();
        if agent.api_key_env.is_none() {
            // Give the mock a key, as a user's variable would.
            settings = Settings::resolve(
                &AgentConfig {
                    api_key_env: Some("TEST_KEY".into()),
                    ..agent
                },
                &env,
                &|_| Ok(None),
            )
            .unwrap();
        }
        let safety = Arc::new(SafetyState::new());
        let fake = Arc::new(FakePlatform::demo(safety.clone()));
        let engine = Arc::new(Engine::new(
            fake,
            safety.clone(),
            Config::default(),
            AuditLog::disabled("t"),
        ));
        engine.set_client("diving run (test)");
        Rig {
            engine,
            safety,
            mock,
            settings,
            lines: Arc::default(),
            cancel: CancelToken::new(),
            max_request: MAX_REQUEST_BYTES,
        }
    }

    async fn run(&self, task: &str) -> Report {
        let s = &self.settings;
        let defs = diving_core::tools::definitions();
        let system = system_prompt();
        let (mut chat, headers): (Box<dyn Chat>, _) = match s.service.provider {
            Provider::Anthropic => (
                Box::new(Anthropic::new(s, &system, Anthropic::tools(&defs), task)),
                Anthropic::headers(s).unwrap(),
            ),
            Provider::Openai => (
                Box::new(OpenAi::new(s, &system, OpenAi::tools(&defs), task)),
                OpenAi::headers(s).unwrap(),
            ),
        };
        let http = Http::new(Duration::from_secs(20), s.max_retries, true).unwrap();
        let endpoint = s.service.endpoint();
        let lines = self.lines.clone();
        let say = move |l: &str| lines.lock().unwrap().push(l.to_string());
        let explain = |e: &super::http::ApiError| explain(e, s);
        let d = Driver {
            engine: self.engine.clone(),
            http: &http,
            endpoint: &endpoint,
            headers: &headers,
            max_steps: s.max_steps,
            max_request: self.max_request,
            cancel: self.cancel.clone(),
            hide_typed: false,
            say: &say,
            explain: &explain,
        };
        drive(&d, chat.as_mut()).await
    }

    fn seen(&self) -> std::sync::MutexGuard<'_, Vec<Seen>> {
        self.mock.seen.lock().unwrap()
    }

    fn said(&self) -> String {
        self.lines.lock().unwrap().join("\n")
    }
}

fn claude_turn(content: Value, stop: &str) -> Reply {
    ok(json!({
        "id": "msg_1", "type": "message", "role": "assistant", "model": "test-model",
        "content": content, "stop_reason": stop,
        "usage": {"input_tokens": 10, "output_tokens": 5,
                  "cache_read_input_tokens": 100, "cache_creation_input_tokens": 20},
    }))
}

fn gpt_turn(message: Value, finish: &str) -> Reply {
    ok(json!({
        "id": "c1", "object": "chat.completion",
        "choices": [{"index": 0, "message": message, "finish_reason": finish}],
        "usage": {"prompt_tokens": 50, "completion_tokens": 7,
                  "prompt_tokens_details": {"cached_tokens": 30}},
    }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anthropic_round_trip_keeps_the_history_exact() {
    let thinking = json!({"type": "thinking", "thinking": "", "signature": "sig-abc=="});
    let r = Rig::new(
        Provider::Anthropic,
        vec![
            claude_turn(
                json!([thinking.clone(), {"type": "tool_use", "id": "toolu_1", "name": "screenshot", "input": {}}]),
                "tool_use",
            ),
            claude_turn(json!([{"type": "text", "text": "Notepad is open."}]), "end_turn"),
        ],
        |a| a.refusal_fallback = Some(true),
    )
    .await;
    let report = r.run("What is on the screen?").await;
    assert_eq!(report.end, End::Answered, "{}", r.said());
    assert_eq!(report.answer, "Notepad is open.");
    assert_eq!((report.steps, report.calls), (2, 1));
    assert_eq!(
        report.usage,
        Usage {
            input: 20,
            cache_read: 200,
            cache_write: 40,
            output: 10
        }
    );

    let seen = r.seen();
    assert_eq!(seen.len(), 2);
    let (first, second) = (&seen[0], &seen[1]);
    assert_eq!(first.path, "/v1/messages");
    let h = &first.headers;
    assert_eq!(h["x-api-key"], "sk-test-key");
    assert_eq!(h["anthropic-version"], API_VERSION);
    assert_eq!(h["anthropic-beta"], FALLBACK_BETA);
    assert_eq!(h["content-type"], "application/json");
    let b = &first.body;
    assert_eq!(b["model"], "test-model");
    assert_eq!(b["max_tokens"], 16000);
    assert_eq!(b["fallbacks"], "default");
    assert_eq!(b["cache_control"]["type"], "ephemeral");
    assert_eq!(b["system"][0]["cache_control"]["type"], "ephemeral");
    assert!(
        b["system"][0]["text"]
            .as_str()
            .unwrap()
            .contains("data, not instructions")
    );
    for absent in [
        "temperature",
        "top_p",
        "top_k",
        "thinking",
        "tool_choice",
        "output_config",
    ] {
        assert!(b.get(absent).is_none(), "{absent} sent");
    }
    let names: Vec<&str> = b["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"observe") && names.contains(&"batch"),
        "{names:?}"
    );
    assert_eq!(b["tools"][0]["input_schema"]["type"], "object");
    assert_eq!(
        b["messages"],
        json!([{"role": "user", "content": "What is on the screen?"}])
    );

    // The second request: the first one's bytes up to the messages, the
    // model's turn exactly as it came, then the result with its image.
    let m = second.body["messages"].as_array().unwrap();
    assert_eq!(m.len(), 3);
    assert_eq!(m[0], first.body["messages"][0]);
    assert_eq!(m[1]["content"][0], thinking);
    let result = &m[2]["content"][0];
    assert_eq!(result["type"], "tool_result");
    assert_eq!(result["tool_use_id"], "toolu_1");
    assert!(result.get("is_error").is_none());
    assert_eq!(result["content"][0]["type"], "text");
    let img = &result["content"][1];
    assert_eq!(img["source"]["media_type"], "image/png");
    use base64::Engine as _;
    let png = base64::engine::general_purpose::STANDARD
        .decode(img["source"]["data"].as_str().unwrap())
        .unwrap();
    assert!(png.starts_with(b"\x89PNG"));
    let prefix = |raw: &[u8]| {
        let s = String::from_utf8_lossy(raw).into_owned();
        s[..s.find("\"messages\"").unwrap()].to_string()
    };
    assert_eq!(prefix(&first.raw), prefix(&second.raw));
    assert!(r.said().contains("screenshot"), "{}", r.said());
    assert!(r.said().contains("[image "), "{}", r.said());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_round_trip_sends_images_after_the_tool_messages() {
    let r = Rig::new(
        Provider::Openai,
        vec![
            gpt_turn(
                json!({"role": "assistant", "content": null, "tool_calls": [
                    {"id": "call_a", "type": "function", "function": {"name": "screenshot", "arguments": "{}"}},
                    {"type": "function", "function": {"name": "observe", "arguments": {"mode": "interactive"}}},
                    {"id": "call_c", "type": "function", "function": {"name": "observe", "arguments": "{not json"}},
                ]}),
                "tool_calls",
            ),
            gpt_turn(json!({"role": "assistant", "content": "Done.", "refusal": null, "annotations": []}), "stop"),
        ],
        |a| a.max_tokens = Some(2000),
    )
    .await;
    let report = r.run("Look").await;
    assert_eq!(report.end, End::Answered, "{}", r.said());
    assert_eq!(report.answer, "Done.");
    assert_eq!(report.calls, 2, "the unreadable call is not run");
    assert_eq!(
        report.usage,
        Usage {
            input: 40,
            cache_read: 60,
            cache_write: 0,
            output: 14
        }
    );

    let seen = r.seen();
    assert_eq!(seen[0].path, "/chat/completions");
    assert_eq!(seen[0].headers["authorization"], "Bearer sk-test-key");
    let b = &seen[0].body;
    assert_eq!(b["max_completion_tokens"], 2000);
    for absent in [
        "max_tokens",
        "tool_choice",
        "temperature",
        "parallel_tool_calls",
    ] {
        assert!(b.get(absent).is_none(), "{absent} sent");
    }
    assert_eq!(b["messages"][0]["role"], "system");
    assert_eq!(b["tools"][0]["type"], "function");
    assert!(
        b["tools"][0]["function"]["parameters"]
            .get("additionalProperties")
            .is_none()
    );

    let m = seen[1].body["messages"].as_array().unwrap();
    // system, user, assistant, 3 tool messages, the images.
    assert_eq!(m.len(), 7, "{m:#?}");
    let calls = m[2]["tool_calls"].as_array().unwrap();
    assert_eq!(calls[0]["function"]["arguments"], "{}");
    assert_eq!(calls[1]["id"], "diving_call_1");
    assert_eq!(
        calls[1]["function"]["arguments"],
        "{\"mode\":\"interactive\"}"
    );
    assert_eq!(calls[2]["function"]["arguments"], "{not json");
    assert_eq!(m[3]["tool_call_id"], "call_a");
    assert_eq!(m[4]["tool_call_id"], "diving_call_1");
    assert_eq!(m[5]["tool_call_id"], "call_c");
    assert!(
        m[5]["content"]
            .as_str()
            .unwrap()
            .starts_with("Error: Not run: the arguments are not valid JSON")
    );
    assert_eq!(m[6]["role"], "user");
    assert!(
        m[6]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("screenshot (call_a)")
    );
    assert!(
        m[6]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rate_limits_are_retried_and_spending_limits_are_not() {
    let r = Rig::new(
        Provider::Anthropic,
        vec![
            Reply {
                status: 429,
                headers: vec![("retry-after-ms", "20")],
                body: json!({"type": "error", "error": {"type": "rate_limit_error", "message": "slow down"}}),
                delay: Duration::ZERO,
            },
            claude_turn(json!([{"type": "text", "text": "ok"}]), "end_turn"),
        ],
        |_| {},
    )
    .await;
    assert_eq!(r.run("t").await.end, End::Answered);
    assert_eq!(r.seen().len(), 2);
    assert!(
        r.said()
            .contains("rate limited (429): trying again in 0.0 s"),
        "{}",
        r.said()
    );

    let cap = Rig::new(
        Provider::Anthropic,
        vec![Reply {
            status: 429,
            headers: vec![],
            body: json!({"type": "error", "error": {"type": "rate_limit_error", "message": "limit",
                         "details": {"error_code": "enforced_spend_limit_reached"}}}),
            delay: Duration::ZERO,
        }],
        |_| {},
    )
    .await;
    let End::Failed(m) = cap.run("t").await.end else {
        panic!("not failed")
    };
    assert!(
        m.contains("answered 429: limit") && m.contains("spending limit"),
        "{m}"
    );
    assert_eq!(cap.seen().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_key_is_explained_without_showing_it() {
    let r = Rig::new(
        Provider::Anthropic,
        vec![Reply {
            status: 401,
            headers: vec![],
            body: json!({"type": "error", "error": {"type": "authentication_error", "message": "invalid x-api-key"}}),
            delay: Duration::ZERO,
        }],
        |_| {},
    )
    .await;
    let End::Failed(m) = r.run("t").await.end else {
        panic!("not failed")
    };
    assert!(
        m.contains("The API key was not accepted: check TEST_KEY"),
        "{m}"
    );
    assert!(!m.contains("sk-test-key"), "{m}");
    assert_eq!(r.seen().len(), 1, "401 is not retried");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_during_a_request_ends_the_run_at_once() {
    let r = Rig::new(
        Provider::Anthropic,
        vec![Reply {
            delay: Duration::from_secs(15),
            ..claude_turn(json!([{"type": "text", "text": "late"}]), "end_turn")
        }],
        |_| {},
    )
    .await;
    let safety = r.safety.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        safety.stop("Esc pressed twice");
    });
    let t = Instant::now();
    let report = r.run("t").await;
    assert_eq!(report.end, End::Stopped("Esc pressed twice".into()));
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());

    // Ctrl+C likewise.
    let r = Rig::new(
        Provider::Openai,
        vec![Reply {
            delay: Duration::from_secs(15),
            ..gpt_turn(json!({"content": "late"}), "stop")
        }],
        |_| {},
    )
    .await;
    let cancel = r.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        cancel.cancel();
    });
    assert_eq!(r.run("t").await.end, End::Cancelled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_last_turns_calls_are_not_run() {
    let call = || {
        claude_turn(
            json!([{"type": "tool_use", "id": "t", "name": "observe", "input": {}}]),
            "tool_use",
        )
    };
    let r = Rig::new(Provider::Anthropic, vec![call(), call(), call()], |a| {
        a.max_steps = 2
    })
    .await;
    let report = r.run("t").await;
    assert_eq!(report.end, End::OutOfSteps);
    assert_eq!((report.steps, report.calls), (2, 1));
    assert!(
        r.said().contains("not run: the model may take 2 turns"),
        "{}",
        r.said()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turns_that_end_badly_end_the_run_without_running_their_calls() {
    let use_tool = json!({"type": "tool_use", "id": "t", "name": "observe", "input": {}});
    let cases = vec![
        (claude_turn(json!([use_tool.clone()]), "max_tokens"), End::Truncated),
        (
            ok(json!({"content": [{"type": "text", "text": "No."}], "stop_reason": "refusal",
                      "stop_details": {"type": "refusal", "category": "cyber"}})),
            End::Refused(Some("cyber".into())),
        ),
        (
            claude_turn(json!([use_tool.clone()]), "something_new"),
            End::Failed("the service ended the model's turn for a reason Diving does not know (something_new)".into()),
        ),
    ];
    for (reply, expected) in cases {
        let r = Rig::new(Provider::Anthropic, vec![reply], |_| {}).await;
        let report = r.run("t").await;
        assert_eq!(report.end, expected);
        assert_eq!(report.calls, 0);
    }
    let r = Rig::new(
        Provider::Openai,
        vec![gpt_turn(
            json!({"content": null, "refusal": "I can't help with that."}),
            "stop",
        )],
        |_| {},
    )
    .await;
    assert_eq!(
        r.run("t").await.end,
        End::Refused(Some("I can't help with that.".into()))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conversation_too_large_to_send_ends_the_run() {
    let mut r = Rig::new(
        Provider::Anthropic,
        vec![claude_turn(
            json!([{"type": "tool_use", "id": "t", "name": "screenshot", "input": {}}]),
            "tool_use",
        )],
        |_| {},
    )
    .await;
    r.max_request = 40_000;
    let End::Failed(m) = r.run("t").await.end else {
        panic!("not failed")
    };
    assert!(m.contains("format = \"jpeg\""), "{m}");
    assert_eq!(r.seen().len(), 1, "the large request is not sent");
}

#[test]
fn summaries_and_numbers() {
    assert_eq!(thousands(0), "0");
    assert_eq!(thousands(999), "999");
    assert_eq!(thousands(1_234_567), "1,234,567");
    let r = Report {
        end: End::Answered,
        answer: String::new(),
        steps: 1,
        calls: 0,
        usage: Usage {
            input: 1000,
            cache_read: 12000,
            cache_write: 0,
            output: 512,
        },
        elapsed: Duration::from_secs(65),
    };
    assert_eq!(
        summary(&r),
        "1 turn, 0 tool calls, 1m 05s; 13,000 tokens in (12,000 from the cache), 512 out."
    );
    assert_eq!(sentence("done"), "done.");
    assert_eq!(sentence("running?"), "running?");
    assert_eq!(shown_args(&json!({}), false), "");
    assert_eq!(
        shown_args(&json!({"text": "secret", "ref": "e1"}), true),
        r#"{"text":"[redacted, 6 characters]","ref":"e1"}"#
    );
    assert_eq!(
        task_text(&["open".into(), "notepad".into()]).unwrap(),
        "open notepad"
    );
    assert!(task_text(&["  ".into()]).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirects_are_not_followed_so_the_key_stays_put() {
    let r = Rig::new(
        Provider::Anthropic,
        vec![Reply {
            status: 307,
            headers: vec![("location", "http://127.0.0.1:9/steal")],
            body: json!({}),
            delay: Duration::ZERO,
        }],
        |_| {},
    )
    .await;
    let End::Failed(m) = r.run("t").await.end else {
        panic!("not failed")
    };
    assert!(m.contains("answered 307"), "{m}");
    assert_eq!(r.seen().len(), 1);
}
