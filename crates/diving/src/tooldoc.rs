//! `docs/TOOLS.md`, written from the tool definitions themselves (`diving
//! tools --markdown`), so the reference cannot drift from what agents get:
//! a test compares the file with this output.

use std::fmt::Write as _;

use diving_core::tools::{ToolDef, definitions};
use serde_json::Value;

/// The whole reference page.
pub fn markdown() -> String {
    let defs = definitions();
    let mut out = String::from(
        "# Tools\n\n\
         The tools Diving gives agents, as `diving tools` lists them (that \
         command prints the same definitions as JSON, in MCP's form). This \
         page is generated: run `diving tools --markdown > docs/TOOLS.md` \
         after changing a tool.\n\n\
         Every call goes through Diving's policy (docs/CONFIGURATION.md): \
         tools marked *acts* may ask the user first or be refused, and every \
         call is written to the audit log. `x`/`y` arguments are pixels of \
         the agent's latest screenshot unless the tool says otherwise.\n\n\
         | Tool | What it does | Kind |\n|---|---|---|\n",
    );
    for d in &defs {
        let _ = writeln!(
            out,
            "| [`{}`](#{}) | {} | {} |",
            d.name,
            d.name,
            d.title,
            kind(d)
        );
    }
    out.push_str("\n## What agents are told\n\nDiving sends this guide to every agent when it connects (MCP's server instructions):\n\n```text\n");
    out.push_str(diving_core::AGENT_GUIDE.trim_end());
    out.push_str("\n```\n");
    for d in &defs {
        tool(&mut out, d);
    }
    out
}

fn kind(d: &ToolDef) -> &'static str {
    match (d.read_only, d.destructive, d.open_world) {
        (true, _, _) => "looks",
        (false, _, true) => "acts, reaches beyond the desktop",
        (false, true, false) => "acts, may change or delete things",
        (false, false, false) => "acts",
    }
}

fn tool(out: &mut String, d: &ToolDef) {
    let _ = write!(
        out,
        "\n## {}\n\n**{}** ({}).\n\n{}\n",
        d.name,
        d.title,
        kind(d),
        d.description
    );
    let required: Vec<&str> = d.schema["required"]
        .as_array()
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let Some(props) = d.schema["properties"].as_object().filter(|p| !p.is_empty()) else {
        out.push_str("\nNo arguments.\n");
        return;
    };
    out.push_str("\n| Argument | Type | Required | Meaning |\n|---|---|---|---|\n");
    for (name, p) in props {
        let _ = writeln!(
            out,
            "| `{name}` | {} | {} | {} |",
            type_of(p),
            if required.contains(&name.as_str()) {
                "yes"
            } else {
                ""
            },
            cell(&meaning(p))
        );
    }
}

/// The type in words: `string`, `integer 1 to 5000`, `one of: a, b`,
/// `array of string`, `object (x, y, w, h)`.
fn type_of(p: &Value) -> String {
    if let Some(e) = p["enum"].as_array() {
        let names: Vec<String> = e
            .iter()
            .filter_map(Value::as_str)
            .map(|s| format!("`{s}`"))
            .collect();
        return format!("one of {}", names.join(", "));
    }
    let t = p["type"].as_str().unwrap_or("any");
    match t {
        "array" => format!("array of {}", type_of(&p["items"])),
        "object" => match p["properties"].as_object() {
            Some(fields) if !fields.is_empty() => {
                let names: Vec<String> = fields.keys().map(|k| format!("`{k}`")).collect();
                format!("object ({})", names.join(", "))
            }
            _ => "object".into(),
        },
        "integer" | "number" => match (p["minimum"].as_f64(), p["maximum"].as_f64()) {
            (Some(lo), Some(hi)) => format!("{t}, {lo} to {hi}"),
            (Some(lo), None) => format!("{t}, at least {lo}"),
            (None, Some(hi)) => format!("{t}, at most {hi}"),
            (None, None) => t.into(),
        },
        _ => t.into(),
    }
}

/// The description, with an array's item description or an object's fields
/// after it.
fn meaning(p: &Value) -> String {
    let mut s = p["description"].as_str().unwrap_or("").to_string();
    if let Some(fields) = p["properties"]
        .as_object()
        .or_else(|| p["items"]["properties"].as_object())
    {
        for (k, f) in fields {
            if let Some(d) = f["description"].as_str() {
                let _ = write!(s, " `{k}`: {d}");
            }
        }
    }
    s
}

/// Text that is safe in a Markdown table cell.
fn cell(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tools_reference_is_up_to_date() {
        let committed = include_str!("../../../docs/TOOLS.md").replace('\r', "");
        assert!(
            committed == markdown(),
            "docs/TOOLS.md is out of date: run `diving tools --markdown > docs/TOOLS.md`"
        );
    }

    #[test]
    fn every_tool_and_argument_is_on_the_page() {
        let page = markdown();
        for d in definitions() {
            assert!(page.contains(&format!("\n## {}\n", d.name)), "{}", d.name);
            for name in d.schema["properties"].as_object().unwrap().keys() {
                assert!(page.contains(&format!("| `{name}` |")), "{}.{name}", d.name);
            }
        }
    }

    #[test]
    fn types_read_as_words() {
        let t = |v: Value| type_of(&v);
        assert_eq!(
            t(serde_json::json!({"type": "integer", "minimum": 1, "maximum": 5000})),
            "integer, 1 to 5000"
        );
        assert_eq!(
            t(
                serde_json::json!({"type": "array", "items": {"type": "string", "enum": ["a", "b"]}})
            ),
            "array of one of `a`, `b`"
        );
        assert_eq!(cell("a|b\nc"), "a\\|b c");
    }
}
