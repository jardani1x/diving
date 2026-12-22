//! A conversation over Anthropic's Messages API (`POST /v1/messages`).
//!
//! The request shapes follow the API reference as of `anthropic-version:
//! 2026-10-21`: no sampling parameters (that version rejects them), no
//! `thinking` setting (current models think adaptively), and no forced
//! `tool_choice` (current models reject it). The model's turns go back to
//! it exactly as they came, thinking blocks included, and the history only
//! grows: models that keep their reasoning between turns check that, and
//! prompt caching depends on it.

use base64::Engine as _;
use diving_core::ToolOutput;
use reqwest::header::{ACCEPT, HeaderMap, HeaderValue};
use serde_json::{Map, Value, json};

use super::settings::Settings;
use super::{Call, Chat, Stop, Turn, Usage};

pub const API_VERSION: &str = "2026-10-21";
/// The beta that lets the API run a declined turn again on another model.
pub const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

pub struct Anthropic {
    /// The request without its messages: the same bytes every turn.
    head: Map<String, Value>,
    messages: Vec<Value>,
    usage: Usage,
}

impl Anthropic {
    pub fn new(s: &Settings, system: &str, tools: Vec<Value>, task: &str) -> Anthropic {
        let mut head = Map::new();
        head.insert("model".into(), json!(s.model));
        head.insert(
            "max_tokens".into(),
            json!(
                s.max_tokens
                    .unwrap_or(super::settings::ANTHROPIC_MAX_TOKENS)
            ),
        );
        // The system prompt and the tools never change in a run: cache them.
        head.insert(
            "system".into(),
            json!([{"type": "text", "text": system, "cache_control": {"type": "ephemeral"}}]),
        );
        head.insert("tools".into(), Value::Array(tools));
        // And cache the conversation up to its latest turn.
        head.insert("cache_control".into(), json!({"type": "ephemeral"}));
        if let Some(e) = s.effort {
            head.insert("output_config".into(), json!({"effort": e.as_str()}));
        }
        if s.refusal_fallback {
            head.insert("fallbacks".into(), json!("default"));
        }
        Anthropic {
            head,
            messages: vec![json!({"role": "user", "content": task})],
            usage: Usage::default(),
        }
    }

    /// The tools as the API takes them.
    pub fn tools(defs: &[diving_core::tools::ToolDef]) -> Vec<Value> {
        defs.iter()
            .map(
                |d| json!({"name": d.name, "description": d.description, "input_schema": d.schema}),
            )
            .collect()
    }

    /// The request headers (the key is marked sensitive, so it is never
    /// logged by the HTTP stack).
    pub fn headers(s: &Settings) -> Result<HeaderMap, String> {
        let mut h = HeaderMap::new();
        h.insert(ACCEPT, HeaderValue::from_static("application/json"));
        h.insert("anthropic-version", HeaderValue::from_static(API_VERSION));
        if s.refusal_fallback {
            h.insert("anthropic-beta", HeaderValue::from_static(FALLBACK_BETA));
        }
        if let Some(k) = &s.key {
            h.insert("x-api-key", super::sensitive(k.value())?);
        }
        Ok(h)
    }
}

impl Chat for Anthropic {
    fn request(&mut self) -> Vec<u8> {
        super::with_messages(&mut self.head, &mut self.messages)
    }

    fn read(&mut self, answer: Value) -> Result<Turn, String> {
        let Value::Object(mut answer) = answer else {
            return Err("the answer is not a JSON object".into());
        };
        if let Some(e) = answer.get("error") {
            return Err(super::reported_error(e));
        }
        let content = match answer.remove("content") {
            Some(Value::Array(c)) => c,
            _ => return Err("the answer has no content".into()),
        };
        if let Some(u) = answer.get("usage") {
            let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
            self.usage.add(Usage {
                input: n("input_tokens"),
                cache_read: n("cache_read_input_tokens"),
                cache_write: n("cache_creation_input_tokens"),
                output: n("output_tokens"),
            });
        }
        let mut text: Vec<&str> = Vec::new();
        let mut calls = Vec::new();
        for block in &content {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(t) = block.get("text").and_then(Value::as_str)
                        && !t.trim().is_empty()
                    {
                        text.push(t.trim());
                    }
                }
                Some("tool_use") => {
                    let id = block.get("id").and_then(Value::as_str).unwrap_or_default();
                    let name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let args = match block.get("input") {
                        Some(v @ Value::Object(_)) => Ok(v.clone()),
                        None | Some(Value::Null) => Ok(json!({})),
                        Some(_) => Err("the arguments are not a JSON object".to_string()),
                    };
                    calls.push(Call {
                        id: id.to_string(),
                        name: name.to_string(),
                        args,
                    });
                }
                // Thinking, fallback and other blocks only go back as they came.
                _ => {}
            }
        }
        let text = text.join("\n\n");
        let reason = answer
            .get("stop_reason")
            .and_then(Value::as_str)
            .unwrap_or("");
        let stop = match reason {
            "tool_use" if !calls.is_empty() => Stop::Calls,
            "tool_use" | "end_turn" | "stop_sequence" => Stop::Finished,
            "pause_turn" => Stop::Paused,
            "max_tokens" => Stop::Truncated,
            "refusal" => Stop::Refused(
                answer
                    .get("stop_details")
                    .and_then(|d| d.get("category"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
            ),
            "" => Stop::Other("none".into()),
            other => Stop::Other(other.to_string()),
        };
        // The turn goes back exactly as it came (an empty one cannot).
        if !content.is_empty() {
            self.messages
                .push(json!({"role": "assistant", "content": content}));
        }
        Ok(Turn { text, calls, stop })
    }

    fn results(&mut self, done: Vec<(Call, ToolOutput)>) {
        let blocks: Vec<Value> = done
            .into_iter()
            .map(|(call, out)| {
                let mut content = vec![json!({"type": "text", "text": super::result_text(&out)})];
                if let Some(img) = &out.image {
                    content.push(json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": img.mime,
                            "data": base64::engine::general_purpose::STANDARD.encode(&img.data),
                        },
                    }));
                }
                let mut r =
                    json!({"type": "tool_result", "tool_use_id": call.id, "content": content});
                if out.is_error {
                    r["is_error"] = Value::Bool(true);
                }
                r
            })
            .collect();
        if !blocks.is_empty() {
            self.messages
                .push(json!({"role": "user", "content": blocks}));
        }
    }

    fn usage(&self) -> Usage {
        self.usage
    }
}
