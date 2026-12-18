//! A conversation over OpenAI's Chat Completions API (`POST
//! {base}/chat/completions`), which OpenAI serves and many model servers
//! copy (Ollama, vLLM, llama.cpp, LM Studio and others).
//!
//! The requests use only what such servers commonly accept: no
//! `tool_choice` (Ollama does not take it), no sampling settings, and tool
//! schemas with the common JSON Schema keywords only. Tool messages carry
//! text only, so a call's image follows in a user message of its own.

use base64::Engine as _;
use diving_core::ToolOutput;
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue};
use serde_json::{Map, Value, json};

use super::settings::Settings;
use super::{Call, Chat, Stop, Turn, Usage};

pub struct OpenAi {
    head: Map<String, Value>,
    messages: Vec<Value>,
    usage: Usage,
    /// For calls that come without an id.
    next_id: u32,
}

impl OpenAi {
    pub fn new(s: &Settings, system: &str, tools: Vec<Value>, task: &str) -> OpenAi {
        let mut head = Map::new();
        head.insert("model".into(), json!(s.model));
        head.insert("tools".into(), Value::Array(tools));
        if let Some(n) = s.max_tokens {
            // max_tokens is deprecated, and refused by OpenAI's reasoning models.
            head.insert("max_completion_tokens".into(), json!(n));
        }
        OpenAi {
            head,
            messages: vec![
                json!({"role": "system", "content": system}),
                json!({"role": "user", "content": task}),
            ],
            usage: Usage::default(),
            next_id: 1,
        }
    }

    pub fn tools(defs: &[diving_core::tools::ToolDef]) -> Vec<Value> {
        defs.iter()
            .map(|d| {
                json!({
                    "type": "function",
                    "function": {
                        "name": d.name,
                        "description": d.description,
                        "parameters": plain_schema(&d.schema),
                    },
                })
            })
            .collect()
    }

    pub fn headers(s: &Settings) -> Result<HeaderMap, String> {
        let mut h = HeaderMap::new();
        h.insert(ACCEPT, HeaderValue::from_static("application/json"));
        if let Some(k) = &s.key {
            h.insert(
                AUTHORIZATION,
                super::sensitive(&format!("Bearer {}", k.value()))?,
            );
        }
        Ok(h)
    }
}

/// `schema` with only the keywords every server that takes tools knows.
fn plain_schema(schema: &Value) -> Value {
    const KEEP: [&str; 8] = [
        "type",
        "description",
        "properties",
        "items",
        "required",
        "enum",
        "minimum",
        "maximum",
    ];
    let Value::Object(map) = schema else {
        return schema.clone();
    };
    let mut out = Map::new();
    for (k, v) in map {
        if !KEEP.contains(&k.as_str()) {
            continue;
        }
        let v = match (k.as_str(), v) {
            ("properties", Value::Object(props)) => Value::Object(
                props
                    .iter()
                    .map(|(name, p)| (name.clone(), plain_schema(p)))
                    .collect(),
            ),
            ("items", item) => plain_schema(item),
            _ => v.clone(),
        };
        out.insert(k.clone(), v);
    }
    Value::Object(out)
}

/// The text of a message's `content`: a string, or a list of text parts.
fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    }
}

impl Chat for OpenAi {
    fn request(&mut self) -> Vec<u8> {
        super::with_messages(&mut self.head, &mut self.messages)
    }

    fn read(&mut self, answer: Value) -> Result<Turn, String> {
        if let Some(e) = answer.get("error") {
            return Err(super::reported_error(e));
        }
        if let Some(u) = answer.get("usage") {
            let n = |v: Option<&Value>| v.and_then(Value::as_u64).unwrap_or(0);
            let prompt = n(u.get("prompt_tokens"));
            let cached = n(u.pointer("/prompt_tokens_details/cached_tokens")).min(prompt);
            self.usage.add(Usage {
                input: prompt - cached,
                cache_read: cached,
                cache_write: 0,
                output: n(u.get("completion_tokens")),
            });
        }
        let choice = answer
            .get("choices")
            .and_then(|c| c.get(0))
            .ok_or("the answer has no choices")?;
        let message = choice.get("message").ok_or("the answer has no message")?;
        let finish = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .unwrap_or("");
        let text = content_text(message.get("content"));

        let mut calls = Vec::new();
        let mut echoed = Vec::new();
        for tc in message
            .get("tool_calls")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            let f = tc.get("function").unwrap_or(&Value::Null);
            let name = f.get("name").and_then(Value::as_str).unwrap_or_default();
            let id = match tc.get("id").and_then(Value::as_str) {
                Some(id) if !id.is_empty() => id.to_string(),
                _ => {
                    let id = format!("diving_call_{}", self.next_id);
                    self.next_id += 1;
                    id
                }
            };
            // The arguments are a JSON string; some servers send the object.
            let (args, arguments) = match f.get("arguments") {
                Some(Value::String(s)) if s.trim().is_empty() => (Ok(json!({})), s.clone()),
                Some(Value::String(s)) => (
                    match serde_json::from_str::<Value>(s) {
                        Ok(v @ Value::Object(_)) => Ok(v),
                        Ok(_) => Err("the arguments are not a JSON object".to_string()),
                        Err(e) => Err(format!("the arguments are not valid JSON ({e})")),
                    },
                    s.clone(),
                ),
                Some(v @ Value::Object(_)) => (Ok(v.clone()), v.to_string()),
                None | Some(Value::Null) => (Ok(json!({})), "{}".to_string()),
                Some(v) => (
                    Err("the arguments are not a JSON object".to_string()),
                    v.to_string(),
                ),
            };
            echoed.push(json!({
                "id": id,
                "type": "function",
                "function": {"name": name, "arguments": arguments},
            }));
            calls.push(Call {
                id,
                name: name.to_string(),
                args,
            });
        }

        // The turn as the API takes it back: only the fields every server
        // knows (an answer's extra fields can be refused in a request).
        let mut kept = json!({"role": "assistant", "content": if text.is_empty() { Value::Null } else { json!(text) }});
        if !echoed.is_empty() {
            kept["tool_calls"] = Value::Array(echoed);
        }
        self.messages.push(kept);

        let refusal = message
            .get("refusal")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|r| !r.is_empty());
        let stop = match (finish, refusal) {
            (_, Some(r)) => Stop::Refused(Some(r.to_string())),
            ("length", _) => Stop::Truncated,
            ("content_filter", _) => Stop::Filtered,
            // Servers differ in the finish reason they give with tool calls.
            _ if !calls.is_empty() => Stop::Calls,
            _ => Stop::Finished,
        };
        Ok(Turn { text, calls, stop })
    }

    fn results(&mut self, done: Vec<(Call, ToolOutput)>) {
        let mut images: Vec<Value> = Vec::new();
        let mut captions: Vec<String> = Vec::new();
        for (call, out) in &done {
            let text = super::result_text(out);
            let content = if out.is_error {
                format!("Error: {text}")
            } else {
                text
            };
            self.messages.push(json!({
                "role": "tool",
                "tool_call_id": call.id,
                "content": content,
            }));
            if let Some(img) = &out.image {
                captions.push(format!(
                    "{} ({}): {}x{}",
                    call.name, call.id, img.width, img.height
                ));
                let data = base64::engine::general_purpose::STANDARD.encode(&img.data);
                images.push(json!({
                    "type": "image_url",
                    "image_url": {"url": format!("data:{};base64,{data}", img.mime)},
                }));
            }
        }
        if !images.is_empty() {
            let mut parts = vec![json!({
                "type": "text",
                "text": format!(
                    "The images the tool calls above returned, in order: {}.",
                    captions.join("; ")
                ),
            })];
            parts.extend(images);
            self.messages
                .push(json!({"role": "user", "content": parts}));
        }
    }

    fn usage(&self) -> Usage {
        self.usage
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemas_keep_only_the_common_keywords() {
        let schema = json!({
            "type": "object",
            "properties": {
                "steps": {
                    "type": "array",
                    "description": "Steps.",
                    "items": {
                        "type": "object",
                        "properties": {"tool": {"type": "string", "format": "x"}},
                        "required": ["tool"],
                        "additionalProperties": false,
                    },
                },
                "n": {"type": "integer", "minimum": 1, "maximum": 9, "default": 3},
                "mode": {"type": "string", "enum": ["a", "b"]},
            },
            "required": ["steps"],
            "additionalProperties": false,
        });
        assert_eq!(
            plain_schema(&schema),
            json!({
                "type": "object",
                "properties": {
                    "steps": {
                        "type": "array",
                        "description": "Steps.",
                        "items": {
                            "type": "object",
                            "properties": {"tool": {"type": "string"}},
                            "required": ["tool"],
                        },
                    },
                    "n": {"type": "integer", "minimum": 1, "maximum": 9},
                    "mode": {"type": "string", "enum": ["a", "b"]},
                },
                "required": ["steps"],
            })
        );
        // A property may itself be called "type" or "enum".
        let odd = json!({"type": "object", "properties": {"type": {"type": "string"}}});
        assert_eq!(plain_schema(&odd), odd);
    }

    #[test]
    fn message_text_comes_as_a_string_or_as_parts() {
        assert_eq!(content_text(Some(&json!(" hi "))), "hi");
        assert_eq!(
            content_text(Some(
                &json!([{"type": "text", "text": "a"}, {"type": "x"}, {"text": "b"}])
            )),
            "a\n\nb"
        );
        assert_eq!(content_text(Some(&Value::Null)), "");
        assert_eq!(content_text(None), "");
    }
}
