use crate::images;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub const MAX_RESPONSES_REASONING_BYTES: usize = 64 * 1024;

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

pub fn anthropic_to_openai(input: &Value) -> Result<Value, String> {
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
            let mut content_parts = Vec::<Value>::new();
            let mut has_image = false;
            let mut calls = Vec::<Value>::new();
            let mut tool_results = Vec::<Value>::new();
            match item.get("content") {
                Some(Value::Array(blocks)) => {
                    for block in blocks {
                        match block.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text" => {
                            let value = block.get("text").and_then(Value::as_str).unwrap_or("").to_owned();
                            if !value.is_empty() {
                                content_parts.push(json!({"type":"text","text":value}));
                            }
                            text.push(value);
                        }
                        "image" => {
                            let part = images::anthropic_source_to_openai_part(
                                block.get("source").unwrap_or(&Value::Null),
                            ).map_err(str::to_owned)?;
                            content_parts.push(part);
                            has_image = true;
                        }
                        "tool_use" => calls.push(json!({
                            "id": block.get("id").and_then(Value::as_str).unwrap_or("tool_call"),
                            "type":"function",
                            "function":{
                                "name":block.get("name").and_then(Value::as_str).unwrap_or("tool"),
                                "arguments":block.get("input").cloned().unwrap_or_else(|| json!({})).to_string()
                            }
                        })),
                        "tool_result" => {
                            let content = match block.get("content") {
                                Some(content) => anthropic_content_to_openai(content)?,
                                None => json!(""),
                            };
                            let mut tool_result = json!({
                                "role":"tool",
                                "tool_call_id":block.get("tool_use_id").and_then(Value::as_str).unwrap_or("tool_call"),
                                "content":content
                            });
                            if let Some(is_error) = block.get("is_error") {
                                tool_result["__d_router_internal_tool_error"] = is_error.clone();
                            }
                            tool_results.push(tool_result);
                        }
                        _ => {}
                    }
                    }
                }
                Some(content) => text.push(as_text(content)),
                None => {}
            }
            let joined = text.join("\n");
            if !joined.is_empty() || !calls.is_empty() || has_image {
                let content = if has_image {
                    json!(content_parts)
                } else if joined.is_empty() {
                    Value::Null
                } else {
                    json!(joined)
                };
                let mut message = json!({"role":role, "content":content});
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
    Ok(output)
}

fn anthropic_content_to_openai(content: &Value) -> Result<Value, String> {
    let Some(blocks) = content.as_array() else {
        return Ok(json!(as_text(content)));
    };
    let mut text = Vec::new();
    let mut parts = Vec::new();
    let mut has_image = false;
    for block in blocks {
        match block.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                let value = block.get("text").and_then(Value::as_str).unwrap_or("");
                text.push(value.to_owned());
                parts.push(json!({"type":"text","text":value}));
            }
            "image" => {
                let part = images::anthropic_source_to_openai_part(
                    block.get("source").unwrap_or(&Value::Null),
                )
                .map_err(str::to_owned)?;
                parts.push(part);
                has_image = true;
            }
            _ => {}
        }
    }
    if has_image {
        Ok(json!(parts))
    } else {
        Ok(json!(text.join("\n")))
    }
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

fn openai_tool_choice_to_anthropic(choice: &Value) -> Result<Value, String> {
    match choice {
        Value::String(choice) => match choice.as_str() {
            "auto" | "none" => Ok(json!({"type":choice})),
            "required" => Ok(json!({"type":"any"})),
            _ => Err(
                "tool_choice must be auto, none, required, or a supported tool choice".to_owned(),
            ),
        },
        Value::Object(_) => {
            if choice.get("type").and_then(Value::as_str) == Some("function") {
                let name = choice
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.trim().is_empty())
                    .ok_or_else(|| {
                        "Function tool_choice requires a non-empty function name".to_owned()
                    })?;
                return Ok(json!({"type":"tool","name":name}));
            }
            match choice.get("type").and_then(Value::as_str) {
                Some("auto" | "any" | "none") => Ok(choice.clone()),
                Some("tool")
                    if choice
                        .get("name")
                        .and_then(Value::as_str)
                        .is_some_and(|name| !name.trim().is_empty()) =>
                {
                    Ok(choice.clone())
                }
                _ => Err(
                    "tool_choice must use a supported OpenAI function or Anthropic tool form"
                        .to_owned(),
                ),
            }
        }
        _ => Err("tool_choice must be a string or object".to_owned()),
    }
}

fn anthropic_message_has_tool_boundary(message: &Value) -> bool {
    message
        .get("content")
        .and_then(Value::as_array)
        .is_some_and(|blocks| {
            blocks.iter().any(|block| {
                matches!(
                    block.get("type").and_then(Value::as_str),
                    Some("tool_use" | "tool_result")
                )
            })
        })
}

fn anthropic_content_blocks(content: &Value) -> Option<Vec<Value>> {
    match content {
        Value::Array(blocks) => Some(blocks.clone()),
        Value::String(text) => Some(vec![json!({"type":"text","text":text})]),
        _ => None,
    }
}

fn merge_consecutive_anthropic_messages(messages: Vec<Value>) -> Vec<Value> {
    let mut merged: Vec<Value> = Vec::with_capacity(messages.len());
    for message in messages {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let current_has_tool_result = message
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|blocks| {
                blocks
                    .iter()
                    .any(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"))
            });
        let can_merge = matches!(role.as_str(), "user" | "assistant")
            && !current_has_tool_result
            && merged.last().is_some_and(|previous| {
                previous.get("role").and_then(Value::as_str) == Some(role.as_str())
                    && !anthropic_message_has_tool_boundary(previous)
            });
        if can_merge
            && let Some(previous) = merged.last_mut()
            && let (Some(mut previous_blocks), Some(current_blocks)) = (
                previous.get("content").and_then(anthropic_content_blocks),
                message.get("content").and_then(anthropic_content_blocks),
            )
        {
            previous_blocks.extend(current_blocks);
            previous["content"] = json!(previous_blocks);
            continue;
        }
        merged.push(message);
    }
    merged
}

pub fn openai_to_anthropic_request(input: &Value, model: &str) -> Result<Value, String> {
    let mut system = Vec::<String>::new();
    let mut messages = Vec::<Value>::new();
    let mut used_tool_ids = HashSet::<String>::new();
    let mut call_ids = HashMap::<(usize, usize), String>::new();
    let mut tool_result_ids = HashMap::<usize, String>::new();
    let mut tool_result_batches = HashMap::<usize, Vec<(Option<usize>, String)>>::new();
    if let Some(items) = input.get("messages").and_then(Value::as_array) {
        for (message_index, item) in items.iter().enumerate() {
            if item.get("role").and_then(Value::as_str) != Some("assistant") {
                continue;
            }
            let Some(calls) = item.get("tool_calls").and_then(Value::as_array) else {
                continue;
            };
            let mut following_tool_indices = Vec::<usize>::new();
            for (next_index, next) in items.iter().enumerate().skip(message_index + 1) {
                if next.get("role").and_then(Value::as_str) != Some("tool") {
                    break;
                }
                following_tool_indices.push(next_index);
            }
            let mut call_records = Vec::<(Option<String>, String)>::new();
            for (call_index, call) in calls.iter().enumerate() {
                let function = call.get("function").unwrap_or(&Value::Null);
                let original_id = call
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned);
                let normalized_id = normalize_anthropic_tool_id(
                    original_id.as_deref(),
                    message_index,
                    call_index,
                    function.get("name").and_then(Value::as_str),
                    &mut used_tool_ids,
                );
                call_ids.insert((message_index, call_index), normalized_id.clone());
                call_records.push((original_id, normalized_id));
            }

            let mut unmatched_result_indices = following_tool_indices.clone();
            let mut unmatched_call_ids = Vec::<String>::new();
            for (original_id, normalized_id) in &call_records {
                if let Some(original_id) = original_id {
                    let match_position = unmatched_result_indices.iter().position(|result_index| {
                        items[*result_index]
                            .get("tool_call_id")
                            .and_then(Value::as_str)
                            == Some(original_id.as_str())
                    });
                    if let Some(position) = match_position {
                        let result_index = unmatched_result_indices.remove(position);
                        tool_result_ids.insert(result_index, normalized_id.clone());
                    } else {
                        unmatched_call_ids.push(normalized_id.clone());
                    }
                }
            }
            for (original_id, normalized_id) in &call_records {
                if original_id.is_none() {
                    let match_position = unmatched_result_indices.iter().position(|result_index| {
                        items[*result_index]
                            .get("tool_call_id")
                            .and_then(Value::as_str)
                            .is_none_or(str::is_empty)
                    });
                    if let Some(position) = match_position {
                        let result_index = unmatched_result_indices.remove(position);
                        tool_result_ids.insert(result_index, normalized_id.clone());
                    } else {
                        unmatched_call_ids.push(normalized_id.clone());
                    }
                }
            }

            let unmatched_call_original_ids = unmatched_call_ids
                .iter()
                .filter_map(|normalized_id| {
                    call_records.iter().find_map(|(original_id, candidate_id)| {
                        (candidate_id == normalized_id)
                            .then_some(original_id.as_ref())
                            .flatten()
                            .map(|original_id| (normalized_id.clone(), original_id.clone()))
                    })
                })
                .collect::<HashMap<_, _>>();
            let sanitized_call_candidates = unmatched_call_ids
                .iter()
                .filter_map(|normalized_id| {
                    let original_id = unmatched_call_original_ids.get(normalized_id)?;
                    let sanitized_id = sanitize_anthropic_tool_id(original_id);
                    (sanitized_id == *normalized_id).then(|| (normalized_id.clone(), sanitized_id))
                })
                .collect::<Vec<_>>();
            for (normalized_id, sanitized_id) in sanitized_call_candidates {
                let unique_call = call_records
                    .iter()
                    .filter(|(original_id, _)| {
                        original_id
                            .as_deref()
                            .is_some_and(|id| sanitize_anthropic_tool_id(id) == sanitized_id)
                    })
                    .count()
                    == 1;
                let matching_results = unmatched_result_indices
                    .iter()
                    .copied()
                    .filter(|result_index| {
                        items[*result_index]
                            .get("tool_call_id")
                            .and_then(Value::as_str)
                            == Some(sanitized_id.as_str())
                    })
                    .collect::<Vec<_>>();
                if unique_call && matching_results.len() == 1 {
                    let result_index = matching_results[0];
                    if let Some(position) = unmatched_result_indices
                        .iter()
                        .position(|candidate| *candidate == result_index)
                    {
                        unmatched_result_indices.remove(position);
                        tool_result_ids.insert(result_index, normalized_id.clone());
                        unmatched_call_ids.retain(|candidate| candidate != &normalized_id);
                    }
                }
            }

            let unkeyed_result_indices = unmatched_result_indices
                .iter()
                .copied()
                .filter(|result_index| {
                    items[*result_index]
                        .get("tool_call_id")
                        .and_then(Value::as_str)
                        .is_none_or(str::is_empty)
                })
                .collect::<Vec<_>>();
            if unmatched_call_ids.len() == 1 && unkeyed_result_indices.len() == 1 {
                let result_index = unkeyed_result_indices[0];
                if let Some(position) = unmatched_result_indices
                    .iter()
                    .position(|candidate| *candidate == result_index)
                {
                    unmatched_result_indices.remove(position);
                    if let Some(matched_id) = unmatched_call_ids.pop() {
                        tool_result_ids.insert(result_index, matched_id);
                    }
                }
            }
            if !unmatched_result_indices.is_empty() {
                return Err(
                    "Tool result has no matching assistant tool call in the conversation"
                        .to_owned(),
                );
            }
            let mut result_batch = following_tool_indices
                .iter()
                .filter_map(|result_index| {
                    tool_result_ids
                        .get(result_index)
                        .map(|normalized_id| (Some(*result_index), normalized_id.clone()))
                })
                .collect::<Vec<_>>();
            if items.get(message_index + 1).is_some() {
                result_batch.extend(unmatched_call_ids.into_iter().map(|id| (None, id)));
            }
            if !result_batch.is_empty() {
                tool_result_batches.insert(message_index, result_batch);
            }
        }

        for (message_index, item) in items.iter().enumerate() {
            let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
            let content = match item.get("content") {
                Some(content) => openai_content_to_anthropic(content)?,
                None => json!(""),
            };
            match role {
                "system" | "developer" => {
                    if let Some(text) = content.as_str().filter(|text| !text.is_empty()) {
                        system.push(text.to_owned());
                    } else if content.is_array() {
                        return Err(
                            "Images are not supported in system or developer messages".to_owned()
                        );
                    }
                }
                "tool" => {
                    if !tool_result_ids.contains_key(&message_index) {
                        return Err(
                            "Tool result has no matching assistant tool call in the conversation"
                                .to_owned(),
                        );
                    }
                }
                "assistant" => {
                    let mut blocks = Vec::<Value>::new();
                    match content {
                        Value::String(text) if !text.is_empty() => {
                            blocks.push(json!({"type":"text","text":text}));
                        }
                        Value::Array(parts) => blocks.extend(parts),
                        _ => {}
                    }
                    if let Some(calls) = item.get("tool_calls").and_then(Value::as_array) {
                        for (call_index, call) in calls.iter().enumerate() {
                            let function = call.get("function").unwrap_or(&Value::Null);
                            let normalized_id = call_ids
                                .get(&(message_index, call_index))
                                .ok_or_else(|| "Tool-call ID normalization failed".to_owned())?;
                            blocks.push(json!({
                                "type":"tool_use",
                                "id":normalized_id,
                                "name":function.get("name").and_then(Value::as_str).unwrap_or("tool"),
                                "input":anthropic_tool_arguments(function.get("arguments"))
                            }));
                        }
                    }
                    messages.push(json!({"role":"assistant","content":blocks}));
                    if let Some(results) = tool_result_batches.get(&message_index) {
                        let mut result_blocks = Vec::with_capacity(results.len());
                        for (result_index, normalized_id) in results {
                            let result_content = if let Some(result_index) = result_index {
                                match items[*result_index].get("content") {
                                    Some(content) => openai_content_to_anthropic(content)?,
                                    None => json!(""),
                                }
                            } else {
                                json!("")
                            };
                            result_blocks.push(json!({
                                "type":"tool_result",
                                "tool_use_id":normalized_id,
                                "content":result_content
                            }));
                        }
                        if !result_blocks.is_empty() {
                            messages.push(json!({"role":"user","content":result_blocks}));
                        }
                    }
                }
                _ => messages.push(json!({"role":"user","content":content})),
            }
        }
    }
    let messages = merge_consecutive_anthropic_messages(messages);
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
    let reasoning_fields = anthropic_reasoning_fields(input)?;
    for field in ["thinking", "output_config"] {
        if let Some(value) = reasoning_fields.get(field) {
            output[field] = value.clone();
        }
    }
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
    if let Some(tool_choice) = input.get("tool_choice").filter(|choice| !choice.is_null()) {
        output["tool_choice"] = openai_tool_choice_to_anthropic(tool_choice)?;
    }
    if let Some(tools) = tools {
        output["tools"] = json!(tools);
    }
    Ok(output)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum AnthropicEffortIntent {
    Disabled,
    Adaptive(Option<String>),
}

fn normalize_anthropic_effort(
    value: &Value,
    source: &str,
) -> Result<AnthropicEffortIntent, String> {
    let value = value
        .as_str()
        .ok_or_else(|| format!("{source} must be a string"))?;
    match value {
        "none" | "off" => Ok(AnthropicEffortIntent::Disabled),
        "auto" => Ok(AnthropicEffortIntent::Adaptive(None)),
        "minimal" => Ok(AnthropicEffortIntent::Adaptive(Some("low".to_owned()))),
        "low" | "medium" | "high" | "xhigh" | "max" => {
            Ok(AnthropicEffortIntent::Adaptive(Some(value.to_owned())))
        }
        _ => Err(format!(
            "Unsupported {source} '{value}'; expected none, off, auto, minimal, low, medium, high, xhigh, or max"
        )),
    }
}

fn validate_anthropic_thinking(input: &Value, max_tokens: Option<&Value>) -> Result<Value, String> {
    let object = input
        .as_object()
        .ok_or_else(|| "thinking must be an object".to_owned())?;
    if let Some(field) = object
        .keys()
        .find(|field| !matches!(field.as_str(), "type" | "budget_tokens" | "display"))
    {
        return Err(format!("thinking field '{field}' is not supported"));
    }
    let thinking_type = object
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| "thinking.type must be a string".to_owned())?;
    match thinking_type {
        "adaptive" => {
            if object.contains_key("budget_tokens") {
                return Err("adaptive thinking must not set budget_tokens".to_owned());
            }
            if let Some(display) = object.get("display")
                && !matches!(display.as_str(), Some("omitted" | "summarized"))
            {
                return Err("thinking.display must be omitted or summarized".to_owned());
            }
        }
        "disabled" => {
            if object.len() != 1 {
                return Err("disabled thinking accepts only the type field".to_owned());
            }
        }
        "enabled" => {
            if object.contains_key("display") {
                return Err("manual thinking does not support display".to_owned());
            }
            let budget = object
                .get("budget_tokens")
                .and_then(Value::as_u64)
                .filter(|budget| *budget >= 1_024)
                .ok_or_else(|| {
                    "enabled thinking budget_tokens must be an integer of at least 1024".to_owned()
                })?;
            let max_tokens = match max_tokens {
                Some(value) => value.as_u64().filter(|tokens| *tokens > 0).ok_or_else(|| {
                    "max_tokens must be a positive integer for enabled thinking".to_owned()
                })?,
                None => 4_096,
            };
            if budget >= max_tokens {
                return Err("thinking budget_tokens must be less than max_tokens".to_owned());
            }
        }
        other => {
            return Err(format!(
                "Unsupported thinking.type '{other}'; expected adaptive, disabled, or enabled"
            ));
        }
    }
    Ok(input.clone())
}

fn anthropic_reasoning_fields(input: &Value) -> Result<Value, String> {
    let mut intents = Vec::<AnthropicEffortIntent>::new();
    if let Some(effort) = input.get("reasoning_effort") {
        intents.push(normalize_anthropic_effort(effort, "reasoning_effort")?);
    }
    if let Some(reasoning) = input.get("reasoning") {
        let reasoning = reasoning
            .as_object()
            .ok_or_else(|| "reasoning must be an object".to_owned())?;
        if let Some(field) = reasoning.keys().find(|field| field.as_str() != "effort") {
            return Err(format!("reasoning field '{field}' is not supported"));
        }
        if let Some(effort) = reasoning.get("effort") {
            intents.push(normalize_anthropic_effort(effort, "reasoning.effort")?);
        }
    }

    let mut direct_effort = None::<String>;
    if let Some(output_config) = input.get("output_config") {
        let output_config = output_config
            .as_object()
            .ok_or_else(|| "output_config must be an object".to_owned())?;
        if let Some(field) = output_config
            .keys()
            .find(|field| field.as_str() != "effort")
        {
            return Err(format!("output_config field '{field}' is not supported"));
        }
        if let Some(effort) = output_config.get("effort") {
            let effort = effort
                .as_str()
                .filter(|effort| matches!(*effort, "low" | "medium" | "high" | "xhigh" | "max"))
                .ok_or_else(|| {
                    "output_config.effort must be low, medium, high, xhigh, or max".to_owned()
                })?;
            direct_effort = Some(effort.to_owned());
        }
    }

    let mut output = json!({});
    let explicit_thinking = input
        .get("thinking")
        .map(|thinking| validate_anthropic_thinking(thinking, input.get("max_tokens")))
        .transpose()?;
    if !intents.is_empty() && explicit_thinking.is_some() {
        return Err(
            "Use either reasoning_effort/reasoning.effort or thinking, not both".to_owned(),
        );
    }
    if let Some(thinking) = explicit_thinking {
        output["thinking"] = thinking;
    }

    let intent = intents.first().cloned();
    if intents
        .iter()
        .any(|candidate| Some(candidate) != intent.as_ref())
    {
        return Err("reasoning_effort and reasoning.effort specify conflicting levels".to_owned());
    }
    if let Some(intent) = intent {
        match intent {
            AnthropicEffortIntent::Disabled => {
                if direct_effort.is_some() {
                    return Err("Disabled thinking conflicts with output_config.effort".to_owned());
                }
                output["thinking"] = json!({"type":"disabled"});
            }
            AnthropicEffortIntent::Adaptive(effort) => {
                if let (Some(mapped), Some(direct)) = (effort.as_deref(), direct_effort.as_deref())
                {
                    if mapped != direct {
                        return Err(
                            "reasoning effort conflicts with output_config.effort".to_owned()
                        );
                    }
                } else if effort.is_none() && direct_effort.is_some() {
                    return Err(
                        "reasoning effort 'auto' conflicts with output_config.effort".to_owned(),
                    );
                }
                output["thinking"] = json!({"type":"adaptive"});
                if let Some(effort) = effort.or(direct_effort) {
                    output["output_config"] = json!({"effort":effort});
                }
            }
        }
    } else if let Some(effort) = direct_effort {
        output["output_config"] = json!({"effort":effort});
    }
    Ok(output)
}

fn sanitize_anthropic_tool_id(id: &str) -> String {
    id.chars()
        .filter(|character| {
            character.is_ascii_alphanumeric() || *character == '_' || *character == '-'
        })
        .collect()
}

fn generate_anthropic_tool_id(
    message_index: usize,
    call_index: usize,
    tool_name: Option<&str>,
    used: &mut HashSet<String>,
) -> String {
    let safe_name = tool_name
        .map(sanitize_anthropic_tool_id)
        .filter(|name| !name.is_empty())
        .map(|name| format!("_{name}"))
        .unwrap_or_default();
    let base = format!("call_msg{message_index}_tc{call_index}{safe_name}");
    if used.insert(base.clone()) {
        return base;
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{base}_{suffix}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix = suffix.saturating_add(1);
    }
}

fn normalize_anthropic_tool_id(
    id: Option<&str>,
    message_index: usize,
    call_index: usize,
    tool_name: Option<&str>,
    used: &mut HashSet<String>,
) -> String {
    if let Some(id) = id.filter(|id| !id.is_empty()) {
        let safe_id = sanitize_anthropic_tool_id(id);
        if !safe_id.is_empty() && used.insert(safe_id.clone()) {
            return safe_id;
        }
    }
    generate_anthropic_tool_id(message_index, call_index, tool_name, used)
}

fn anthropic_tool_arguments(arguments: Option<&Value>) -> Value {
    match arguments {
        Some(Value::Object(_)) => arguments.cloned().unwrap_or_else(|| json!({})),
        Some(Value::String(raw)) => serde_json::from_str::<Value>(raw)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({})),
        _ => json!({}),
    }
}

fn openai_content_to_anthropic(content: &Value) -> Result<Value, String> {
    match content {
        Value::String(_) | Value::Null => Ok(content.clone()),
        Value::Array(parts) => {
            let mut text = Vec::new();
            let mut translated = Vec::new();
            let mut has_image = false;
            for part in parts {
                match part.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text" => {
                        let value = part.get("text").and_then(Value::as_str).ok_or_else(|| {
                            "Text content parts require a string text field".to_owned()
                        })?;
                        text.push(value.to_owned());
                        translated.push(json!({"type":"text","text":value}));
                    }
                    "image_url" => {
                        let url = part
                            .pointer("/image_url/url")
                            .and_then(Value::as_str)
                            .ok_or_else(|| {
                                "image_url parts require an image_url.url string".to_owned()
                            })?;
                        let image = images::parse_data_url(url).map_err(str::to_owned)?;
                        translated.push(image.anthropic_block());
                        has_image = true;
                    }
                    other => {
                        return Err(format!(
                            "OpenAI content part type '{other}' is not supported for Anthropic providers"
                        ));
                    }
                }
            }
            if has_image {
                Ok(json!(translated))
            } else {
                Ok(json!(text.join("\n")))
            }
        }
        _ => Err(
            "Message content must be a string or an array of supported text/image parts".to_owned(),
        ),
    }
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

pub fn responses_request_to_chat(input: &Value) -> Result<Value, String> {
    let object = input
        .as_object()
        .ok_or_else(|| "Request body must be a JSON object".to_owned())?;
    const SUPPORTED_FIELDS: &[&str] = &[
        "model",
        "input",
        "instructions",
        "reasoning",
        "tools",
        "tool_choice",
        "max_output_tokens",
        "temperature",
        "top_p",
        "stream",
        "parallel_tool_calls",
        "text",
        "store",
        "user",
    ];
    if let Some(field) = object
        .keys()
        .find(|field| !SUPPORTED_FIELDS.contains(&field.as_str()))
    {
        return Err(format!("{field} is not supported on /v1/responses"));
    }
    let model = object
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.trim().is_empty())
        .ok_or_else(|| "A model name is required".to_owned())?;
    if object.get("store").is_some_and(|value| value != false) {
        return Err("Stored responses are not supported; set store=false".to_owned());
    }

    let mut messages = Vec::new();
    let mut pending_reasoning = String::new();
    let mut pending_encrypted_content: Option<String> = None;
    if let Some(instructions) = object.get("instructions") {
        let instructions = instructions
            .as_str()
            .ok_or_else(|| "instructions must be a string".to_owned())?;
        if !instructions.is_empty() {
            messages.push(json!({"role":"system","content":instructions}));
        }
    }
    let response_input = object
        .get("input")
        .ok_or_else(|| "input is required".to_owned())?;
    match response_input {
        Value::String(text) => messages.push(json!({"role":"user","content":text})),
        Value::Array(items) => {
            for item in items {
                let item_type = item
                    .get("type")
                    .and_then(Value::as_str)
                    .or_else(|| item.get("role").and_then(Value::as_str).map(|_| "message"))
                    .ok_or_else(|| {
                        "Each input item must be a message or function call".to_owned()
                    })?;
                match item_type {
                    "message" => {
                        let role = item
                            .get("role")
                            .and_then(Value::as_str)
                            .ok_or_else(|| "Message input items require a role".to_owned())?;
                        if !matches!(role, "system" | "developer" | "user" | "assistant") {
                            return Err(format!("Message role '{role}' is not supported"));
                        }
                        let content = item
                            .get("content")
                            .ok_or_else(|| "Message input items require content".to_owned())?;
                        let content = responses_text_content(content)?;
                        let mut message = json!({"role":role,"content":content});
                        if role == "assistant" {
                            attach_pending_reasoning(
                                &mut message,
                                &mut pending_reasoning,
                                &mut pending_encrypted_content,
                            );
                        } else {
                            pending_reasoning.clear();
                            pending_encrypted_content = None;
                        }
                        messages.push(message);
                    }
                    "function_call" => {
                        let call_id = item
                            .get("call_id")
                            .and_then(Value::as_str)
                            .filter(|id| !id.is_empty())
                            .ok_or_else(|| "function_call items require call_id".to_owned())?;
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .filter(|name| !name.trim().is_empty())
                            .ok_or_else(|| "function_call items require a name".to_owned())?;
                        let arguments = item
                            .get("arguments")
                            .map(responses_json_string)
                            .transpose()?
                            .unwrap_or_else(|| "{}".to_owned());
                        let mut message = json!({
                            "role":"assistant",
                            "content":Value::Null,
                            "tool_calls":[{
                                "id":call_id,
                                "type":"function",
                                "function":{"name":name,"arguments":arguments}
                            }]
                        });
                        attach_pending_reasoning(
                            &mut message,
                            &mut pending_reasoning,
                            &mut pending_encrypted_content,
                        );
                        messages.push(message);
                    }
                    "function_call_output" => {
                        let call_id = item
                            .get("call_id")
                            .and_then(Value::as_str)
                            .filter(|id| !id.is_empty())
                            .ok_or_else(|| {
                                "function_call_output items require call_id".to_owned()
                            })?;
                        let output = item.get("output").ok_or_else(|| {
                            "function_call_output items require output".to_owned()
                        })?;
                        messages.push(json!({
                            "role":"tool",
                            "tool_call_id":call_id,
                            "content":responses_json_string(output)?
                        }));
                    }
                    "reasoning" => {
                        let text = responses_reasoning_text(item)?;
                        let encrypted = match item.get("encrypted_content") {
                            Some(Value::String(value)) if !value.is_empty() => {
                                if value.len() > MAX_RESPONSES_REASONING_BYTES {
                                    return Err(
                                        "Reasoning encrypted_content exceeds the 64 KiB limit"
                                            .to_owned(),
                                    );
                                }
                                Some(value.clone())
                            }
                            Some(Value::String(_)) | None => None,
                            Some(_) => {
                                return Err(
                                    "reasoning encrypted_content must be a string".to_owned()
                                );
                            }
                        };
                        if text.is_empty() && encrypted.is_none() {
                            return Err(
                                "reasoning items require summary text or encrypted_content"
                                    .to_owned(),
                            );
                        }
                        if !text.is_empty() {
                            let separator_bytes = usize::from(!pending_reasoning.is_empty());
                            if pending_reasoning
                                .len()
                                .saturating_add(text.len())
                                .saturating_add(separator_bytes)
                                > MAX_RESPONSES_REASONING_BYTES
                            {
                                return Err("Reasoning summary exceeds the 64 KiB limit".to_owned());
                            }
                            if separator_bytes > 0 {
                                pending_reasoning.push('\n');
                            }
                            pending_reasoning.push_str(&text);
                        }
                        if encrypted.is_some() {
                            pending_encrypted_content = encrypted;
                        }
                    }
                    other => {
                        return Err(format!("Input item type '{other}' is not supported"));
                    }
                }
            }
        }
        _ => return Err("input must be a string or an array of input items".to_owned()),
    }

    let stream = match object.get("stream") {
        Some(Value::Bool(stream)) => *stream,
        Some(_) => return Err("stream must be a boolean".to_owned()),
        None => false,
    };
    let mut output = json!({"model":model,"messages":messages,"stream":stream});
    if let Some(max_output_tokens) = object.get("max_output_tokens") {
        if !max_output_tokens.as_u64().is_some_and(|tokens| tokens > 0) {
            return Err("max_output_tokens must be a positive integer".to_owned());
        }
        output["max_tokens"] = max_output_tokens.clone();
    }
    if let Some(reasoning) = object.get("reasoning") {
        let reasoning = reasoning
            .as_object()
            .ok_or_else(|| "reasoning must be an object".to_owned())?;
        if let Some(field) = reasoning.keys().find(|field| field.as_str() != "effort") {
            return Err(format!(
                "reasoning field '{field}' is not supported on /v1/responses"
            ));
        }
        if let Some(effort) = reasoning.get("effort") {
            if !effort.as_str().is_some_and(|value| {
                matches!(
                    value,
                    "none"
                        | "off"
                        | "auto"
                        | "minimal"
                        | "low"
                        | "medium"
                        | "high"
                        | "xhigh"
                        | "max"
                )
            }) {
                return Err("reasoning.effort has an unsupported value".to_owned());
            }
            output["reasoning_effort"] = effort.clone();
        }
    }
    for field in ["temperature", "top_p", "parallel_tool_calls", "user"] {
        if let Some(value) = object.get(field) {
            match field {
                "temperature" | "top_p" if !value.is_number() => {
                    return Err(format!("{field} must be a number"));
                }
                "parallel_tool_calls" if !value.is_boolean() => {
                    return Err("parallel_tool_calls must be a boolean".to_owned());
                }
                "user" if !value.is_string() => {
                    return Err("user must be a string".to_owned());
                }
                _ => output[field] = value.clone(),
            }
        }
    }
    if let Some(tools) = object.get("tools") {
        let tools = tools
            .as_array()
            .ok_or_else(|| "tools must be an array".to_owned())?;
        let mut converted = Vec::with_capacity(tools.len());
        for tool in tools {
            if tool.get("type").and_then(Value::as_str) != Some("function") {
                return Err("Only function tools are supported on /v1/responses".to_owned());
            }
            let name = tool
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .ok_or_else(|| "Function tools require a name".to_owned())?;
            let mut function = json!({
                "name":name,
                "parameters":tool.get("parameters").cloned()
                    .unwrap_or_else(|| json!({"type":"object","properties":{}}))
            });
            if let Some(description) = tool.get("description") {
                if !description.is_string() {
                    return Err("Function tool descriptions must be strings".to_owned());
                }
                function["description"] = description.clone();
            }
            if let Some(strict) = tool.get("strict") {
                if !strict.is_boolean() {
                    return Err("Function tool strict must be a boolean".to_owned());
                }
                function["strict"] = strict.clone();
            }
            converted.push(json!({"type":"function","function":function}));
        }
        output["tools"] = json!(converted);
    }
    if let Some(tool_choice) = object.get("tool_choice") {
        output["tool_choice"] = match tool_choice {
            Value::String(choice) if matches!(choice.as_str(), "auto" | "none" | "required") => {
                tool_choice.clone()
            }
            Value::Object(choice)
                if choice.get("type").and_then(Value::as_str) == Some("function") =>
            {
                let name = choice
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.trim().is_empty())
                    .ok_or_else(|| "Function tool_choice requires a name".to_owned())?;
                json!({"type":"function","function":{"name":name}})
            }
            _ => {
                return Err(
                    "tool_choice must be auto, none, required, or a function choice".to_owned(),
                );
            }
        };
    }
    if let Some(text) = object.get("text") {
        let format = text
            .get("format")
            .ok_or_else(|| "text.format is required when text is provided".to_owned())?;
        let format_type = format
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| "text.format.type is required".to_owned())?;
        match format_type {
            "text" => {}
            "json_object" => output["response_format"] = json!({"type":"json_object"}),
            "json_schema" => {
                let name = format
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.trim().is_empty())
                    .ok_or_else(|| "JSON schema format requires a name".to_owned())?;
                let schema = format
                    .get("schema")
                    .filter(|schema| schema.is_object())
                    .ok_or_else(|| "JSON schema format requires an object schema".to_owned())?;
                let mut json_schema = json!({"name":name,"schema":schema});
                if let Some(strict) = format.get("strict") {
                    if !strict.is_boolean() {
                        return Err("JSON schema strict must be a boolean".to_owned());
                    }
                    json_schema["strict"] = strict.clone();
                }
                output["response_format"] = json!({"type":"json_schema","json_schema":json_schema});
            }
            other => return Err(format!("text format '{other}' is not supported")),
        }
    }
    Ok(output)
}

fn attach_pending_reasoning(
    message: &mut Value,
    pending_reasoning: &mut String,
    pending_encrypted_content: &mut Option<String>,
) {
    if !pending_reasoning.is_empty() {
        message["reasoning_content"] = json!(std::mem::take(pending_reasoning));
    }
    if let Some(encrypted_content) = pending_encrypted_content.take() {
        message["encrypted_content"] = json!(encrypted_content);
    }
}

fn responses_reasoning_text(item: &Value) -> Result<String, String> {
    for field in ["summary", "content"] {
        let Some(parts) = item.get(field) else {
            continue;
        };
        let parts = parts
            .as_array()
            .ok_or_else(|| format!("reasoning {field} must be an array"))?;
        let mut text = String::new();
        for part in parts {
            let Some(part_text) = part.get("text") else {
                continue;
            };
            let part_text = part_text
                .as_str()
                .ok_or_else(|| format!("reasoning {field} text must be a string"))?;
            if part_text.is_empty() {
                continue;
            }
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(part_text);
            if text.len() > MAX_RESPONSES_REASONING_BYTES {
                return Err("Reasoning summary exceeds the 64 KiB limit".to_owned());
            }
        }
        if !text.is_empty() {
            return Ok(text);
        }
    }
    Ok(String::new())
}

fn responses_text_content(value: &Value) -> Result<Value, String> {
    match value {
        Value::String(_) => Ok(value.clone()),
        Value::Null => Ok(Value::Null),
        Value::Array(parts) => {
            let mut text = String::new();
            let mut converted = Vec::new();
            let mut has_image = false;
            for part in parts {
                let part_type = part
                    .get("type")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "Text content parts require a type".to_owned())?;
                match part_type {
                    "input_text" | "output_text" => {
                        let part_text =
                            part.get("text").and_then(Value::as_str).ok_or_else(|| {
                                "Text content parts require a string text field".to_owned()
                            })?;
                        text.push_str(part_text);
                        converted.push(json!({"type":"text","text":part_text}));
                    }
                    "input_image" => {
                        let url =
                            part.get("image_url")
                                .and_then(Value::as_str)
                                .ok_or_else(|| {
                                    "input_image requires an image_url data URI or HTTPS URL"
                                        .to_owned()
                                })?;
                        if url.starts_with("data:") {
                            let image = images::parse_data_url(url).map_err(str::to_owned)?;
                            converted.push(image.openai_part());
                        } else {
                            images::validate_remote_image_url(url).map_err(str::to_owned)?;
                            converted.push(json!({
                                "type":"image_url",
                                "image_url":{"url":url}
                            }));
                        }
                        has_image = true;
                    }
                    other => {
                        return Err(format!("Text content part type '{other}' is not supported"));
                    }
                }
            }
            if has_image {
                Ok(json!(converted))
            } else {
                Ok(json!(text))
            }
        }
        _ => Err("Message content must be a string or an array of text parts".to_owned()),
    }
}

fn responses_json_string(value: &Value) -> Result<String, String> {
    match value {
        Value::String(value) => Ok(value.clone()),
        Value::Object(_) | Value::Array(_) | Value::Number(_) | Value::Bool(_) => {
            Ok(value.to_string())
        }
        Value::Null => Ok("null".to_owned()),
    }
}

pub fn chat_completion_to_responses(input: &Value, public_model: &str) -> Result<Value, String> {
    let choice = input
        .pointer("/choices/0")
        .ok_or_else(|| "Provider returned no Chat Completions choice".to_owned())?;
    if input
        .get("choices")
        .and_then(Value::as_array)
        .is_some_and(|choices| choices.len() != 1)
    {
        return Err("Only one choice can be represented by Responses".to_owned());
    }
    let message = choice
        .get("message")
        .and_then(Value::as_object)
        .ok_or_else(|| "Provider returned a malformed Chat Completions choice".to_owned())?;
    let mut output = Vec::new();
    let reasoning = match message.get("reasoning_content") {
        Some(Value::String(text)) => {
            if text.len() > MAX_RESPONSES_REASONING_BYTES {
                return Err("Provider reasoning summary exceeds the 64 KiB limit".to_owned());
            }
            text.as_str()
        }
        Some(Value::Null) | None => "",
        Some(_) => return Err("Provider returned malformed reasoning_content".to_owned()),
    };
    let encrypted_content = match message.get("encrypted_content") {
        Some(Value::String(content)) => {
            if content.len() > MAX_RESPONSES_REASONING_BYTES {
                return Err("Provider encrypted_content exceeds the 64 KiB limit".to_owned());
            }
            Some(content.as_str())
        }
        Some(Value::Null) | None => None,
        Some(_) => return Err("Provider returned malformed encrypted_content".to_owned()),
    };
    if !reasoning.is_empty() || encrypted_content.is_some_and(|content| !content.is_empty()) {
        let mut item = json!({
            "id":format!("rs_{}", response_id_suffix(input)),
            "type":"reasoning",
            "summary":if reasoning.is_empty() { json!([]) } else {
                json!([{"type":"summary_text","text":reasoning}])
            }
        });
        if let Some(encrypted_content) = encrypted_content.filter(|content| !content.is_empty()) {
            item["encrypted_content"] = json!(encrypted_content);
        }
        output.push(item);
    }
    let content = match message.get("content") {
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Null) | None => None,
        Some(_) => {
            return Err(
                "Non-text Chat Completions responses cannot be represented by Responses".to_owned(),
            );
        }
    };
    let calls = message.get("tool_calls").and_then(Value::as_array);
    if let Some(text) = content.as_ref().filter(|text| !text.is_empty()) {
        output.push(json!({
            "id":format!("msg_{}", response_id_suffix(input)),
            "type":"message",
            "role":"assistant",
            "status":"completed",
            "content":[{"type":"output_text","text":text,"annotations":[]}]
        }));
    }
    if let Some(calls) = calls {
        for (index, call) in calls.iter().enumerate() {
            let function = call.get("function").unwrap_or(&Value::Null);
            let name = function
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .ok_or_else(|| "Provider returned a function call without a name".to_owned())?;
            let call_id = call
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("call_{index}"));
            let arguments = match function.get("arguments") {
                Some(Value::String(arguments)) => arguments.clone(),
                Some(value) if !value.is_null() => value.to_string(),
                _ => "{}".to_owned(),
            };
            output.push(json!({
                "id":format!("fc_{call_id}"),
                "type":"function_call",
                "status":"completed",
                "call_id":call_id,
                "name":name,
                "arguments":arguments
            }));
        }
    }
    if output.is_empty() {
        output.push(json!({
            "id":format!("msg_{}", response_id_suffix(input)),
            "type":"message",
            "role":"assistant",
            "status":"completed",
            "content":[{"type":"output_text","text":"","annotations":[]}]
        }));
    }
    let finish_reason = choice
        .get("finish_reason")
        .and_then(Value::as_str)
        .unwrap_or("stop");
    let (status, incomplete_details) = match finish_reason {
        "length" => ("incomplete", json!({"reason":"max_output_tokens"})),
        "content_filter" => ("incomplete", json!({"reason":"content_filter"})),
        "stop" | "tool_calls" | "function_call" => ("completed", Value::Null),
        other => {
            return Err(format!(
                "Provider returned unsupported finish reason '{other}'"
            ));
        }
    };
    let response_id = format!("resp_{}", response_id_suffix(input));
    let usage = input.get("usage").and_then(Value::as_object).map(|usage| {
        let input_tokens = usage
            .get("prompt_tokens")
            .or_else(|| usage.get("input_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let output_tokens = usage
            .get("completion_tokens")
            .or_else(|| usage.get("output_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or_default();
        json!({
            "input_tokens":input_tokens,
            "output_tokens":output_tokens,
            "total_tokens":usage.get("total_tokens").and_then(Value::as_u64)
                .unwrap_or_else(|| input_tokens.saturating_add(output_tokens))
        })
    });
    Ok(json!({
        "id":response_id,
        "object":"response",
        "created_at":input.get("created").and_then(Value::as_i64)
            .unwrap_or_else(|| chrono::Utc::now().timestamp()),
        "status":status,
        "model":public_model,
        "output":output,
        "error":Value::Null,
        "incomplete_details":incomplete_details,
        "usage":usage
    }))
}

fn response_id_suffix(input: &Value) -> String {
    input
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("d-router")
        .strip_prefix("chatcmpl-")
        .unwrap_or_else(|| {
            input
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("d-router")
        })
        .to_owned()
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
        let converted = anthropic_to_openai(&source).unwrap();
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
    fn anthropic_tool_result_error_marker_survives_translation_for_compaction_gate() {
        let converted = anthropic_to_openai(&json!({
            "model":"sonnet",
            "messages":[{"role":"user","content":[{
                "type":"tool_result",
                "tool_use_id":"call-failed",
                "is_error":true,
                "content":"provider returned a failure"
            }]}]
        }))
        .unwrap();

        assert_eq!(converted["messages"][0]["role"], "tool");
        assert_eq!(
            converted["messages"][0]["__d_router_internal_tool_error"],
            true
        );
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
        let converted = openai_to_anthropic_request(&source, "upstream-model").unwrap();
        assert!(converted["stream"].as_bool().unwrap());
    }

    #[test]
    fn openai_anthropic_request_merges_adjacent_turns_but_keeps_tool_boundaries() {
        let converted = openai_to_anthropic_request(
            &json!({
                "messages":[
                    {"role":"user","content":"First part"},
                    {"role":"user","content":[{"type":"text","text":"Second part"}]},
                    {"role":"assistant","content":"Searching"},
                    {"role":"assistant","content":"","tool_calls":[{
                        "id":"call-1","type":"function","function":{"name":"lookup","arguments":"{}"}
                    }]},
                    {"role":"tool","tool_call_id":"call-1","content":"Found it"},
                    {"role":"user","content":"Continue"}
                ]
            }),
            "claude-model",
        )
        .unwrap();
        let messages = converted["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[0]["content"][0]["text"], "First part");
        assert_eq!(messages[0]["content"][1]["text"], "Second part");
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(messages[1]["content"][0]["text"], "Searching");
        assert_eq!(messages[1]["content"][1]["type"], "tool_use");
        assert_eq!(messages[2]["role"], "user");
        assert_eq!(messages[2]["content"][0]["type"], "tool_result");
        assert_eq!(messages[3], json!({"role":"user","content":"Continue"}));
    }

    #[test]
    fn openai_anthropic_request_repairs_tool_use_without_merging_across_its_boundary() {
        let converted = openai_to_anthropic_request(
            &json!({
                "messages":[
                    {"role":"assistant","content":"Calling tool"},
                    {"role":"assistant","content":"After tool", "tool_calls":[{
                        "id":"call-1","type":"function","function":{"name":"lookup","arguments":"{}"}
                    }]},
                    {"role":"assistant","content":"Next assistant turn"}
                ]
            }),
            "claude-model",
        )
        .unwrap();
        let messages = converted["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0]["content"][0]["text"], "Calling tool");
        assert_eq!(messages[0]["content"][1]["text"], "After tool");
        assert_eq!(messages[0]["content"][2]["type"], "tool_use");
        assert_eq!(messages[1]["content"][0]["type"], "tool_result");
        assert_eq!(messages[1]["content"][0]["tool_use_id"], "call-1");
        assert_eq!(messages[1]["content"][0]["content"], "");
        assert_eq!(messages[2]["content"][0]["text"], "Next assistant turn");
    }

    #[test]
    fn openai_anthropic_tool_ids_are_safe_unique_and_results_stay_linked() {
        let converted = openai_to_anthropic_request(
            &json!({
                "messages":[
                    {"role":"assistant","tool_calls":[
                        {"id":"call/one","function":{"name":"lookup","arguments":{"q":"first"}}},
                        {"id":"callone","function":{"name":"lookup","arguments":"{\"q\":\"second\"}"}}
                    ]},
                    {"role":"tool","tool_call_id":"callone","content":"second result"},
                    {"role":"tool","tool_call_id":"call/one","content":"first result"}
                ]
            }),
            "claude-model",
        )
        .unwrap();

        let messages = converted["messages"].as_array().unwrap();
        let first_id = messages[0]["content"][0]["id"].as_str().unwrap();
        let second_id = messages[0]["content"][1]["id"].as_str().unwrap();
        let valid_id = |id: &str| {
            !id.is_empty()
                && id.chars().all(|character| {
                    character.is_ascii_alphanumeric() || character == '_' || character == '-'
                })
        };
        assert!(valid_id(first_id));
        assert!(valid_id(second_id));
        assert_ne!(first_id, second_id);
        assert_eq!(messages[0]["content"][0]["input"], json!({"q":"first"}));
        assert_eq!(messages[0]["content"][1]["input"], json!({"q":"second"}));
        assert_eq!(messages[1]["content"][0]["tool_use_id"], second_id);
        assert_eq!(messages[1]["content"][0]["content"], "second result");
        assert_eq!(messages[1]["content"][1]["tool_use_id"], first_id);
        assert_eq!(messages[1]["content"][1]["content"], "first result");
    }

    #[test]
    fn openai_anthropic_matches_a_unique_sanitized_result_id() {
        let converted = openai_to_anthropic_request(
            &json!({"messages":[
                {"role":"assistant","tool_calls":[
                    {"id":"call/one","function":{"name":"lookup","arguments":"{}"}}
                ]},
                {"role":"tool","tool_call_id":"callone","content":"matched"}
            ]}),
            "claude-model",
        )
        .unwrap();
        assert_eq!(converted["messages"][0]["content"][0]["id"], "callone");
        assert_eq!(
            converted["messages"][1]["content"][0]["tool_use_id"],
            "callone"
        );
        assert_eq!(converted["messages"][1]["content"][0]["content"], "matched");
    }

    #[test]
    fn openai_anthropic_rejects_ambiguous_sanitized_result_ids() {
        let result = openai_to_anthropic_request(
            &json!({"messages":[
                {"role":"assistant","tool_calls":[
                    {"id":"call/one","function":{"name":"first","arguments":"{}"}},
                    {"id":"call!one","function":{"name":"second","arguments":"{}"}}
                ]},
                {"role":"tool","tool_call_id":"callone","content":"ambiguous"}
            ]}),
            "claude-model",
        );
        assert!(
            result
                .unwrap_err()
                .contains("no matching assistant tool call")
        );
    }

    #[test]
    fn openai_anthropic_request_inserts_only_missing_tool_results() {
        let converted = openai_to_anthropic_request(
            &json!({
                "messages":[
                    {"role":"assistant","tool_calls":[
                        {"id":"call-a","function":{"name":"lookup","arguments":"{}"}},
                        {"id":"call-b","function":{"name":"lookup","arguments":"{}"}}
                    ]},
                    {"role":"tool","tool_call_id":"call-a","content":"found"},
                    {"role":"user","content":"continue"}
                ]
            }),
            "claude-model",
        )
        .unwrap();

        let messages = converted["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1]["content"][0]["type"], "tool_result");
        assert_eq!(messages[1]["content"][0]["tool_use_id"], "call-a");
        assert_eq!(messages[1]["content"][0]["content"], "found");
        assert_eq!(messages[1]["content"][1]["tool_use_id"], "call-b");
        assert_eq!(messages[1]["content"][1]["content"], "");
        assert_eq!(messages[2], json!({"role":"user","content":"continue"}));
    }

    #[test]
    fn openai_anthropic_request_generates_deterministic_ids_and_object_arguments() {
        let source = json!({
            "messages":[{"role":"assistant","tool_calls":[
                {"function":{"name":"run","arguments":{"enabled":true}}},
                {"id":"!!!","function":{"name":"run","arguments":"not-json"}}
            ]}]
        });

        let first = openai_to_anthropic_request(&source, "claude-model").unwrap();
        let second = openai_to_anthropic_request(&source, "claude-model").unwrap();
        let calls = first["messages"][0]["content"].as_array().unwrap();
        assert_eq!(calls[0]["id"], "call_msg0_tc0_run");
        assert_eq!(calls[1]["id"], "call_msg0_tc1_run");
        assert_eq!(calls[0]["input"], json!({"enabled":true}));
        assert_eq!(calls[1]["input"], json!({}));
        assert_eq!(first, second);
    }

    #[test]
    fn openai_anthropic_matches_missing_and_empty_call_ids_to_unkeyed_results() {
        let converted = openai_to_anthropic_request(
            &json!({
                "messages":[
                    {"role":"assistant","tool_calls":[
                        {"function":{"name":"first","arguments":"{}"}},
                        {"id":"","function":{"name":"second","arguments":"{}"}}
                    ]},
                    {"role":"tool","content":"first result"},
                    {"role":"tool","tool_call_id":"","content":"second result"}
                ]
            }),
            "claude-model",
        )
        .unwrap();
        let messages = converted["messages"].as_array().unwrap();
        let first_id = messages[0]["content"][0]["id"].clone();
        let second_id = messages[0]["content"][1]["id"].clone();
        assert_ne!(first_id, second_id);
        assert_eq!(messages[1]["content"][0]["tool_use_id"], first_id);
        assert_eq!(messages[1]["content"][1]["tool_use_id"], second_id);
    }

    #[test]
    fn openai_anthropic_reused_call_id_does_not_reuse_a_repaired_mapping() {
        let converted = openai_to_anthropic_request(
            &json!({
                "messages":[
                    {"role":"assistant","tool_calls":[
                        {"id":"reused","function":{"name":"lookup","arguments":"{}"}}
                    ]},
                    {"role":"user","content":"between calls"},
                    {"role":"assistant","tool_calls":[
                        {"id":"reused","function":{"name":"lookup","arguments":"{}"}}
                    ]},
                    {"role":"tool","tool_call_id":"reused","content":"second result"}
                ]
            }),
            "claude-model",
        )
        .unwrap();
        let messages = converted["messages"].as_array().unwrap();
        let repaired_id = messages[1]["content"][0]["tool_use_id"].clone();
        let second_call_id = messages[3]["content"][0]["id"].clone();
        assert_eq!(repaired_id, "reused");
        assert_ne!(second_call_id, repaired_id);
        assert_eq!(messages[4]["content"][0]["tool_use_id"], second_call_id);
        assert_eq!(messages[4]["content"][0]["content"], "second result");
    }

    #[test]
    fn openai_anthropic_rejects_orphan_tool_results() {
        let result = openai_to_anthropic_request(
            &json!({"messages":[{"role":"tool","tool_call_id":"missing","content":"orphan"}]}),
            "claude-model",
        );
        assert!(
            result
                .unwrap_err()
                .contains("no matching assistant tool call")
        );
    }

    #[test]
    fn openai_anthropic_duplicate_call_ids_remain_distinct_and_linked() {
        let converted = openai_to_anthropic_request(
            &json!({
                "messages":[
                    {"role":"assistant","tool_calls":[
                        {"id":"duplicate","function":{"name":"first","arguments":"{}"}},
                        {"id":"duplicate","function":{"name":"second","arguments":"{}"}}
                    ]},
                    {"role":"tool","tool_call_id":"duplicate","content":"first"},
                    {"role":"tool","tool_call_id":"duplicate","content":"second"}
                ]
            }),
            "claude-model",
        )
        .unwrap();
        let messages = converted["messages"].as_array().unwrap();
        let first_id = messages[0]["content"][0]["id"].clone();
        let second_id = messages[0]["content"][1]["id"].clone();
        assert_ne!(first_id, second_id);
        assert_eq!(messages[1]["content"][0]["tool_use_id"], first_id);
        assert_eq!(messages[1]["content"][1]["tool_use_id"], second_id);
    }

    #[test]
    fn openai_anthropic_non_object_tool_arguments_become_empty_objects() {
        let converted = openai_to_anthropic_request(
            &json!({"messages":[{"role":"assistant","tool_calls":[
                {"function":{"name":"array","arguments":[1,2]}},
                {"function":{"name":"boolean","arguments":true}},
                {"function":{"name":"json-array","arguments":"[1,2]"}}
            ]}]}),
            "claude-model",
        )
        .unwrap();
        let calls = converted["messages"][0]["content"].as_array().unwrap();
        assert_eq!(calls[0]["input"], json!({}));
        assert_eq!(calls[1]["input"], json!({}));
        assert_eq!(calls[2]["input"], json!({}));
    }

    #[test]
    fn openai_tool_choice_maps_to_supported_anthropic_forms() {
        for (choice, expected) in [
            (json!("auto"), json!({"type":"auto"})),
            (json!("none"), json!({"type":"none"})),
            (json!("required"), json!({"type":"any"})),
            (
                json!({"type":"function","function":{"name":"lookup"}}),
                json!({"type":"tool","name":"lookup"}),
            ),
            (
                json!({"type":"tool","name":"web_search"}),
                json!({"type":"tool","name":"web_search"}),
            ),
        ] {
            let source = json!({
                "messages":[{"role":"user","content":"find it"}],
                "tool_choice":choice
            });
            let converted = openai_to_anthropic_request(&source, "claude-model").unwrap();
            assert_eq!(converted["tool_choice"], expected);
        }
    }

    #[test]
    fn openai_tool_choice_rejects_unknown_or_malformed_semantics() {
        for choice in [
            json!("sometimes"),
            json!(true),
            json!({"type":"function","function":{"name":" "}}),
            json!({"type":"function","function":{}}),
            json!({"type":"tool","name":""}),
            json!({"type":"vendor_magic"}),
        ] {
            let source = json!({
                "messages":[{"role":"user","content":"find it"}],
                "tool_choice":choice
            });
            assert!(
                openai_to_anthropic_request(&source, "claude-model").is_err(),
                "accepted invalid tool_choice: {source}"
            );
        }
        let null_choice =
            openai_to_anthropic_request(&json!({"messages":[],"tool_choice":null}), "claude-model")
                .unwrap();
        assert!(null_choice.get("tool_choice").is_none());
    }

    #[test]
    fn anthropic_reasoning_is_mapped_only_when_explicit() {
        let unchanged = openai_to_anthropic_request(
            &json!({"messages":[{"role":"user","content":"hello"}]}),
            "claude-model",
        )
        .unwrap();
        assert!(unchanged.get("thinking").is_none());
        assert!(unchanged.get("output_config").is_none());

        for (source, expected_thinking, expected_effort) in [
            (
                json!({"reasoning_effort":"low"}),
                json!({"type":"adaptive"}),
                Some("low"),
            ),
            (
                json!({"reasoning":{"effort":"max"}}),
                json!({"type":"adaptive"}),
                Some("max"),
            ),
            (
                json!({"reasoning_effort":"minimal"}),
                json!({"type":"adaptive"}),
                Some("low"),
            ),
            (
                json!({"reasoning_effort":"auto"}),
                json!({"type":"adaptive"}),
                None,
            ),
            (
                json!({"reasoning_effort":"none"}),
                json!({"type":"disabled"}),
                None,
            ),
        ] {
            let mut request = json!({"messages":[{"role":"user","content":"hello"}]});
            request
                .as_object_mut()
                .unwrap()
                .extend(source.as_object().unwrap().clone());
            let converted = openai_to_anthropic_request(&request, "claude-model").unwrap();
            assert_eq!(converted["thinking"], expected_thinking, "source={source}");
            if let Some(effort) = expected_effort {
                assert_eq!(converted["output_config"], json!({"effort":effort}));
            } else {
                assert!(converted.get("output_config").is_none(), "source={source}");
            }
        }

        let native_effort = openai_to_anthropic_request(
            &json!({
                "messages":[{"role":"user","content":"hello"}],
                "output_config":{"effort":"high"}
            }),
            "claude-model",
        )
        .unwrap();
        assert_eq!(native_effort["output_config"], json!({"effort":"high"}));
        assert!(native_effort.get("thinking").is_none());
    }

    #[test]
    fn anthropic_thinking_validates_modes_and_legacy_budget_boundaries() {
        let adaptive = openai_to_anthropic_request(
            &json!({
                "messages":[{"role":"user","content":"hello"}],
                "thinking":{"type":"adaptive","display":"summarized"}
            }),
            "claude-model",
        )
        .unwrap();
        assert_eq!(
            adaptive["thinking"],
            json!({"type":"adaptive","display":"summarized"})
        );

        let manual = openai_to_anthropic_request(
            &json!({
                "messages":[{"role":"user","content":"hello"}],
                "max_tokens":2048,
                "thinking":{"type":"enabled","budget_tokens":1024}
            }),
            "claude-model",
        )
        .unwrap();
        assert_eq!(
            manual["thinking"],
            json!({"type":"enabled","budget_tokens":1024})
        );

        for request in [
            json!({"messages":[],"thinking":{"type":"enabled","budget_tokens":1024},"max_tokens":1024}),
            json!({"messages":[],"thinking":{"type":"enabled","budget_tokens":1000},"max_tokens":2048}),
            json!({"messages":[],"thinking":{"type":"enabled","budget_tokens":1024},"max_tokens":"2048"}),
            json!({"messages":[],"thinking":{"type":"adaptive","budget_tokens":1024}}),
            json!({"messages":[],"thinking":{"type":"adaptive","display":"updates"}}),
            json!({"messages":[],"thinking":{"type":"disabled","display":"omitted"}}),
            json!({"messages":[],"thinking":{"type":"between_tools"}}),
            json!({"messages":[],"thinking":"adaptive"}),
        ] {
            assert!(
                openai_to_anthropic_request(&request, "claude-model").is_err(),
                "accepted malformed thinking request: {request}"
            );
        }
    }

    #[test]
    fn anthropic_reasoning_rejects_unknown_values_and_conflicts() {
        for request in [
            json!({"messages":[],"reasoning_effort":1}),
            json!({"messages":[],"reasoning_effort":"unbounded"}),
            json!({"messages":[],"reasoning":{"effort":"low","summary":"auto"}}),
            json!({"messages":[],"reasoning_effort":"low","reasoning":{"effort":"high"}}),
            json!({"messages":[],"reasoning_effort":"none","output_config":{"effort":"low"}}),
            json!({"messages":[],"reasoning_effort":"low","thinking":{"type":"adaptive"}}),
            json!({"messages":[],"output_config":{"effort":"adaptive"}}),
            json!({"messages":[],"output_config":{"effort":"low","format":{"type":"json_schema"}}}),
        ] {
            assert!(
                openai_to_anthropic_request(&request, "claude-model").is_err(),
                "accepted malformed reasoning request: {request}"
            );
        }
    }

    #[test]
    fn converts_inline_images_in_both_chat_directions_without_losing_order() {
        const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
        let openai = json!({
            "messages":[{"role":"user","content":[
                {"type":"text","text":"Look"},
                {"type":"image_url","image_url":{"url":format!("data:image/png;base64,{PNG}")}},
                {"type":"text","text":"closely"}
            ]}]
        });
        let anthropic = openai_to_anthropic_request(&openai, "claude-model").unwrap();
        assert_eq!(
            anthropic["messages"][0]["content"][0],
            json!({"type":"text","text":"Look"})
        );
        assert_eq!(anthropic["messages"][0]["content"][1]["type"], "image");
        assert_eq!(
            anthropic["messages"][0]["content"][1]["source"]["data"],
            PNG
        );
        assert_eq!(
            anthropic["messages"][0]["content"][2],
            json!({"type":"text","text":"closely"})
        );

        let back = anthropic_to_openai(&json!({
            "messages":[{"role":"user","content":[
                {"type":"text","text":"Look"},
                {"type":"image","source":{"type":"base64","media_type":"image/png","data":PNG}},
                {"type":"text","text":"closely"}
            ]}]
        }))
        .unwrap();
        assert_eq!(
            back["messages"][0]["content"][0],
            json!({"type":"text","text":"Look"})
        );
        assert_eq!(back["messages"][0]["content"][1]["type"], "image_url");
        assert_eq!(
            back["messages"][0]["content"][1]["image_url"]["url"],
            format!("data:image/png;base64,{PNG}")
        );
        assert_eq!(
            back["messages"][0]["content"][2],
            json!({"type":"text","text":"closely"})
        );
    }

    #[test]
    fn responses_adapter_preserves_validated_https_input_image_urls() {
        const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
        let converted = responses_request_to_chat(&json!({
            "model":"vision",
            "input":[{"role":"user","content":[
                {"type":"input_text","text":"Describe"},
                {"type":"input_image","image_url":format!("data:image/png;base64,{PNG}")}
            ]}]
        }))
        .unwrap();
        assert_eq!(
            converted["messages"][0]["content"][0],
            json!({"type":"text","text":"Describe"})
        );
        assert_eq!(converted["messages"][0]["content"][1]["type"], "image_url");
        let remote = responses_request_to_chat(&json!({
            "model":"vision",
            "input":[{"role":"user","content":[{"type":"input_image","image_url":"https://example.test/image.png"}]}]
        }))
        .unwrap();
        assert_eq!(
            remote["messages"][0]["content"][0]["image_url"]["url"],
            "https://example.test/image.png"
        );
        assert!(responses_request_to_chat(&json!({
            "model":"vision",
            "input":[{"role":"user","content":[{"type":"input_image","image_url":"ftp://example.test/image.png"}]}]
        }))
        .is_err());
    }

    #[test]
    fn responses_adapter_preserves_only_supported_reasoning_effort() {
        let converted = responses_request_to_chat(&json!({
            "model":"alias",
            "input":"think carefully",
            "reasoning":{"effort":"high"}
        }))
        .unwrap();
        assert_eq!(converted["reasoning_effort"], "high");
        let anthropic = openai_to_anthropic_request(&converted, "claude-model").unwrap();
        assert_eq!(anthropic["thinking"], json!({"type":"adaptive"}));
        assert_eq!(anthropic["output_config"], json!({"effort":"high"}));

        for reasoning in [
            json!("high"),
            json!({"effort":"unbounded"}),
            json!({"summary":"auto"}),
        ] {
            assert!(
                responses_request_to_chat(&json!({
                    "model":"alias",
                    "input":"hello",
                    "reasoning":reasoning
                }))
                .is_err(),
                "accepted reasoning={reasoning}"
            );
        }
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

    #[test]
    fn responses_request_maps_instructions_text_tools_and_supported_options() {
        let converted = responses_request_to_chat(&json!({
            "model":"alias",
            "instructions":"Be concise",
            "input":[
                {"type":"message","role":"user","content":[{"type":"input_text","text":"Find it"}]},
                {"type":"function_call","call_id":"call_1","name":"lookup","arguments":"{\"q\":\"x\"}"},
                {"type":"function_call_output","call_id":"call_1","output":{"ok":true}}
            ],
            "tools":[{"type":"function","name":"lookup","description":"Search","parameters":{"type":"object","properties":{"q":{"type":"string"}}},"strict":true}],
            "tool_choice":{"type":"function","name":"lookup"},
            "max_output_tokens":64,
            "temperature":0.2,
            "top_p":0.9,
            "stream":true,
            "parallel_tool_calls":false,
            "text":{"format":{"type":"json_object"}},
            "store":false
        }))
        .unwrap();
        assert_eq!(
            converted["messages"][0],
            json!({"role":"system","content":"Be concise"})
        );
        assert_eq!(
            converted["messages"][1],
            json!({"role":"user","content":"Find it"})
        );
        assert_eq!(converted["messages"][2]["tool_calls"][0]["id"], "call_1");
        assert_eq!(converted["messages"][3]["role"], "tool");
        assert_eq!(converted["messages"][3]["content"], "{\"ok\":true}");
        assert_eq!(converted["tools"][0]["function"]["name"], "lookup");
        assert_eq!(converted["tool_choice"]["function"]["name"], "lookup");
        let anthropic = openai_to_anthropic_request(&converted, "claude-model").unwrap();
        assert_eq!(
            anthropic["tool_choice"],
            json!({"type":"tool","name":"lookup"})
        );
        assert_eq!(converted["max_tokens"], 64);
        assert_eq!(converted["response_format"]["type"], "json_object");
        assert!(converted["stream"].as_bool().unwrap());
    }

    #[test]
    fn responses_request_accepts_string_input_and_json_schema_format() {
        let converted = responses_request_to_chat(&json!({
            "model":"alias",
            "input":"Hello",
            "text":{"format":{"type":"json_schema","name":"answer","strict":true,"schema":{"type":"object"}}}
        }))
        .unwrap();
        assert_eq!(
            converted["messages"],
            json!([{"role":"user","content":"Hello"}])
        );
        assert_eq!(converted["response_format"]["type"], "json_schema");
        assert_eq!(
            converted["response_format"]["json_schema"]["name"],
            "answer"
        );
        assert_eq!(
            converted["response_format"]["json_schema"]["schema"]["type"],
            "object"
        );
    }

    #[test]
    fn responses_request_rejects_stateful_multimodal_and_unknown_semantics() {
        for body in [
            json!({"model":"m","input":"x","previous_response_id":"resp_old"}),
            json!({"model":"m","input":"x","store":true}),
            json!({"model":"m","input":[{"type":"message","role":"user","content":[{"type":"input_image","image_url":"http://example.test/image.png"}]}]}),
            json!({"model":"m","input":[{"type":"message","role":"user","content":[{"text":"x"}]}]}),
            json!({"model":"m","input":"x","tools":[{"type":"web_search_preview"}]}),
            json!({"model":"m","input":"x","stream":"true"}),
            json!({"model":"m","input":"x","max_output_tokens":0}),
            json!({"model":"m","input":"x","unknown_option":null}),
            json!({"model":"m","input":"x","metadata":{"tag":"x"}}),
        ] {
            assert!(responses_request_to_chat(&body).is_err(), "accepted {body}");
        }
    }

    #[test]
    fn responses_reasoning_items_preserve_bounded_summary_and_opaque_state() {
        let converted = responses_request_to_chat(&json!({
            "model":"reasoner",
            "input":[
                {"type":"reasoning","summary":[{"type":"summary_text","text":"Plan A"},{"type":"summary_text","text":"Plan B"}],"encrypted_content":"opaque-token"},
                {"type":"message","role":"assistant","content":[{"type":"output_text","text":"Prior answer"}]}
            ]
        }))
        .unwrap();
        assert_eq!(
            converted["messages"][0]["reasoning_content"],
            "Plan A\nPlan B"
        );
        assert_eq!(
            converted["messages"][0]["encrypted_content"],
            "opaque-token"
        );
        assert_eq!(converted["messages"][0]["content"], "Prior answer");

        let too_large = "x".repeat(MAX_RESPONSES_REASONING_BYTES + 1);
        assert!(
            responses_request_to_chat(&json!({
                "model":"m",
                "input":[{"type":"reasoning","summary":[{"text":too_large}]}]
            }))
            .is_err()
        );
        assert!(
            responses_request_to_chat(&json!({
                "model":"m",
                "input":[{"type":"reasoning","encrypted_content":42}]
            }))
            .is_err()
        );
    }

    #[test]
    fn chat_responses_map_reasoning_item_and_opaque_continuity() {
        let converted = chat_completion_to_responses(
            &json!({"id":"chatcmpl-r","choices":[{"message":{
                "reasoning_content":"brief rationale",
                "encrypted_content":"opaque-token",
                "content":"answer"
            },"finish_reason":"stop"}]}),
            "reasoner",
        )
        .unwrap();
        assert_eq!(converted["output"][0]["type"], "reasoning");
        assert_eq!(
            converted["output"][0]["summary"][0]["text"],
            "brief rationale"
        );
        assert_eq!(converted["output"][0]["encrypted_content"], "opaque-token");
        assert_eq!(converted["output"][1]["type"], "message");
        assert_eq!(converted["output"][1]["content"][0]["text"], "answer");

        let too_large = "x".repeat(MAX_RESPONSES_REASONING_BYTES + 1);
        assert!(chat_completion_to_responses(
            &json!({"choices":[{"message":{"reasoning_content":too_large,"content":"answer"}}]}),
            "m"
        )
        .is_err());
    }

    #[test]
    fn chat_responses_map_text_tool_calls_usage_and_incomplete_finish() {
        let converted = chat_completion_to_responses(
            &json!({
                "id":"chatcmpl-42",
                "created":123,
                "choices":[{"finish_reason":"tool_calls","message":{"content":"working","tool_calls":[{"id":"call_1","function":{"name":"lookup","arguments":"{\"q\":\"x\"}"}}]}}],
                "usage":{"prompt_tokens":5,"completion_tokens":3,"total_tokens":8}
            }),
            "public-model",
        )
        .unwrap();
        assert_eq!(converted["id"], "resp_42");
        assert_eq!(converted["object"], "response");
        assert_eq!(converted["model"], "public-model");
        assert_eq!(converted["output"][0]["content"][0]["text"], "working");
        assert_eq!(converted["output"][1]["type"], "function_call");
        assert_eq!(converted["output"][1]["call_id"], "call_1");
        assert_eq!(converted["usage"]["total_tokens"], 8);

        let incomplete = chat_completion_to_responses(
            &json!({"choices":[{"finish_reason":"length","message":{"content":"partial"}}]}),
            "m",
        )
        .unwrap();
        assert_eq!(incomplete["status"], "incomplete");
        assert_eq!(
            incomplete["incomplete_details"]["reason"],
            "max_output_tokens"
        );
    }

    #[test]
    fn chat_responses_reject_unsupported_choices_content_and_finish_reasons() {
        for response in [
            json!({"choices":[{"message":{"content":"one"}},{"message":{"content":"two"}}]}),
            json!({"choices":[{"message":{"content":[{"type":"image"}]}}]}),
            json!({"choices":[{"finish_reason":"mystery","message":{"content":"x"}}]}),
        ] {
            assert!(chat_completion_to_responses(&response, "m").is_err());
        }
    }
}
