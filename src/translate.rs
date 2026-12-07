use serde_json::{Value, json};

fn as_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub fn anthropic_to_openai(input: &Value) -> Value {
    let mut messages = Vec::<Value>::new();
    if let Some(system) = input.get("system")
        && !as_text(system).is_empty()
    {
        messages.push(json!({"role":"system", "content":as_text(system)}));
    }
    if let Some(items) = input.get("messages").and_then(Value::as_array) {
        for item in items {
            let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
            let mut text = Vec::<String>::new();
            let mut calls = Vec::<Value>::new();
            let mut tool_results = Vec::<Value>::new();
            match item.get("content") {
                Some(Value::Array(blocks)) => {
                    for block in blocks {
                        match block.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text" => text.push(block.get("text").and_then(Value::as_str).unwrap_or("").to_owned()),
                        "tool_use" => calls.push(json!({
                            "id": block.get("id").and_then(Value::as_str).unwrap_or("tool_call"),
                            "type":"function",
                            "function":{
                                "name":block.get("name").and_then(Value::as_str).unwrap_or("tool"),
                                "arguments":block.get("input").cloned().unwrap_or_else(|| json!({})).to_string()
                            }
                        })),
                        "tool_result" => tool_results.push(json!({
                            "role":"tool",
                            "tool_call_id":block.get("tool_use_id").and_then(Value::as_str).unwrap_or("tool_call"),
                            "content":block.get("content").map(as_text).unwrap_or_default()
                        })),
                        _ => {}
                    }
                    }
                }
                Some(content) => text.push(as_text(content)),
                None => {}
            }
            let joined = text.join("\n");
            if !joined.is_empty() || !calls.is_empty() {
                let mut message = json!({"role":role, "content": if joined.is_empty() { Value::Null } else { json!(joined) }});
                if !calls.is_empty() {
                    message["tool_calls"] = json!(calls);
                }
                messages.push(message);
            }
            messages.extend(tool_results);
        }
    }
    let tools = input.get("tools").and_then(Value::as_array).map(|tools| tools.iter().map(|tool| json!({
        "type":"function",
        "function":{
            "name":tool.get("name").and_then(Value::as_str).unwrap_or("tool"),
            "description":tool.get("description").cloned().unwrap_or(Value::Null),
            "parameters":tool.get("input_schema").cloned().unwrap_or_else(|| json!({"type":"object","properties":{}}))
        }
    })).collect::<Vec<_>>());
    let mut output = json!({
        "model": input.get("model").and_then(Value::as_str).unwrap_or(""),
        "messages": messages,
        "max_tokens": input.get("max_tokens").cloned().unwrap_or(json!(4096)),
        "stream": input.get("stream").cloned().unwrap_or(json!(false))
    });
    for key in ["temperature", "top_p"] {
        if let Some(value) = input.get(key) {
            output[key] = value.clone();
        }
    }
    if let Some(stop) = input.get("stop_sequences") {
        output["stop"] = stop.clone();
    }
    if let Some(tools) = tools {
        output["tools"] = json!(tools);
    }
    output
}

pub fn openai_to_anthropic_request(input: &Value, model: &str) -> Value {
    let mut system = Vec::<String>::new();
    let mut messages = Vec::<Value>::new();
    if let Some(items) = input.get("messages").and_then(Value::as_array) {
        for item in items {
            let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
            let content = item.get("content").map(as_text).unwrap_or_default();
            match role {
                "system" | "developer" => {
                    if !content.is_empty() {
                        system.push(content);
                    }
                }
                "tool" => {
                    messages.push(json!({"role":"user","content":[{
                        "type":"tool_result",
                        "tool_use_id":item.get("tool_call_id").and_then(Value::as_str).unwrap_or("tool_call"),
                        "content":content
                    }]}));
                }
                "assistant" => {
                    let mut blocks = Vec::<Value>::new();
                    if !content.is_empty() {
                        blocks.push(json!({"type":"text","text":content}));
                    }
                    if let Some(calls) = item.get("tool_calls").and_then(Value::as_array) {
                        for call in calls {
                            let function = call.get("function").unwrap_or(&Value::Null);
                            let args = function
                                .get("arguments")
                                .and_then(Value::as_str)
                                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                                .unwrap_or_else(|| json!({}));
                            blocks.push(json!({
                                "type":"tool_use",
                                "id":call.get("id").and_then(Value::as_str).unwrap_or("tool_call"),
                                "name":function.get("name").and_then(Value::as_str).unwrap_or("tool"),
                                "input":args
                            }));
                        }
                    }
                    messages.push(json!({"role":"assistant","content":blocks}));
                }
                _ => messages.push(json!({"role":"user","content":content})),
            }
        }
    }
    let tools = input.get("tools").and_then(Value::as_array).map(|tools| tools.iter().filter_map(|tool| {
        let function = tool.get("function")?;
        Some(json!({
            "name":function.get("name").cloned().unwrap_or(json!("tool")),
            "description":function.get("description").cloned().unwrap_or(Value::Null),
            "input_schema":function.get("parameters").cloned().unwrap_or_else(|| json!({"type":"object","properties":{}}))
        }))
    }).collect::<Vec<_>>());
    let mut output = json!({
        "model":model,
        "messages":messages,
        "max_tokens":input.get("max_tokens").cloned().unwrap_or(json!(4096))
    });
    if let Some(stream) = input.get("stream") {
        output["stream"] = stream.clone();
    }
    if !system.is_empty() {
        output["system"] = json!(system.join("\n\n"));
    }
    for key in ["temperature", "top_p"] {
        if let Some(value) = input.get(key) {
            output[key] = value.clone();
        }
    }
    if let Some(stop) = input.get("stop") {
        output["stop_sequences"] = stop.clone();
    }
    if let Some(tools) = tools {
        output["tools"] = json!(tools);
    }
    output
}

pub fn anthropic_to_openai_response(input: &Value, public_model: &str) -> Value {
    let mut text = String::new();
    let mut tool_calls = Vec::<Value>::new();
    if let Some(content) = input.get("content").and_then(Value::as_array) {
        for (i, block) in content.iter().enumerate() {
            match block.get("type").and_then(Value::as_str).unwrap_or("") {
                "text" => text.push_str(block.get("text").and_then(Value::as_str).unwrap_or("")),
                "tool_use" => tool_calls.push(json!({
                    "id":block.get("id").and_then(Value::as_str).unwrap_or("tool_call"),
                    "type":"function",
                    "function":{
                        "name":block.get("name").and_then(Value::as_str).unwrap_or("tool"),
                        "arguments":block.get("input").cloned().unwrap_or_else(|| json!({})).to_string()
                    },
                    "index":i
                })),
                _ => {}
            }
        }
    }
    let reason = match input
        .get("stop_reason")
        .and_then(Value::as_str)
        .unwrap_or("end_turn")
    {
        "max_tokens" => "length",
        "tool_use" => "tool_calls",
        _ => "stop",
    };
    let mut message = json!({"role":"assistant","content":if text.is_empty() { Value::Null } else { json!(text) }});
    if !tool_calls.is_empty() {
        message["tool_calls"] = json!(tool_calls);
    }
    json!({
        "id":input.get("id").cloned().unwrap_or(json!("chatcmpl-drouter")),
        "object":"chat.completion",
        "created":chrono::Utc::now().timestamp(),
        "model":public_model,
        "choices":[{"index":0,"message":message,"finish_reason":reason}],
        "usage":{
            "prompt_tokens":input.pointer("/usage/input_tokens").and_then(Value::as_u64).unwrap_or(0),
            "completion_tokens":input.pointer("/usage/output_tokens").and_then(Value::as_u64).unwrap_or(0),
            "total_tokens":input.pointer("/usage/input_tokens").and_then(Value::as_u64).unwrap_or(0)
                + input.pointer("/usage/output_tokens").and_then(Value::as_u64).unwrap_or(0)
        }
    })
}

pub fn openai_to_anthropic_response(input: &Value, public_model: &str) -> Value {
    let choice = input.pointer("/choices/0").unwrap_or(&Value::Null);
    let message = choice.get("message").unwrap_or(&Value::Null);
    let mut content = Vec::<Value>::new();
    if let Some(text) = message.get("content").and_then(Value::as_str)
        && !text.is_empty()
    {
        content.push(json!({"type":"text","text":text}));
    }
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            let function = call.get("function").unwrap_or(&Value::Null);
            let input_value = function
                .get("arguments")
                .and_then(Value::as_str)
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or_else(|| json!({}));
            content.push(json!({
                "type":"tool_use",
                "id":call.get("id").and_then(Value::as_str).unwrap_or("tool_call"),
                "name":function.get("name").and_then(Value::as_str).unwrap_or("tool"),
                "input":input_value
            }));
        }
    }
    let reason = match choice
        .get("finish_reason")
        .and_then(Value::as_str)
        .unwrap_or("stop")
    {
        "length" => "max_tokens",
        "tool_calls" => "tool_use",
        _ => "end_turn",
    };
    json!({
        "id":input.get("id").cloned().unwrap_or(json!("msg_drouter")),
        "type":"message",
        "role":"assistant",
        "model":public_model,
        "content":content,
        "stop_reason":reason,
        "stop_sequence":Value::Null,
        "usage":{
            "input_tokens":input.pointer("/usage/prompt_tokens").and_then(Value::as_u64).unwrap_or(0),
            "output_tokens":input.pointer("/usage/completion_tokens").and_then(Value::as_u64).unwrap_or(0)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_anthropic_messages_and_tools_to_openai_shape() {
        let source = json!({
            "model":"sonnet",
            "system":"Be concise",
            "messages":[{"role":"assistant","content":[{"type":"tool_use","id":"call_1","name":"read","input":{"path":"a.rs"}}]}],
            "tools":[{"name":"read","description":"Read a file","input_schema":{"type":"object"}}],
            "max_tokens":500,
            "stream":true
        });
        let converted = anthropic_to_openai(&source);
        assert_eq!(converted["messages"][0]["role"], "system");
        assert_eq!(
            converted["messages"][1]["tool_calls"][0]["function"]["name"],
            "read"
        );
        assert_eq!(converted["tools"][0]["function"]["name"], "read");
        assert_eq!(converted["max_tokens"], 500);
        assert!(converted["stream"].as_bool().unwrap());
    }

    #[test]
    fn maps_openai_tool_response_back_to_anthropic() {
        let source = json!({"id":"x","choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","tool_calls":[{"id":"c1","function":{"name":"read","arguments":"{\"path\":\"a\"}"}}]}}],"usage":{"prompt_tokens":4,"completion_tokens":2}});
        let converted = openai_to_anthropic_response(&source, "alias");
        assert_eq!(converted["content"][0]["type"], "tool_use");
        assert_eq!(converted["stop_reason"], "tool_use");
        assert_eq!(converted["model"], "alias");
    }

    #[test]
    fn openai_request_conversion_preserves_stream_flag() {
        let source = json!({"messages":[{"role":"user","content":"hello"}],"stream":true});
        let converted = openai_to_anthropic_request(&source, "upstream-model");
        assert!(converted["stream"].as_bool().unwrap());
    }
}
