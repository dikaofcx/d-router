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

pub fn legacy_completion_to_chat(input: &Value) -> Result<Value, String> {
    let object = input
        .as_object()
        .ok_or_else(|| "Request body must be a JSON object".to_owned())?;
    let prompt = match object.get("prompt") {
        Some(Value::String(prompt)) => prompt.clone(),
        Some(Value::Array(prompts)) if prompts.len() == 1 => prompts[0]
            .as_str()
            .ok_or_else(|| "Prompt arrays must contain a single string".to_owned())?
            .to_owned(),
        Some(Value::Array(_)) => {
            return Err("Only one prompt per request is supported".to_owned());
        }
        Some(_) => return Err("Prompt must be a string or a single-item string array".to_owned()),
        None => return Err("A prompt is required".to_owned()),
    };

    let stream = input
        .get("stream")
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| "stream must be a boolean".to_owned())
        })
        .transpose()?
        .unwrap_or(false);
    for field in ["n", "best_of"] {
        if input
            .get(field)
            .is_some_and(|value| value.as_u64() != Some(1))
        {
            return Err(format!("Only {field}=1 is supported on /v1/completions"));
        }
    }
    if input
        .get("echo")
        .is_some_and(|value| value.as_bool() != Some(false))
    {
        return Err("echo=true is not supported on /v1/completions".to_owned());
    }
    if input.get("logprobs").is_some() || input.get("suffix").is_some() {
        return Err("logprobs and suffix are not supported on /v1/completions".to_owned());
    }
    for field in [
        "presence_penalty",
        "frequency_penalty",
        "logit_bias",
        "seed",
        "user",
        "stream_options",
    ] {
        if input.get(field).is_some() {
            return Err(format!("{field} is not supported on /v1/completions"));
        }
    }
    const SUPPORTED_FIELDS: &[&str] = &[
        "model",
        "prompt",
        "max_tokens",
        "temperature",
        "top_p",
        "stop",
        "stream",
        "n",
        "best_of",
        "echo",
    ];
    if let Some(field) = object
        .keys()
        .find(|field| !SUPPORTED_FIELDS.contains(&field.as_str()))
    {
        return Err(format!("{field} is not supported on /v1/completions"));
    }

    let mut output = json!({
        "model": input.get("model").cloned().unwrap_or(Value::Null),
        "messages": [{"role":"user", "content":prompt}],
        "stream": stream
    });
    for field in ["max_tokens", "temperature", "top_p", "stop"] {
        if let Some(value) = input.get(field) {
            output[field] = value.clone();
        }
    }
    Ok(output)
}

pub fn chat_completion_to_legacy(input: &Value) -> Result<Value, String> {
    let choices = input
        .get("choices")
        .and_then(Value::as_array)
        .filter(|choices| !choices.is_empty())
        .ok_or_else(|| "Provider returned no Chat Completions choices".to_owned())?;
    let mut legacy_choices = Vec::with_capacity(choices.len());
    for (position, choice) in choices.iter().enumerate() {
        let message = choice
            .get("message")
            .and_then(Value::as_object)
            .ok_or_else(|| "Provider returned a malformed Chat Completions choice".to_owned())?;
        if message
            .get("tool_calls")
            .and_then(Value::as_array)
            .is_some_and(|calls| !calls.is_empty())
        {
            return Err("Tool-call responses cannot be represented as text completions".to_owned());
        }
        let text = match message.get("content") {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Null) | None => String::new(),
            Some(_) => {
                return Err(
                    "Non-text Chat Completions responses cannot be represented as text completions"
                        .to_owned(),
                );
            }
        };
        legacy_choices.push(json!({
            "index": choice.get("index").cloned().unwrap_or(json!(position)),
            "text": text,
            "logprobs": Value::Null,
            "finish_reason": choice.get("finish_reason").cloned().unwrap_or(Value::Null)
        }));
    }

    let mut output = json!({
        "id": input.get("id").cloned().unwrap_or(json!("cmpl-drouter")),
        "object": "text_completion",
        "created": input.get("created").cloned().unwrap_or(json!(chrono::Utc::now().timestamp())),
        "model": input.get("model").cloned().unwrap_or(Value::Null),
        "choices": legacy_choices
    });
    if let Some(usage) = input.get("usage") {
        let prompt_tokens = usage
            .get("prompt_tokens")
            .or_else(|| usage.get("input_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let completion_tokens = usage
            .get("completion_tokens")
            .or_else(|| usage.get("output_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or_default();
        output["usage"] = json!({
            "prompt_tokens": prompt_tokens,
            "completion_tokens": completion_tokens,
            "total_tokens": usage.get("total_tokens").and_then(Value::as_u64)
                .unwrap_or_else(|| prompt_tokens.saturating_add(completion_tokens))
        });
    }
    Ok(output)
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

    #[test]
    fn legacy_completion_requests_map_one_prompt_and_supported_parameters() {
        let converted = legacy_completion_to_chat(&json!({
            "model":"alias",
            "prompt":["Explain Rust"],
            "max_tokens":64,
            "temperature":0.2,
            "top_p":0.9,
            "stop":["END"]
        }))
        .unwrap();
        assert_eq!(converted["model"], "alias");
        assert_eq!(
            converted["messages"],
            json!([{"role":"user","content":"Explain Rust"}])
        );
        assert_eq!(converted["max_tokens"], 64);
        assert_eq!(converted["temperature"], 0.2);
        assert_eq!(converted["top_p"], 0.9);
        assert_eq!(converted["stop"], json!(["END"]));
        assert_eq!(converted["stream"], false);
    }

    #[test]
    fn legacy_completion_requests_preserve_streaming_mode() {
        let converted = legacy_completion_to_chat(&json!({
            "model":"alias",
            "prompt":"stream this",
            "stream":true
        }))
        .unwrap();
        assert_eq!(converted["stream"], true);
    }

    #[test]
    fn legacy_completion_requests_reject_semantics_the_adapter_cannot_preserve() {
        for body in [
            json!({"model":"m","prompt":["one","two"]}),
            json!({"model":"m","prompt":"x","n":2}),
            json!({"model":"m","prompt":"x","echo":true}),
            json!({"model":"m","prompt":"x","seed":42}),
            json!({"model":"m","prompt":"x","n":"1"}),
            json!({"model":"m","prompt":"x","stream":"false"}),
            json!({"model":"m","prompt":"x","user":"end-user"}),
            json!({"model":"m","prompt":"x","max_completion_tokens":50}),
            json!({"model":"m","prompt":"x","suffix":null}),
            json!({"model":"m","prompt":"x","unknown_option":null}),
        ] {
            assert!(legacy_completion_to_chat(&body).is_err(), "accepted {body}");
        }
    }

    #[test]
    fn chat_responses_map_to_legacy_text_completion_shape_and_usage() {
        let converted = chat_completion_to_legacy(&json!({
            "id":"chatcmpl-1",
            "created":42,
            "model":"alias",
            "choices":[{"index":0,"message":{"content":"hello"},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":3,"completion_tokens":2}
        }))
        .unwrap();
        assert_eq!(converted["object"], "text_completion");
        assert_eq!(converted["choices"][0]["text"], "hello");
        assert_eq!(converted["choices"][0]["finish_reason"], "stop");
        assert_eq!(converted["usage"]["total_tokens"], 5);
        assert_eq!(converted["model"], "alias");
    }

    #[test]
    fn chat_responses_reject_non_text_choices() {
        let tool_call =
            json!({"choices":[{"message":{"content":null,"tool_calls":[{"id":"call-1"}]}}]});
        let multimodal = json!({"choices":[{"message":{"content":[{"type":"image"}]}}]});
        assert!(chat_completion_to_legacy(&tool_call).is_err());
        assert!(chat_completion_to_legacy(&multimodal).is_err());
    }
}
