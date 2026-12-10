use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_TOOL_CALLS: usize = 128;
const MAX_TOOL_JSON_BYTES: usize = 1024 * 1024;
const MAX_TOOL_NAME_BYTES: usize = 256;
const MAX_TOOL_ID_BYTES: usize = 256;

/// Validate OpenAI function tools and return the Ollama-compatible tool list.
/// `tool_choice: "none"` is implemented by omitting tools; only `auto` is
/// otherwise representable by Ollama's `/api/chat` request schema.
pub fn normalize_tools(body: &Value) -> Result<Option<Value>, String> {
    let choice = match body.get("tool_choice") {
        None | Some(Value::Null) => None,
        Some(Value::String(choice)) if choice == "auto" || choice == "none" => {
            Some(choice.as_str())
        }
        Some(_) => {
            return Err("Ollama supports only `tool_choice: \"auto\"` or `\"none\"`".to_owned());
        }
    };
    let omit_tools = choice == Some("none");
    let Some(tools) = body.get("tools").filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let tools = tools
        .as_array()
        .ok_or_else(|| "`tools` must be an array".to_owned())?;
    if tools.len() > MAX_TOOL_CALLS {
        return Err(format!("`tools` exceeds the {MAX_TOOL_CALLS}-tool limit"));
    }
    let mut names = BTreeSet::new();
    let mut total_tool_bytes = 0usize;
    for (index, tool) in tools.iter().enumerate() {
        let tool = tool
            .as_object()
            .ok_or_else(|| format!("`tools[{index}]` must be an object"))?;
        if tool
            .keys()
            .any(|key| !matches!(key.as_str(), "type" | "function"))
        {
            return Err(format!("`tools[{index}]` contains an unsupported field"));
        }
        if tool.get("type").and_then(Value::as_str) != Some("function") {
            return Err(format!("`tools[{index}].type` must be `function`"));
        }
        let function = tool
            .get("function")
            .and_then(Value::as_object)
            .ok_or_else(|| format!("`tools[{index}].function` must be an object"))?;
        if function
            .keys()
            .any(|key| !matches!(key.as_str(), "name" | "description" | "parameters"))
        {
            return Err(format!(
                "`tools[{index}].function` contains an unsupported field"
            ));
        }
        let name = function
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| valid_identifier(name, MAX_TOOL_NAME_BYTES))
            .ok_or_else(|| {
                format!("`tools[{index}].function.name` must be a non-empty string of at most {MAX_TOOL_NAME_BYTES} bytes")
            })?;
        if !names.insert(name.to_owned()) {
            return Err(format!("Duplicate function tool name `{name}`"));
        }
        if function
            .get("description")
            .is_some_and(|description| !description.is_string())
        {
            return Err(format!(
                "`tools[{index}].function.description` must be a string"
            ));
        }
        let tool_bytes = serde_json::to_vec(tool)
            .map_err(|_| format!("`tools[{index}]` could not be serialized"))?
            .len();
        total_tool_bytes = total_tool_bytes.saturating_add(tool_bytes);
        if total_tool_bytes > MAX_TOOL_JSON_BYTES {
            return Err("`tools` exceeds the 1 MiB aggregate JSON limit".to_owned());
        }
        if let Some(parameters) = function.get("parameters") {
            if !parameters.is_object() {
                return Err(format!(
                    "`tools[{index}].function.parameters` must be an object"
                ));
            }
            if serde_json::to_vec(parameters)
                .map_or(true, |bytes| bytes.len() > MAX_TOOL_JSON_BYTES)
            {
                return Err(format!(
                    "`tools[{index}].function.parameters` exceeds the 1 MiB limit"
                ));
            }
        }
    }
    if omit_tools || tools.is_empty() {
        Ok(None)
    } else {
        Ok(Some(Value::Array(tools.clone())))
    }
}

pub fn tool_call_limit(body: &Value) -> usize {
    if body.get("parallel_tool_calls").and_then(Value::as_bool) == Some(false) {
        1
    } else {
        MAX_TOOL_CALLS
    }
}

/// Convert OpenAI tool-call history and tool results to Ollama chat messages.
pub fn normalize_messages(messages: &[Value]) -> Result<Vec<Value>, String> {
    let mut converted = Vec::with_capacity(messages.len());
    let mut known_calls = BTreeMap::<String, String>::new();
    let mut total_tool_calls = 0usize;
    let mut total_tool_json_bytes = 0usize;
    for (index, message) in messages.iter().enumerate() {
        let message = message
            .as_object()
            .ok_or_else(|| format!("`messages[{index}]` must be an object"))?;
        if message.keys().any(|key| {
            !matches!(
                key.as_str(),
                "role" | "content" | "tool_calls" | "tool_call_id" | "name"
            )
        }) {
            let field = message
                .keys()
                .find(|key| {
                    !matches!(
                        key.as_str(),
                        "role" | "content" | "tool_calls" | "tool_call_id" | "name"
                    )
                })
                .expect("unsupported field was found");
            return Err(format!(
                "Ollama adapter does not support `messages[{index}].{field}` yet"
            ));
        }
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("`messages[{index}].role` must be a string"))?;
        let tool_calls = message.get("tool_calls").filter(|value| !value.is_null());
        let tool_call_id = message.get("tool_call_id").filter(|value| !value.is_null());
        let name = message.get("name").filter(|value| !value.is_null());

        if role == "tool" {
            if tool_calls.is_some() {
                return Err(format!(
                    "`messages[{index}]` tool results cannot contain `tool_calls`"
                ));
            }
            let content = text_content(
                message
                    .get("content")
                    .ok_or_else(|| format!("`messages[{index}].content` is required"))?,
                index,
            )?;
            let call_id = tool_call_id
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty());
            let explicit_name = name
                .and_then(Value::as_str)
                .filter(|name| !name.trim().is_empty());
            let tool_name = call_id
                .and_then(|id| known_calls.get(id).map(String::as_str))
                .or(explicit_name)
                .ok_or_else(|| {
                    format!(
                        "`messages[{index}]` tool result needs a prior tool call ID or a tool name"
                    )
                })?;
            if let (Some(call_id), Some(explicit_name)) = (call_id, explicit_name)
                && known_calls
                    .get(call_id)
                    .is_some_and(|known_name| known_name != explicit_name)
            {
                return Err(format!(
                    "`messages[{index}].name` does not match its tool call ID"
                ));
            }
            converted.push(json!({"role":"tool","tool_name":tool_name,"content":content}));
            continue;
        }

        if role == "assistant" {
            if tool_call_id.is_some() || name.is_some() {
                return Err(format!(
                    "`messages[{index}]` assistant messages cannot contain `tool_call_id` or `name`"
                ));
            }
            if let Some(tool_calls) = tool_calls {
                let calls = normalize_openai_tool_calls(
                    tool_calls,
                    index,
                    &mut total_tool_calls,
                    &mut total_tool_json_bytes,
                )?;
                if !calls.is_empty() {
                    let content = match message.get("content") {
                        Some(value) => text_content(value, index)?,
                        None => String::new(),
                    };
                    let mut ollama_calls = Vec::with_capacity(calls.len());
                    for (call_id, tool_name, call) in calls {
                        if known_calls
                            .insert(call_id.clone(), tool_name.clone())
                            .is_some()
                        {
                            return Err(format!(
                                "Duplicate tool call ID `{call_id}` in message history"
                            ));
                        }
                        ollama_calls.push(call);
                    }
                    converted.push(json!({
                        "role":"assistant",
                        "content":content,
                        "tool_calls":ollama_calls
                    }));
                    continue;
                }
            }
        } else if tool_calls.is_some() || tool_call_id.is_some() || name.is_some() {
            return Err(format!(
                "`messages[{index}]` has tool fields incompatible with role `{role}`"
            ));
        }

        let role = match role {
            "system" | "user" | "assistant" => role,
            "developer" => "system",
            _ => {
                return Err(format!(
                    "Ollama adapter does not support the `{role}` message role yet"
                ));
            }
        };
        let content = text_content(
            message
                .get("content")
                .ok_or_else(|| format!("`messages[{index}].content` is required"))?,
            index,
        )?;
        converted.push(json!({"role":role,"content":content}));
    }
    Ok(converted)
}

fn normalize_openai_tool_calls(
    value: &Value,
    message_index: usize,
    total_tool_calls: &mut usize,
    total_tool_json_bytes: &mut usize,
) -> Result<Vec<(String, String, Value)>, String> {
    let calls = value
        .as_array()
        .ok_or_else(|| format!("`messages[{message_index}].tool_calls` must be an array"))?;
    if calls.len() > MAX_TOOL_CALLS {
        return Err(format!(
            "`messages[{message_index}].tool_calls` exceeds the {MAX_TOOL_CALLS}-call limit"
        ));
    }
    *total_tool_calls = (*total_tool_calls)
        .checked_add(calls.len())
        .filter(|total| *total <= MAX_TOOL_CALLS)
        .ok_or_else(|| format!("Conversation exceeds the {MAX_TOOL_CALLS}-tool-call limit"))?;
    let mut ids = BTreeSet::new();
    let mut indices = BTreeSet::new();
    calls
        .iter()
        .enumerate()
        .map(|(position, value)| {
            let call = value
                .as_object()
                .ok_or_else(|| format!("`messages[{message_index}].tool_calls[{position}]` must be an object"))?;
            if call.keys().any(|key| !matches!(key.as_str(), "id" | "type" | "index" | "function")) {
                return Err(format!("`messages[{message_index}].tool_calls[{position}]` contains an unsupported field"));
            }
            if call.get("type").is_some_and(|kind| kind.as_str() != Some("function")) {
                return Err(format!("`messages[{message_index}].tool_calls[{position}].type` must be `function`"));
            }
            let id = call
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| valid_identifier(id, MAX_TOOL_ID_BYTES))
                .ok_or_else(|| format!("`messages[{message_index}].tool_calls[{position}].id` must be a non-empty string"))?;
            if !ids.insert(id.to_owned()) {
                return Err(format!("Duplicate tool call ID `{id}` in assistant message"));
            }
            let call_index = call
                .get("index")
                .map(|value| value.as_u64().ok_or_else(|| format!("`messages[{message_index}].tool_calls[{position}].index` must be a non-negative integer")))
                .transpose()?
                .unwrap_or(position as u64);
            if call_index >= MAX_TOOL_CALLS as u64 {
                return Err(format!(
                    "`messages[{message_index}].tool_calls[{position}].index` must be less than {MAX_TOOL_CALLS}"
                ));
            }
            if !indices.insert(call_index) {
                return Err(format!("Duplicate tool call index {call_index} in assistant message"));
            }
            let function = call
                .get("function")
                .and_then(Value::as_object)
                .ok_or_else(|| format!("`messages[{message_index}].tool_calls[{position}].function` must be an object"))?;
            if function.keys().any(|key| !matches!(key.as_str(), "name" | "arguments")) {
                return Err(format!("`messages[{message_index}].tool_calls[{position}].function` contains an unsupported field"));
            }
            let name = function
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| valid_identifier(name, MAX_TOOL_NAME_BYTES))
                .ok_or_else(|| format!("`messages[{message_index}].tool_calls[{position}].function.name` must be a non-empty string"))?;
            let arguments = parse_json_object(
                function.get("arguments"),
                &format!("`messages[{message_index}].tool_calls[{position}].function.arguments`"),
            )?;
            let argument_bytes = serde_json::to_vec(&arguments)
                .map_err(|_| "Tool-call arguments could not be serialized".to_owned())?
                .len();
            *total_tool_json_bytes = (*total_tool_json_bytes)
                .checked_add(argument_bytes)
                .filter(|total| *total <= MAX_TOOL_JSON_BYTES)
                .ok_or_else(|| {
                    "Tool-call history exceeds the 1 MiB aggregate JSON limit".to_owned()
                })?;
            let ollama_call = json!({
                "type":"function",
                "function":{"index":call_index,"name":name,"arguments":arguments}
            });
            Ok((id.to_owned(), name.to_owned(), ollama_call))
        })
        .collect()
}

/// Convert Ollama's function calls to OpenAI-compatible function call deltas.
pub fn ollama_tool_calls_to_openai(value: &Value) -> Result<Vec<Value>, &'static str> {
    let calls = value
        .as_array()
        .ok_or("Ollama tool_calls must be an array")?;
    if calls.len() > MAX_TOOL_CALLS {
        return Err("Ollama returned too many tool calls");
    }
    let mut indices = BTreeSet::new();
    let mut ids = BTreeSet::new();
    calls
        .iter()
        .enumerate()
        .map(|(position, value)| {
            let call = value
                .as_object()
                .ok_or("Ollama tool call must be an object")?;
            if call
                .keys()
                .any(|key| !matches!(key.as_str(), "id" | "type" | "function"))
            {
                return Err("Ollama tool call contains an unsupported field");
            }
            if call
                .get("type")
                .is_some_and(|kind| kind.as_str() != Some("function"))
            {
                return Err("Ollama tool call type must be function");
            }
            let function = call
                .get("function")
                .and_then(Value::as_object)
                .ok_or("Ollama tool call is missing its function object")?;
            if function
                .keys()
                .any(|key| !matches!(key.as_str(), "index" | "name" | "arguments"))
            {
                return Err("Ollama tool function contains an unsupported field");
            }
            let index = function
                .get("index")
                .map(|value| {
                    value
                        .as_u64()
                        .ok_or("Ollama tool call index must be a non-negative integer")
                })
                .transpose()?
                .unwrap_or(position as u64);
            if index >= MAX_TOOL_CALLS as u64 {
                return Err("Ollama tool call index exceeds the supported range");
            }
            if !indices.insert(index) {
                return Err("Ollama returned duplicate tool call indices");
            }
            let name = function
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| valid_identifier(name, MAX_TOOL_NAME_BYTES))
                .ok_or("Ollama tool call name must be a non-empty string")?;
            let arguments =
                parse_json_object(function.get("arguments"), "Ollama tool call arguments")
                    .map_err(|_| "Ollama tool call arguments must be a JSON object")?;
            let arguments = serde_json::to_string(&arguments)
                .map_err(|_| "Ollama tool call arguments could not be serialized")?;
            let id = match call.get("id") {
                None | Some(Value::Null) => format!("call_{index}"),
                Some(Value::String(id)) if valid_identifier(id, MAX_TOOL_ID_BYTES) => id.clone(),
                _ => return Err("Ollama tool call ID must be a non-empty string"),
            };
            if !ids.insert(id.clone()) {
                return Err("Ollama returned duplicate tool call IDs");
            }
            Ok(json!({
                "index":index,
                "id":id,
                "type":"function",
                "function":{"name":name,"arguments":arguments}
            }))
        })
        .collect()
}

pub fn assistant_tool_calls(message: &Map<String, Value>) -> Result<Vec<Value>, &'static str> {
    match message.get("tool_calls") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(value) => ollama_tool_calls_to_openai(value),
    }
}

pub fn text_content(value: &Value, index: usize) -> Result<String, String> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_owned());
    }
    if value.is_null() {
        return Ok(String::new());
    }
    let Some(blocks) = value.as_array() else {
        return Err(format!("`messages[{index}].content` must be text"));
    };
    let mut text = Vec::with_capacity(blocks.len());
    for block in blocks {
        if block.get("type").and_then(Value::as_str) != Some("text") {
            return Err("Ollama adapter supports text content blocks only; images and other modalities are not translated".to_owned());
        }
        if let Some(object) = block.as_object()
            && object
                .keys()
                .any(|key| !matches!(key.as_str(), "type" | "text"))
        {
            return Err("Ollama adapter does not support extra text-block fields yet".to_owned());
        }
        let part = block
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| "Text content blocks require a string `text` value".to_owned())?;
        text.push(part);
    }
    Ok(text.join("\n"))
}

fn parse_json_object(value: Option<&Value>, field: &str) -> Result<Value, String> {
    let value = value.ok_or_else(|| format!("{field} is required"))?;
    let parsed = match value {
        Value::Object(_) => value.clone(),
        Value::String(text) if text.len() <= MAX_TOOL_JSON_BYTES => {
            serde_json::from_str(text).map_err(|_| format!("{field} must contain a JSON object"))?
        }
        Value::String(_) => return Err(format!("{field} exceeds the 1 MiB limit")),
        _ => return Err(format!("{field} must be an object or a JSON object string")),
    };
    if !parsed.is_object() {
        return Err(format!("{field} must be a JSON object"));
    }
    if serde_json::to_vec(&parsed).map_or(true, |bytes| bytes.len() > MAX_TOOL_JSON_BYTES) {
        return Err(format!("{field} exceeds the 1 MiB limit"));
    }
    Ok(parsed)
}

fn valid_identifier(value: &str, max_bytes: usize) -> bool {
    !value.trim().is_empty()
        && value.trim() == value
        && value.len() <= max_bytes
        && !value.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_tools_are_a_valid_noop_and_none_omits_tools() {
        assert_eq!(normalize_tools(&json!({"tools":[]})).unwrap(), None);
        assert_eq!(
            normalize_tools(&json!({"tool_choice":"auto"})).unwrap(),
            None
        );
        assert_eq!(
            normalize_tools(&json!({
                "tool_choice":"none",
                "tools":[{"type":"function","function":{"name":"lookup","parameters":{"type":"object"}}}]
            }))
            .unwrap(),
            None
        );
    }

    #[test]
    fn function_tool_validation_rejects_duplicates_and_unbounded_schemas() {
        let duplicate_names = json!({"tools":[
            {"type":"function","function":{"name":"lookup","parameters":{"type":"object"}}},
            {"type":"function","function":{"name":"lookup","parameters":{"type":"object"}}}
        ]});
        assert!(normalize_tools(&duplicate_names).is_err());

        let oversized = json!({"tools":[{
            "type":"function",
            "function":{"name":"large","parameters":{"description":String::from("x").repeat(MAX_TOOL_JSON_BYTES),"type":"object"}}
        }]});
        assert!(normalize_tools(&oversized).is_err());

        let description = String::from("x").repeat(MAX_TOOL_JSON_BYTES / 2);
        let oversized_descriptions = json!({"tools":[
            {"type":"function","function":{"name":"large_a","description":description}},
            {"type":"function","function":{"name":"large_b","description":String::from("x").repeat(MAX_TOOL_JSON_BYTES / 2)}}
        ]});
        assert!(normalize_tools(&oversized_descriptions).is_err());

        for invalid_name in [" leading", "trailing ", "bad\nname"] {
            let invalid = json!({"tools":[{
                "type":"function",
                "function":{"name":invalid_name}
            }]});
            assert!(normalize_tools(&invalid).is_err());
        }

        let too_many = (0..=MAX_TOOL_CALLS)
            .map(|index| {
                json!({
                    "type":"function",
                    "function":{"name":format!("tool_{index}"),"parameters":{"type":"object"}}
                })
            })
            .collect::<Vec<_>>();
        assert!(normalize_tools(&json!({"tools":too_many})).is_err());
    }

    #[test]
    fn tool_history_maps_call_arguments_and_result_name() {
        let messages = json!([
            {"role":"assistant","content":null,"tool_calls":[{"id":"call-1","type":"function","function":{"name":"lookup","arguments":"{\"city\":\"Paris\"}"}}]},
            {"role":"tool","tool_call_id":"call-1","content":"sunny"}
        ]);
        let converted = normalize_messages(messages.as_array().unwrap()).unwrap();
        assert_eq!(
            converted[0]["tool_calls"][0]["function"]["arguments"]["city"],
            "Paris"
        );
        assert_eq!(
            converted[1],
            json!({"role":"tool","tool_name":"lookup","content":"sunny"})
        );

        let orphan = json!([{"role":"tool","tool_call_id":"missing","content":"result"}]);
        assert!(normalize_messages(orphan.as_array().unwrap()).is_err());
    }

    #[test]
    fn tool_history_enforces_aggregate_call_and_json_limits() {
        let make_call = |index: usize| {
            json!({
                "id":format!("call-{index}"),
                "type":"function",
                "function":{"name":"lookup","arguments":{}}
            })
        };
        let first_batch = (0..MAX_TOOL_CALLS).map(make_call).collect::<Vec<_>>();
        let too_many_messages = vec![
            json!({"role":"assistant","content":null,"tool_calls":first_batch}),
            json!({"role":"assistant","content":null,"tool_calls":[make_call(MAX_TOOL_CALLS)]}),
        ];
        assert!(normalize_messages(&too_many_messages).is_err());

        let arguments = format!(
            "{{\"payload\":\"{}\"}}",
            String::from("x").repeat(MAX_TOOL_JSON_BYTES / 2)
        );
        let oversized_history = json!([{
            "role":"assistant",
            "content":null,
            "tool_calls":[
                {"id":"large-a","type":"function","function":{"name":"lookup_a","arguments":arguments.clone()}},
                {"id":"large-b","type":"function","function":{"name":"lookup_b","arguments":arguments}}
            ]
        }]);
        assert!(normalize_messages(oversized_history.as_array().unwrap()).is_err());
    }

    #[test]
    fn response_tool_calls_validate_indexes_ids_and_json_arguments() {
        let calls = json!([
            {"type":"function","function":{"index":0,"name":"lookup","arguments":{"city":"Paris"}}},
            {"type":"function","function":{"index":1,"name":"lookup_more","arguments":"{}"}}
        ]);
        let converted = ollama_tool_calls_to_openai(&calls).unwrap();
        assert_eq!(converted.len(), 2);
        assert!(converted[0]["id"].as_str().unwrap().starts_with("call_"));
        assert_eq!(
            converted[0]["function"]["arguments"],
            "{\"city\":\"Paris\"}"
        );
        assert_eq!(converted[1]["index"], 1);

        for invalid in [
            json!([{"type":"function","function":{"index":0,"name":"x","arguments":{}}},{"type":"function","function":{"index":0,"name":"y","arguments":{}}}]),
            json!([{"id":"same","type":"function","function":{"index":0,"name":"x","arguments":{}}},{"id":"same","type":"function","function":{"index":1,"name":"y","arguments":{}}}]),
            json!([{"type":"function","function":{"index":u64::MAX,"name":"x","arguments":{}}}]),
            json!([{"type":"function","function":{"name":"x","arguments":"[]"}}]),
        ] {
            assert!(ollama_tool_calls_to_openai(&invalid).is_err());
        }
    }

    #[test]
    fn parallel_tool_call_limit_tracks_request_policy() {
        assert_eq!(tool_call_limit(&json!({"parallel_tool_calls":false})), 1);
        assert_eq!(
            tool_call_limit(&json!({"parallel_tool_calls":true})),
            MAX_TOOL_CALLS
        );
        assert_eq!(tool_call_limit(&json!({})), MAX_TOOL_CALLS);
    }
}
