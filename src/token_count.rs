//! Local Anthropic input-token estimate for `/v1/messages/count_tokens`.
//!
//! An exact tokenizer is provider-specific, so this is a deliberately
//! approximate content-length heuristic: roughly four ASCII characters per
//! token and one token per non-ASCII character. It never calls an upstream, so
//! counting works with no provider configured and costs nothing.

use serde_json::Value;

const REQUEST_OVERHEAD_TOKENS: u64 = 3;
const MESSAGE_OVERHEAD_TOKENS: u64 = 4;
const TOOL_OVERHEAD_TOKENS: u64 = 8;
/// Images and documents are not counted from their base64 payload; a typical
/// image costs roughly one thousand tokens on current Anthropic models.
const MEDIA_TOKENS: u64 = 1_000;

pub fn estimate_anthropic_input_tokens(body: &Value) -> u64 {
    let mut tokens = REQUEST_OVERHEAD_TOKENS;
    if let Some(system) = body.get("system") {
        tokens += estimate_content(system);
    }
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        for message in messages {
            tokens += MESSAGE_OVERHEAD_TOKENS;
            if let Some(content) = message.get("content") {
                tokens += estimate_content(content);
            }
        }
    }
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        for tool in tools {
            tokens += TOOL_OVERHEAD_TOKENS;
            if let Some(name) = tool.get("name").and_then(Value::as_str) {
                tokens += estimate_text(name);
            }
            if let Some(description) = tool.get("description").and_then(Value::as_str) {
                tokens += estimate_text(description);
            }
            if let Some(schema) = tool.get("input_schema") {
                tokens += estimate_json(schema);
            }
        }
    }
    tokens
}

fn estimate_content(content: &Value) -> u64 {
    match content {
        Value::String(text) => estimate_text(text),
        Value::Array(blocks) => blocks.iter().map(estimate_block).sum(),
        other => estimate_json(other),
    }
}

fn estimate_block(block: &Value) -> u64 {
    match block.get("type").and_then(Value::as_str) {
        Some("text") => block_text(block, "text"),
        // Clients replay thinking blocks, but not their signature. Redacted
        // thinking is opaque, so counting its base64 payload would be far worse
        // than leaving it out.
        Some("thinking") => block_text(block, "thinking"),
        Some("redacted_thinking") => 0,
        Some("image") => MEDIA_TOKENS,
        // A document with a text or content source is real prompt text; only
        // binary sources deserve the flat media allowance.
        Some("document") => match block.pointer("/source/type").and_then(Value::as_str) {
            Some("text") => block
                .pointer("/source/data")
                .and_then(Value::as_str)
                .map(estimate_text)
                .unwrap_or(0),
            Some("content") => block
                .pointer("/source/content")
                .map(estimate_content)
                .unwrap_or(0),
            _ => MEDIA_TOKENS,
        },
        Some("tool_use") => {
            block_text(block, "name") + block.get("input").map(estimate_json).unwrap_or(0)
        }
        Some("tool_result") => estimate_content(block.get("content").unwrap_or(&Value::Null)),
        _ => estimate_json(block),
    }
}

fn block_text(block: &Value, key: &str) -> u64 {
    block
        .get(key)
        .and_then(Value::as_str)
        .map(estimate_text)
        .unwrap_or(0)
}

fn estimate_json(value: &Value) -> u64 {
    // Null carries no content; serializing it would charge a token for `null`.
    if value.is_null() {
        return 0;
    }
    serde_json::to_string(value)
        .map(|text| estimate_text(&text))
        .unwrap_or(0)
}

/// Rough token count for one piece of text: one token per four ASCII
/// characters (rounded up) and one token per non-ASCII character.
fn estimate_text(text: &str) -> u64 {
    let mut tokens = 0u64;
    let mut ascii_run = 0u64;
    for character in text.chars() {
        if character.is_ascii() {
            ascii_run += 1;
            if ascii_run == 4 {
                tokens += 1;
                ascii_run = 0;
            }
        } else {
            if ascii_run > 0 {
                tokens += 1;
                ascii_run = 0;
            }
            tokens += 1;
        }
    }
    if ascii_run > 0 {
        tokens += 1;
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_estimate_rounds_ascii_up_and_counts_wide_characters_individually() {
        assert_eq!(estimate_text(""), 0);
        assert_eq!(estimate_text("abc"), 1);
        assert_eq!(estimate_text("abcd"), 1);
        assert_eq!(estimate_text("abcde"), 2);
        assert_eq!(estimate_text("日本語"), 3);
        assert_eq!(estimate_text("ab日本"), 3);
    }

    #[test]
    fn counts_system_messages_tools_and_tool_results() {
        let base = json!({"messages":[{"role":"user","content":"hello"}]});
        let tools = json!({
            "model":"claude-sonnet-4.5",
            "system":"You are a helpful coding assistant.",
            "tools":[{
                "name":"read_file",
                "description":"Read a file from disk.",
                "input_schema":{"type":"object","properties":{"path":{"type":"string"}}}
            }],
            "messages":[
                {"role":"user","content":"hello"},
                {"role":"assistant","content":[
                    {"type":"text","text":"checking"},
                    {"type":"tool_use","id":"toolu_1","name":"read_file","input":{"path":"src/main.rs"}}
                ]},
                {"role":"user","content":[
                    {"type":"tool_result","tool_use_id":"toolu_1","content":"fn main() {}"}
                ]}
            ]
        });
        let base_tokens = estimate_anthropic_input_tokens(&base);
        let tool_tokens = estimate_anthropic_input_tokens(&tools);
        assert!(base_tokens > 0);
        assert!(tool_tokens > base_tokens);
        // Tool schemas, the tool name and description, plus the tool call and
        // result must all contribute beyond the two extra messages.
        assert!(tool_tokens - base_tokens > 20);
    }

    #[test]
    fn media_and_redacted_thinking_payloads_are_not_counted_verbatim() {
        let padding = "A".repeat(200_000);
        let body = json!({
            "messages":[
                {"role":"user","content":[
                    {"type":"image","source":{"type":"base64","media_type":"image/png","data":padding}},
                    {"type":"redacted_thinking","data":padding}
                ]}
            ]
        });
        let tokens = estimate_anthropic_input_tokens(&body);
        assert!(tokens >= MEDIA_TOKENS);
        assert!(tokens < MEDIA_TOKENS + 100, "got {tokens}");
    }

    #[test]
    fn text_documents_are_counted_and_redacted_thinking_stays_free() {
        let padding = "A".repeat(100_000);
        let with_redacted = json!({
            "messages":[{"role":"user","content":[
                {"type":"text","text":"hello"},
                {"type":"redacted_thinking","data":padding}
            ]}]
        });
        let without =
            json!({"messages":[{"role":"user","content":[{"type":"text","text":"hello"}]}]});
        assert_eq!(
            estimate_anthropic_input_tokens(&with_redacted),
            estimate_anthropic_input_tokens(&without)
        );

        let document = json!({
            "messages":[{"role":"user","content":[
                {"type":"document","source":{"type":"text","media_type":"text/plain","data":"b".repeat(4_000)}}
            ]}]
        });
        assert!(estimate_anthropic_input_tokens(&document) > 900);
    }

    #[test]
    fn tool_result_string_and_array_content_estimate_the_same() {
        let string = json!({
            "messages":[{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_1","content":"abc"}
            ]}]
        });
        let nested = json!({
            "messages":[{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_1","content":[{"type":"text","text":"abc"}]}
            ]}]
        });
        assert_eq!(
            estimate_anthropic_input_tokens(&string),
            estimate_anthropic_input_tokens(&nested)
        );
    }

    #[test]
    fn estimate_is_monotonic_and_never_panics_on_unknown_shapes() {
        let small = json!({"messages":[{"role":"user","content":"a"}]});
        let large = json!({"messages":[{"role":"user","content":"a".repeat(4_000)}]});
        assert!(estimate_anthropic_input_tokens(&large) > estimate_anthropic_input_tokens(&small));

        let odd = json!({
            "system": [{"type":"text","text":"rules"}, {"type":"unknown","payload":"x"}],
            "messages": [{"role":"user","content": [{"type":"mcp_tool_result","content":"data"}]}],
            "tools": [{"name":"t"}]
        });
        assert!(estimate_anthropic_input_tokens(&odd) > 0);
        assert_eq!(
            estimate_anthropic_input_tokens(&json!({})),
            REQUEST_OVERHEAD_TOKENS
        );
    }
}
