use serde_json::{Map, Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

/// Convert the supported text and function-tool subset of OpenAI Chat Completions into Ollama `/api/chat`.
pub fn openai_chat_request_to_ollama(body: &Value, model: &str) -> Result<Value, String> {
    if !body.is_object() {
        return Err("Chat request must be a JSON object".to_owned());
    }
    for (field, value) in body.as_object().unwrap() {
        if !matches!(
            field.as_str(),
            "model"
                | "messages"
                | "stream"
                | "temperature"
                | "top_p"
                | "max_tokens"
                | "max_completion_tokens"
                | "seed"
                | "stop"
                | "n"
                | "parallel_tool_calls"
                | "presence_penalty"
                | "frequency_penalty"
                | "tools"
                | "tool_choice"
                | "functions"
                | "function_call"
                | "response_format"
                | "logit_bias"
                | "audio"
                | "modalities"
        ) && !value.is_null()
        {
            return Err(format!("Ollama adapter does not support `{field}` yet"));
        }
    }
    if model.trim().is_empty() {
        return Err("Ollama model mapping cannot be empty".to_owned());
    }
    for field in [
        "functions",
        "function_call",
        "response_format",
        "logit_bias",
        "audio",
        "modalities",
    ] {
        if body.get(field).is_some_and(|value| !value.is_null()) {
            return Err(format!("Ollama adapter does not support `{field}` yet"));
        }
    }
    if body
        .get("parallel_tool_calls")
        .is_some_and(|value| !value.is_null() && value.as_bool().is_none())
    {
        return Err("`parallel_tool_calls` must be a boolean".to_owned());
    }
    if body.get("n").is_some_and(|value| value.as_u64() != Some(1)) {
        return Err("Ollama adapter supports exactly one completion (`n: 1`)".to_owned());
    }
    for field in ["presence_penalty", "frequency_penalty"] {
        if let Some(value) = body.get(field) {
            if value.as_f64().is_none() {
                return Err(format!("`{field}` must be a number"));
            }
            if value.as_f64() != Some(0.0) {
                return Err(format!(
                    "Ollama adapter does not support non-zero `{field}`"
                ));
            }
        }
    }

    let stream = match body.get("stream") {
        Some(value) => value
            .as_bool()
            .ok_or_else(|| "`stream` must be a boolean".to_owned())?,
        None => false,
    };
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| "`messages` must be an array".to_owned())?;
    if messages.is_empty() {
        return Err("`messages` must contain at least one message".to_owned());
    }

    let converted = crate::ollama_tools::normalize_messages(messages)?;
    let tools = crate::ollama_tools::normalize_tools(body)?;

    let mut request = Map::new();
    request.insert("model".to_owned(), json!(model));
    request.insert("messages".to_owned(), Value::Array(converted));
    request.insert("stream".to_owned(), json!(stream));
    if let Some(tools) = tools {
        request.insert("tools".to_owned(), tools);
    }

    let mut options = Map::new();
    for (source, target) in [("temperature", "temperature"), ("top_p", "top_p")] {
        if let Some(value) = body.get(source) {
            if !value.is_number() {
                return Err(format!("`{source}` must be a number"));
            }
            options.insert(target.to_owned(), value.clone());
        }
    }
    let max_tokens = body
        .get("max_tokens")
        .map(|value| {
            value
                .as_u64()
                .ok_or_else(|| "`max_tokens` must be a non-negative integer".to_owned())
        })
        .transpose()?;
    let max_completion_tokens = body
        .get("max_completion_tokens")
        .map(|value| {
            value
                .as_u64()
                .ok_or_else(|| "`max_completion_tokens` must be a non-negative integer".to_owned())
        })
        .transpose()?;
    if let (Some(max_tokens), Some(max_completion_tokens)) = (max_tokens, max_completion_tokens)
        && max_tokens != max_completion_tokens
    {
        return Err("`max_tokens` and `max_completion_tokens` must match".to_owned());
    }
    if let Some(tokens) = max_completion_tokens.or(max_tokens) {
        options.insert("num_predict".to_owned(), json!(tokens));
    }
    if let Some(value) = body.get("seed") {
        if value.as_i64().is_none() && value.as_u64().is_none() {
            return Err("`seed` must be an integer".to_owned());
        }
        options.insert("seed".to_owned(), value.clone());
    }
    if let Some(value) = body.get("stop") {
        if !(value.is_string()
            || value
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_string)))
        {
            return Err("`stop` must be a string or an array of strings".to_owned());
        }
        options.insert("stop".to_owned(), value.clone());
    }
    if !options.is_empty() {
        request.insert("options".to_owned(), Value::Object(options));
    }
    Ok(Value::Object(request))
}

/// Convert Ollama's non-streaming `/api/chat` response to OpenAI Chat Completions.
#[cfg(test)]
pub fn ollama_response_to_openai(body: &Value, public_model: &str) -> Result<Value, String> {
    ollama_response_to_openai_with_tool_limit(
        body,
        public_model,
        crate::ollama_tools::MAX_TOOL_CALLS,
    )
}

pub fn ollama_response_to_openai_with_tool_limit(
    body: &Value,
    public_model: &str,
    max_tool_calls: usize,
) -> Result<Value, String> {
    if !body.is_object() {
        return Err("Ollama response must be a JSON object".to_owned());
    }
    for (field, value) in body.as_object().unwrap() {
        if !matches!(
            field.as_str(),
            "model"
                | "created_at"
                | "message"
                | "done"
                | "done_reason"
                | "total_duration"
                | "load_duration"
                | "prompt_eval_count"
                | "prompt_eval_cached_count"
                | "prompt_eval_duration"
                | "eval_count"
                | "eval_duration"
                | "context"
        ) && !value.is_null()
        {
            return Err(format!(
                "Ollama response contains unsupported field `{field}`"
            ));
        }
    }
    if body.get("error").is_some() {
        return Err("Ollama returned an application-level error".to_owned());
    }
    if body.get("done").and_then(Value::as_bool) != Some(true) {
        return Err("Ollama returned an incomplete or malformed non-streaming response".to_owned());
    }
    let message = body
        .get("message")
        .and_then(Value::as_object)
        .ok_or_else(|| "Ollama response is missing its assistant message".to_owned())?;
    let content = ollama_assistant_text(message).map_err(str::to_owned)?;
    let mut tool_calls =
        crate::ollama_tools::assistant_tool_calls(message).map_err(str::to_owned)?;
    if tool_calls.len() > max_tool_calls {
        return Err("Ollama returned more tool calls than the request permits".to_owned());
    }
    for (position, tool_call) in tool_calls.iter_mut().enumerate() {
        let index = tool_call
            .get("index")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                format!("Ollama tool call at position {position} has an invalid index")
            })?;
        if index >= max_tool_calls as u64 {
            return Err("Ollama returned a tool call index outside the request limit".to_owned());
        }
        if let Some(object) = tool_call.as_object_mut() {
            object.remove("index");
        }
    }
    let prompt_tokens = ollama_reported_count(body, "prompt_eval_count").map_err(str::to_owned)?;
    let cached_prompt_tokens =
        ollama_reported_count(body, "prompt_eval_cached_count").map_err(str::to_owned)?;
    let completion_tokens = ollama_reported_count(body, "eval_count").map_err(str::to_owned)?;
    validate_cached_prompt_tokens(prompt_tokens, cached_prompt_tokens).map_err(str::to_owned)?;
    let finish_reason = openai_finish_reason(body.get("done_reason")).map_err(str::to_owned)?;
    if finish_reason == "tool_calls" && tool_calls.is_empty() {
        return Err("Ollama reported tool_calls without returning any tool calls".to_owned());
    }
    let finish_reason = if tool_calls.is_empty() {
        finish_reason
    } else {
        "tool_calls"
    };
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default();
    let id = format!("chatcmpl-{}", uuid::Uuid::new_v4().simple());
    let model = if public_model.trim().is_empty() {
        body.get("model")
            .and_then(Value::as_str)
            .unwrap_or("ollama")
    } else {
        public_model
    };
    let mut assistant_message = json!({
        "role":"assistant",
        "content":if tool_calls.is_empty() || !content.is_empty() { json!(content) } else { Value::Null }
    });
    if !tool_calls.is_empty() {
        assistant_message["tool_calls"] = Value::Array(tool_calls);
    }
    let mut response = json!({
        "id": id,
        "object": "chat.completion",
        "created": created,
        "model": model,
        "choices": [{
            "index": 0,
            "message": assistant_message,
            "finish_reason": finish_reason
        }]
    });
    if let Some(usage) =
        openai_usage_from_ollama(prompt_tokens, completion_tokens, cached_prompt_tokens)
    {
        response["usage"] = usage;
    }
    Ok(response)
}

pub fn ollama_assistant_text(message: &Map<String, Value>) -> Result<&str, &'static str> {
    if message.get("role").and_then(Value::as_str) != Some("assistant") {
        return Err("Ollama response message role is not assistant");
    }
    for (field, value) in message {
        let supported = match field.as_str() {
            "role" | "content" => true,
            "thinking" => value.is_null() || value.as_str() == Some(""),
            "tool_calls" => {
                value.is_null() || crate::ollama_tools::ollama_tool_calls_to_openai(value).is_ok()
            }
            "images" => value.is_null() || value.as_array().is_some_and(Vec::is_empty),
            _ => value.is_null(),
        };
        if !supported {
            return Err("Ollama returned a non-text or unsupported assistant message field");
        }
    }
    match message.get("content") {
        Some(Value::String(content)) => Ok(content),
        None | Some(Value::Null)
            if crate::ollama_tools::assistant_tool_calls(message)
                .is_ok_and(|calls| !calls.is_empty()) =>
        {
            Ok("")
        }
        _ => Err("Ollama assistant message content must be a string"),
    }
}

pub fn ollama_reported_count(
    body: &Value,
    field: &'static str,
) -> Result<Option<u64>, &'static str> {
    match body.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or("Ollama token usage count must be a non-negative integer"),
    }
}

pub fn validate_cached_prompt_tokens(
    prompt_tokens: Option<u64>,
    cached_prompt_tokens: Option<u64>,
) -> Result<(), &'static str> {
    if let (Some(prompt_tokens), Some(cached_prompt_tokens)) = (prompt_tokens, cached_prompt_tokens)
        && cached_prompt_tokens > prompt_tokens
    {
        return Err("Ollama cached prompt token count exceeds total prompt token count");
    }
    Ok(())
}

pub fn openai_usage_from_ollama(
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    cached_prompt_tokens: Option<u64>,
) -> Option<Value> {
    let (Some(prompt_tokens), Some(completion_tokens)) = (prompt_tokens, completion_tokens) else {
        return None;
    };
    let mut usage = json!({
        "prompt_tokens": prompt_tokens,
        "completion_tokens": completion_tokens,
        "total_tokens": prompt_tokens.saturating_add(completion_tokens)
    });
    if let Some(cached_prompt_tokens) = cached_prompt_tokens {
        usage["prompt_tokens_details"] = json!({"cached_tokens": cached_prompt_tokens});
    }
    Some(usage)
}

pub fn openai_finish_reason(done_reason: Option<&Value>) -> Result<&'static str, &'static str> {
    match done_reason {
        None | Some(Value::Null) => Ok("stop"),
        Some(Value::String(reason)) => match reason.as_str() {
            "stop" => Ok("stop"),
            "length" => Ok("length"),
            "content_filter" => Ok("content_filter"),
            "tool_calls" => Ok("tool_calls"),
            _ => Err("Ollama returned an unsupported completion finish reason"),
        },
        Some(_) => Err("Ollama done_reason must be a supported string"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_request_maps_text_roles_and_supported_options() {
        let request = openai_chat_request_to_ollama(
            &json!({
                "stream": true,
                "messages": [
                    {"role": "developer", "content": "rules"},
                    {"role": "user", "content": [
                        {"type": "text", "text": "hello"},
                        {"type": "text", "text": "there"}
                    ]}
                ],
                "temperature": 0.2,
                "top_p": 0.9,
                "max_tokens": 64,
                "seed": 7,
                "stop": ["END"]
            }),
            "qwen-local",
        )
        .unwrap();
        assert_eq!(request["model"], "qwen-local");
        assert_eq!(request["stream"], true);
        assert_eq!(request["messages"][0]["role"], "system");
        assert_eq!(request["messages"][1]["content"], "hello\nthere");
        assert_eq!(request["options"]["temperature"], 0.2);
        assert_eq!(request["options"]["top_p"], 0.9);
        assert_eq!(request["options"]["num_predict"], 64);
        assert_eq!(request["options"]["seed"], 7);
        assert_eq!(request["options"]["stop"][0], "END");
    }

    #[test]
    fn request_rejects_features_that_would_be_silently_lost() {
        for request in [
            json!({"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,AA=="}}]}]}),
            json!({"messages":[{"role":"tool","content":"result"}]}),
            json!({"messages":[{"role":"user","content":"x"}],"response_format":{"type":"json_object"}}),
            json!({"messages":[{"role":"user","content":"x"}],"n":2}),
            json!({"messages":[{"role":"user","content":"x"}],"reasoning_effort":"high"}),
            json!({"messages":[{"role":"user","content":"x"}],"thinking":{"type":"adaptive"}}),
        ] {
            assert!(openai_chat_request_to_ollama(&request, "model").is_err());
        }
    }

    #[test]
    fn request_maps_function_tools_and_tool_call_history() {
        let request = openai_chat_request_to_ollama(
            &json!({
                "messages":[
                    {"role":"user","content":"Weather in Paris?"},
                    {"role":"assistant","tool_calls":[{"id":"call-1","type":"function","function":{"name":"get_weather","arguments":"{\"city\":\"Paris\"}"}}]},
                    {"role":"tool","tool_call_id":"call-1","content":"20 C"}
                ],
                "tools":[{"type":"function","function":{"name":"get_weather","description":"Look up weather","parameters":{"type":"object","properties":{"city":{"type":"string"}}}}}],
                "tool_choice":"auto",
                "parallel_tool_calls":false
            }),
            "qwen-local",
        )
        .unwrap();

        assert_eq!(request["tools"][0]["function"]["name"], "get_weather");
        assert_eq!(
            request["messages"][1]["tool_calls"][0]["function"]["index"],
            0
        );
        assert_eq!(
            request["messages"][1]["tool_calls"][0]["function"]["arguments"]["city"],
            "Paris"
        );
        assert_eq!(request["messages"][2]["role"], "tool");
        assert_eq!(request["messages"][2]["tool_name"], "get_weather");
        assert_eq!(request["messages"][2]["content"], "20 C");
        assert!(request.get("tool_choice").is_none());
    }

    #[test]
    fn request_tool_choice_none_omits_tools_and_unsupported_choices_fail_closed() {
        let request = openai_chat_request_to_ollama(
            &json!({
                "messages":[{"role":"user","content":"x"}],
                "tools":[{"type":"function","function":{"name":"lookup","parameters":{"type":"object"}}}],
                "tool_choice":"none"
            }),
            "model",
        )
        .unwrap();
        assert!(request.get("tools").is_none());

        for request in [
            json!({"messages":[{"role":"user","content":"x"}],"tool_choice":"required"}),
            json!({"messages":[{"role":"user","content":"x"}],"tool_choice":{"type":"function","function":{"name":"lookup"}}}),
            json!({"messages":[{"role":"user","content":"x"}],"tools":[{"type":"function","function":{"name":"lookup","strict":true}}]}),
            json!({"messages":[{"role":"assistant","tool_calls":[{"id":"call-1","type":"function","function":{"name":"lookup","arguments":"not-json"}}]}]}),
            json!({"messages":[{"role":"tool","tool_call_id":"missing-call","content":"x"}]}),
        ] {
            assert!(openai_chat_request_to_ollama(&request, "model").is_err());
        }
    }

    #[test]
    fn request_maps_max_completion_tokens_and_rejects_ambiguous_or_unmapped_fields() {
        let request = openai_chat_request_to_ollama(
            &json!({
                "messages":[{"role":"user","content":"x"}],
                "max_completion_tokens":32
            }),
            "model",
        )
        .unwrap();
        assert_eq!(request["options"]["num_predict"], 32);

        for request in [
            json!({"messages":[{"role":"user","content":"x"}],"max_tokens":32,"max_completion_tokens":64}),
            json!({"messages":[{"role":"user","content":"x"}],"max_completion_tokens":"32"}),
            json!({"messages":[{"role":"user","content":"x"}],"stream_options":{"include_usage":false}}),
            json!({"messages":[{"role":"user","content":"x"}],"user":"client-17"}),
            json!({"messages":[{"role":"user","content":"x","name":"person"}]}),
            json!({"messages":[{"role":"user","content":[{"type":"text","text":"x","cache_control":{"type":"ephemeral"}}]}]}),
            json!({"messages":[{"role":"user","content":"x"}],"parallel_tool_calls":"false"}),
        ] {
            assert!(openai_chat_request_to_ollama(&request, "model").is_err());
        }

        let matching_aliases = openai_chat_request_to_ollama(
            &json!({
                "messages":[{"role":"user","content":"x"}],
                "max_tokens":32,
                "max_completion_tokens":32
            }),
            "model",
        )
        .unwrap();
        assert_eq!(matching_aliases["options"]["num_predict"], 32);
    }

    #[test]
    fn response_maps_usage_finish_reason_and_public_model() {
        let response = ollama_response_to_openai(
            &json!({
                "model":"qwen-local",
                "done":true,
                "done_reason":"length",
                "prompt_eval_count":12,
                "eval_count":5,
                "message":{"role":"assistant","content":"hello"}
            }),
            "public-alias",
        )
        .unwrap();
        assert_eq!(response["object"], "chat.completion");
        assert_eq!(response["model"], "public-alias");
        assert_eq!(response["choices"][0]["message"]["content"], "hello");
        assert_eq!(response["choices"][0]["finish_reason"], "length");
        assert_eq!(response["usage"]["prompt_tokens"], 12);
        assert_eq!(response["usage"]["completion_tokens"], 5);
        assert_eq!(response["usage"]["total_tokens"], 17);
    }

    #[test]
    fn response_maps_tool_calls_and_enforces_parallel_tool_limit() {
        let body = json!({
            "done":true,
            "done_reason":"stop",
            "prompt_eval_count":12,
            "eval_count":3,
            "message":{"role":"assistant","content":"","tool_calls":[
                {"type":"function","function":{"index":0,"name":"lookup","arguments":{"city":"Paris"}}}
            ]}
        });
        let response = ollama_response_to_openai(&body, "public-alias").unwrap();
        let call = &response["choices"][0]["message"]["tool_calls"][0];
        assert_eq!(response["choices"][0]["message"]["content"], Value::Null);
        assert_eq!(response["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(call["type"], "function");
        assert_eq!(call["id"], "call_0");
        assert_eq!(call["function"]["name"], "lookup");
        assert_eq!(call["function"]["arguments"], "{\"city\":\"Paris\"}");

        let two_calls = json!({
            "done":true,
            "message":{"role":"assistant","content":"","tool_calls":[
                {"type":"function","function":{"index":0,"name":"one","arguments":{}}},
                {"type":"function","function":{"index":1,"name":"two","arguments":{}}}
            ]}
        });
        assert!(ollama_response_to_openai_with_tool_limit(&two_calls, "m", 1).is_err());
        assert!(ollama_response_to_openai(&two_calls, "m").is_ok());

        let wrong_index = json!({
            "done":true,
            "message":{"role":"assistant","content":"","tool_calls":[
                {"type":"function","function":{"index":1,"name":"one","arguments":{}}}
            ]}
        });
        assert!(ollama_response_to_openai_with_tool_limit(&wrong_index, "m", 1).is_err());
    }

    #[test]
    fn response_preserves_cached_prompt_usage_and_rejects_impossible_counts() {
        let response = ollama_response_to_openai(
            &json!({
                "done":true,
                "prompt_eval_count":12,
                "prompt_eval_cached_count":8,
                "eval_count":5,
                "message":{"role":"assistant","content":"hello"}
            }),
            "m",
        )
        .unwrap();
        assert_eq!(
            response["usage"]["prompt_tokens_details"]["cached_tokens"],
            8
        );

        let invalid = json!({
            "done":true,
            "prompt_eval_count":4,
            "prompt_eval_cached_count":5,
            "eval_count":2,
            "message":{"role":"assistant","content":"hello"}
        });
        assert!(ollama_response_to_openai(&invalid, "m").is_err());
    }

    #[test]
    fn response_rejects_html_missing_message_and_unhandled_modalities() {
        for response in [
            json!("<html>bad gateway</html>"),
            json!({"model":"m","done":true}),
            json!({"model":"m","message":{"role":"assistant","content":"x"}}),
            json!({"done":false,"message":{"role":"assistant","content":"x"}}),
            json!({"done":true,"message":{"role":"user","content":"x"}}),
            json!({"done":true,"done_reason":"unknown","message":{"role":"assistant","content":"x"}}),
            json!({"done":true,"done_reason":7,"message":{"role":"assistant","content":"x"}}),
            json!({"done":true,"prompt_eval_count":"12","message":{"role":"assistant","content":"x"}}),
            json!({"done":true,"message":{"role":"assistant","content":"","thinking":"private"}}),
            json!({"done":true,"message":{"role":"assistant","content":"","tool_calls":[{}]}}),
            json!({"done":true,"message":{"role":"assistant","content":"x","audio":{"data":"..."}}}),
        ] {
            assert!(ollama_response_to_openai(&response, "m").is_err());
        }
    }

    #[test]
    fn response_does_not_claim_missing_usage_counts_are_zero() {
        let response = ollama_response_to_openai(
            &json!({
                "done":true,
                "message":{"role":"assistant","content":"hello"}
            }),
            "m",
        )
        .unwrap();
        assert!(response.get("usage").is_none());
    }
}
