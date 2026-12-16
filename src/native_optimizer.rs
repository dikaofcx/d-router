use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireFormat {
    Chat,
    Responses,
    Anthropic,
    Gemini,
    Ambiguous,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodySnapshot {
    pub body_bytes: usize,
    pub message_bytes: usize,
    pub tool_schema_bytes: usize,
    pub tool_history_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub format: WireFormat,
    pub sizes: BodySnapshot,
    pub roles: Vec<String>,
    pub tool_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextTarget {
    pub path: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replacement {
    pub path: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OptimizerResponse {
    pub replacements: Vec<Replacement>,
    pub roles: Vec<String>,
    pub tool_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptimizerError {
    UnsupportedFormat,
    InvalidResponse(&'static str),
    InvalidPath(String),
    DuplicatePath(String),
    UnknownPath(String),
    NotPlainTextTarget(String),
    ReplacementNotShorter(String),
    MetadataMismatch(&'static str),
    LimitExceeded(&'static str),
}

#[derive(Debug, Clone, Copy)]
pub struct CollectOptions {
    pub max_depth: usize,
    pub max_nodes: usize,
    pub max_bytes: usize,
}

impl Default for CollectOptions {
    fn default() -> Self {
        Self {
            max_depth: 32,
            max_nodes: 10_000,
            max_bytes: 16 * 1024 * 1024,
        }
    }
}

pub fn classify_wire_format(body: &Value) -> WireFormat {
    let Some(object) = body.as_object() else {
        return WireFormat::Unknown;
    };
    let chat = object.get("messages").is_some_and(Value::is_array)
        && object.get("anthropic_version").is_none();
    let responses = object.get("input").is_some_and(Value::is_array)
        || object.get("response_format").is_some() && object.get("messages").is_none();
    let anthropic = object
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|a| {
            a.iter().any(|m| {
                m.get("role").and_then(Value::as_str) == Some("user")
                    && m.get("content").is_some_and(|v| v.is_array())
            }) && object.get("anthropic_version").is_some()
        })
        || (object.get("anthropic_version").is_some()
            && object.get("messages").is_some()
            && object.get("system").is_some());
    let gemini = object.get("contents").is_some_and(Value::is_array)
        || object.get("systemInstruction").is_some();
    match [chat, responses, anthropic, gemini]
        .into_iter()
        .filter(|x| *x)
        .count()
    {
        1 if chat && !anthropic => WireFormat::Chat,
        1 if responses => WireFormat::Responses,
        1 if anthropic => WireFormat::Anthropic,
        1 if gemini => WireFormat::Gemini,
        0 => WireFormat::Unknown,
        _ => WireFormat::Ambiguous,
    }
}

pub fn snapshot(body: &Value) -> Snapshot {
    let format = classify_wire_format(body);
    let mut roles = Vec::new();
    let mut tool_ids = Vec::new();
    collect_metadata(body, &mut roles, &mut tool_ids);
    Snapshot {
        format,
        sizes: BodySnapshot {
            body_bytes: serde_json::to_vec(body).map_or(0, |v| v.len()),
            message_bytes: message_bytes(body),
            tool_schema_bytes: named_bytes(body, &["tools", "tool", "functions"]),
            tool_history_bytes: tool_history_bytes(body),
        },
        roles,
        tool_ids,
    }
}

pub fn byte_size_snapshot(body: &Value) -> BodySnapshot {
    snapshot(body).sizes
}

pub fn collect_text_targets(
    body: &Value,
    options: CollectOptions,
) -> Result<Vec<TextTarget>, OptimizerError> {
    if serde_json::to_vec(body).map_or(true, |v| v.len() > options.max_bytes) {
        return Err(OptimizerError::LimitExceeded("max_bytes"));
    }
    let mut out = Vec::new();
    let mut nodes = 0;
    walk(body, "", 0, &options, &mut nodes, &mut out, false)?;
    Ok(out)
}

pub fn validate_optimizer_response(
    original: &Value,
    response: &OptimizerResponse,
) -> Result<(), OptimizerError> {
    let snap = snapshot(original);
    if snap.format == WireFormat::Unknown || snap.format == WireFormat::Ambiguous {
        return Err(OptimizerError::UnsupportedFormat);
    }
    if response.roles != snap.roles {
        return Err(OptimizerError::MetadataMismatch("roles/order"));
    }
    if response.tool_ids != snap.tool_ids {
        return Err(OptimizerError::MetadataMismatch("tool ids/count/order"));
    }
    let targets = collect_text_targets(original, CollectOptions::default())?;
    let target_map: HashMap<_, _> = targets
        .iter()
        .map(|t| (t.path.as_str(), t.text.as_str()))
        .collect();
    let mut seen = HashSet::new();
    if response.replacements.is_empty() {
        return Err(OptimizerError::InvalidResponse("no replacements"));
    }
    for replacement in &response.replacements {
        if !seen.insert(replacement.path.as_str()) {
            return Err(OptimizerError::DuplicatePath(replacement.path.clone()));
        }
        let Some(old) = target_map.get(replacement.path.as_str()) else {
            return Err(OptimizerError::UnknownPath(replacement.path.clone()));
        };
        if replacement.text.trim().is_empty() || looks_like_json(replacement.text.trim()) {
            return Err(OptimizerError::NotPlainTextTarget(replacement.path.clone()));
        }
        if replacement.text.len() >= old.len() {
            return Err(OptimizerError::ReplacementNotShorter(
                replacement.path.clone(),
            ));
        }
    }
    Ok(())
}

pub fn apply_optimizer_response(
    original: &Value,
    response: &OptimizerResponse,
) -> Result<Value, OptimizerError> {
    validate_optimizer_response(original, response)?;
    let mut clone = original.clone();
    for replacement in &response.replacements {
        set_pointer(
            &mut clone,
            &replacement.path,
            Value::String(replacement.text.clone()),
        )?;
    }
    Ok(clone)
}

pub fn inject_system_prompt(body: &Value, prompt: &str) -> Result<Value, OptimizerError> {
    let format = classify_wire_format(body);
    if prompt.is_empty() || matches!(format, WireFormat::Unknown | WireFormat::Ambiguous) {
        return Ok(body.clone());
    }
    let mut out = body.clone();
    match format {
        WireFormat::Chat => {
            let array = out
                .get_mut("messages")
                .and_then(Value::as_array_mut)
                .ok_or(OptimizerError::UnsupportedFormat)?;
            if let Some(system) = array
                .iter_mut()
                .find(|m| m.get("role").and_then(Value::as_str) == Some("system"))
            {
                let content = system
                    .get_mut("content")
                    .ok_or(OptimizerError::UnsupportedFormat)?;
                inject_chat_content(content, prompt)?;
            } else {
                array.insert(0, serde_json::json!({"role":"system", "content":prompt}));
            }
        }
        WireFormat::Responses => {
            let instructions = out
                .as_object_mut()
                .ok_or(OptimizerError::UnsupportedFormat)?
                .entry("instructions")
                .or_insert_with(|| Value::String(String::new()));
            inject_text_string(instructions, prompt)?;
        }
        WireFormat::Anthropic => {
            let object = out
                .as_object_mut()
                .ok_or(OptimizerError::UnsupportedFormat)?;
            let content = object
                .entry("system")
                .or_insert_with(|| Value::String(String::new()));
            inject_anthropic_content(content, prompt)?;
        }
        WireFormat::Gemini => {
            let object = out
                .as_object_mut()
                .ok_or(OptimizerError::UnsupportedFormat)?;
            let instruction = object
                .entry("systemInstruction")
                .or_insert_with(|| serde_json::json!({"parts":[]}));
            inject_gemini_instruction(instruction, prompt)?;
        }
        _ => {}
    }
    Ok(out)
}

fn has_exact_text_segment(text: &str, segment: &str) -> bool {
    text == segment || text.split("\n\n").any(|part| part == segment)
}

fn inject_text_string(content: &mut Value, segment: &str) -> Result<(), OptimizerError> {
    match content {
        Value::String(s) => {
            if !has_exact_text_segment(s, segment) {
                let old = std::mem::take(s);
                *s = if old.is_empty() {
                    segment.to_owned()
                } else {
                    format!("{segment}\n\n{old}")
                };
            }
        }
        _ => return Err(OptimizerError::UnsupportedFormat),
    }
    Ok(())
}

fn inject_chat_content(content: &mut Value, prompt: &str) -> Result<(), OptimizerError> {
    match content {
        Value::String(_) => inject_text_string(content, prompt),
        Value::Array(parts) => {
            if !parts.iter().any(|part| {
                part.get("type").and_then(Value::as_str) == Some("text")
                    && part
                        .get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|text| has_exact_text_segment(text, prompt))
            }) {
                parts.insert(0, serde_json::json!({"type":"text", "text":prompt}));
            }
            Ok(())
        }
        _ => Err(OptimizerError::UnsupportedFormat),
    }
}

fn inject_anthropic_content(content: &mut Value, prompt: &str) -> Result<(), OptimizerError> {
    match content {
        Value::String(_) => inject_text_string(content, prompt),
        Value::Array(parts) => {
            if !parts.iter().any(|part| {
                part.get("type").and_then(Value::as_str) == Some("text")
                    && part
                        .get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|text| has_exact_text_segment(text, prompt))
            }) {
                let index = parts
                    .iter()
                    .position(|part| part.get("cache_control").is_some())
                    .unwrap_or(0);
                parts.insert(index, serde_json::json!({"type":"text", "text":prompt}));
            }
            Ok(())
        }
        _ => Err(OptimizerError::UnsupportedFormat),
    }
}

fn inject_gemini_instruction(instruction: &mut Value, prompt: &str) -> Result<(), OptimizerError> {
    if let Value::String(_) = instruction {
        return inject_text_string(instruction, prompt);
    }
    let parts = instruction
        .get_mut("parts")
        .and_then(Value::as_array_mut)
        .ok_or(OptimizerError::UnsupportedFormat)?;
    if !parts.iter().any(|part| {
        part.get("text")
            .and_then(Value::as_str)
            .is_some_and(|text| has_exact_text_segment(text, prompt))
    }) {
        parts.insert(0, serde_json::json!({"text":prompt}));
    }
    Ok(())
}

fn walk(
    v: &Value,
    path: &str,
    depth: usize,
    o: &CollectOptions,
    nodes: &mut usize,
    out: &mut Vec<TextTarget>,
    in_tool: bool,
) -> Result<(), OptimizerError> {
    *nodes += 1;
    if *nodes > o.max_nodes {
        return Err(OptimizerError::LimitExceeded("max_nodes"));
    }
    if depth > o.max_depth {
        return Err(OptimizerError::LimitExceeded("max_depth"));
    }
    let tool_here = in_tool || is_tool_container(v);
    if tool_here
        && let Some(s) = v.as_str()
        && is_text_leaf_path(path)
        && is_plain_text(s)
    {
        out.push(TextTarget {
            path: path.to_owned(),
            text: s.to_owned(),
        });
        return Ok(());
    }
    match v {
        Value::Object(m) => {
            for (k, child) in m {
                if is_protocol_key(k) {
                    continue;
                }
                let p = join(path, k);
                walk(child, &p, depth + 1, o, nodes, out, tool_here)?;
            }
        }
        Value::Array(a) => {
            for (i, child) in a.iter().enumerate() {
                walk(
                    child,
                    &join(path, &i.to_string()),
                    depth + 1,
                    o,
                    nodes,
                    out,
                    tool_here,
                )?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn is_tool_container(v: &Value) -> bool {
    let Some(m) = v.as_object() else {
        return false;
    };
    [
        "tool_call_id",
        "tool_use_id",
        "function_call_id",
        "functionResponse",
        "tool_result",
        "function_call_output",
    ]
    .iter()
    .any(|k| m.contains_key(*k))
        || matches!(
            m.get("role").and_then(Value::as_str),
            Some("tool" | "tool_result")
        )
        || matches!(
            m.get("type").and_then(Value::as_str),
            Some("tool_result" | "function_call_output" | "functionResponse")
        )
}
fn is_protocol_key(k: &str) -> bool {
    matches!(
        k,
        "cache_control"
            | "cacheControl"
            | "document"
            | "thinking"
            | "redacted_thinking"
            | "signature"
    )
}
fn is_text_leaf_path(path: &str) -> bool {
    matches!(
        path.rsplit('/').next(),
        Some("content" | "text" | "output" | "response")
    )
}
fn is_plain_text(s: &str) -> bool {
    !s.trim().is_empty() && !looks_like_json(s.trim())
}
fn looks_like_json(s: &str) -> bool {
    (s.starts_with('{') && s.ends_with('}'))
        || (s.starts_with('[') && s.ends_with(']'))
        || serde_json::from_str::<Value>(s).is_ok()
}
fn join(base: &str, key: &str) -> String {
    format!("{base}/{}", key.replace('~', "~0").replace('/', "~1"))
}

fn set_pointer(root: &mut Value, pointer: &str, value: Value) -> Result<(), OptimizerError> {
    if !pointer.starts_with('/') {
        return Err(OptimizerError::InvalidPath(pointer.to_owned()));
    }
    let parts: Vec<_> = pointer[1..]
        .split('/')
        .map(|s| s.replace("~1", "/").replace("~0", "~"))
        .collect();
    let mut current = root;
    for part in &parts[..parts.len().saturating_sub(1)] {
        current = match current {
            Value::Object(m) => m
                .get_mut(part)
                .ok_or_else(|| OptimizerError::InvalidPath(pointer.to_owned()))?,
            Value::Array(a) => {
                let index = part
                    .parse::<usize>()
                    .map_err(|_| OptimizerError::InvalidPath(pointer.to_owned()))?;
                a.get_mut(index)
                    .ok_or_else(|| OptimizerError::InvalidPath(pointer.to_owned()))?
            }
            _ => return Err(OptimizerError::InvalidPath(pointer.to_owned())),
        };
    }
    let Some(last) = parts.last() else {
        return Err(OptimizerError::InvalidPath(pointer.to_owned()));
    };
    match current {
        Value::Object(m) => {
            if !m.contains_key(last) {
                return Err(OptimizerError::InvalidPath(pointer.to_owned()));
            }
            m.insert(last.clone(), value);
        }
        Value::Array(a) => {
            let i = last
                .parse::<usize>()
                .map_err(|_| OptimizerError::InvalidPath(pointer.to_owned()))?;
            if i >= a.len() {
                return Err(OptimizerError::InvalidPath(pointer.to_owned()));
            }
            a[i] = value;
        }
        _ => return Err(OptimizerError::InvalidPath(pointer.to_owned())),
    }
    Ok(())
}

fn collect_metadata(v: &Value, roles: &mut Vec<String>, ids: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            if let Some(r) = m.get("role").and_then(Value::as_str) {
                roles.push(r.to_owned());
            }
            for k in ["id", "tool_call_id", "tool_use_id", "call_id"] {
                if let Some(s) = m.get(k).and_then(Value::as_str) {
                    ids.push(s.to_owned());
                    break;
                }
            }
            for x in m.values() {
                collect_metadata(x, roles, ids);
            }
        }
        Value::Array(a) => {
            for x in a {
                collect_metadata(x, roles, ids)
            }
        }
        _ => {}
    }
}
fn named_bytes(v: &Value, names: &[&str]) -> usize {
    match v {
        Value::Object(m) => m
            .iter()
            .map(|(k, x)| {
                if names.contains(&k.as_str()) {
                    serde_json::to_vec(x).map_or(0, |b| b.len())
                } else {
                    named_bytes(x, names)
                }
            })
            .sum(),
        Value::Array(a) => a.iter().map(|x| named_bytes(x, names)).sum(),
        _ => 0,
    }
}
fn message_bytes(v: &Value) -> usize {
    v.get("messages")
        .or_else(|| v.get("input"))
        .or_else(|| v.get("contents"))
        .map_or(0, |x| serde_json::to_vec(x).map_or(0, |b| b.len()))
}
fn tool_history_bytes(v: &Value) -> usize {
    let mut total = 0;
    fn rec(v: &Value, t: &mut usize) {
        if is_tool_container(v) {
            *t += serde_json::to_vec(v).map_or(0, |b| b.len());
        }
        match v {
            Value::Object(m) => {
                for x in m.values() {
                    rec(x, t)
                }
            }
            Value::Array(a) => {
                for x in a {
                    rec(x, t)
                }
            }
            _ => {}
        }
    }
    rec(v, &mut total);
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    fn chat() -> Value {
        serde_json::json!({"messages":[{"role":"user","content":"hi"},{"role":"tool","tool_call_id":"x","content":[{"type":"text","text":"long result here"}]}],"tools":[{"type":"function","function":{"name":"x"}}]})
    }
    #[test]
    fn classify_ambiguous_and_unknown() {
        assert_eq!(
            classify_wire_format(&serde_json::json!({})),
            WireFormat::Unknown
        );
        assert_eq!(
            classify_wire_format(&serde_json::json!({"messages":[],"contents":[]})),
            WireFormat::Ambiguous
        );
    }
    #[test]
    fn snapshot_unicode_and_sizes() {
        let s = byte_size_snapshot(&chat());
        assert!(s.body_bytes > s.message_bytes);
        assert!(
            serde_json::to_string(&serde_json::json!("é"))
                .unwrap()
                .len()
                > 2
        );
    }
    #[test]
    fn targets_nested_and_skips_protocol() {
        let t = collect_text_targets(&chat(), CollectOptions::default()).unwrap();
        assert_eq!(t.len(), 1);
        assert!(t[0].path.contains("/1/content/0/text"));
    }
    #[test]
    fn depth_nodes_bytes_errors() {
        assert!(matches!(
            collect_text_targets(
                &chat(),
                CollectOptions {
                    max_depth: 1,
                    ..Default::default()
                }
            ),
            Err(OptimizerError::LimitExceeded("max_depth"))
        ));
        assert!(matches!(
            collect_text_targets(
                &chat(),
                CollectOptions {
                    max_bytes: 1,
                    ..Default::default()
                }
            ),
            Err(OptimizerError::LimitExceeded("max_bytes"))
        ));
    }
    #[test]
    fn invalid_is_unchanged_and_duplicate_ids_rejected() {
        let b = chat();
        let r = OptimizerResponse {
            replacements: vec![Replacement {
                path: "/1".into(),
                text: "x".into(),
            }],
            ..Default::default()
        };
        assert!(apply_optimizer_response(&b, &r).is_err());
        assert_eq!(b, chat());
        let r = OptimizerResponse {
            roles: vec!["user".into(), "tool".into()],
            tool_ids: vec!["x".into(), "x".into()],
            ..Default::default()
        };
        assert!(validate_optimizer_response(&b, &r).is_err());
    }
    #[test]
    fn applies_transactionally_and_requires_shorter() {
        let b = chat();
        let r = OptimizerResponse {
            replacements: vec![Replacement {
                path: "/messages/1/content/0/text".into(),
                text: "short".into(),
            }],
            roles: vec!["user".into(), "tool".into()],
            tool_ids: vec!["x".into()],
        };
        let out = apply_optimizer_response(&b, &r).unwrap();
        assert_eq!(out["messages"][1]["content"][0]["text"], "short");
    }
    #[test]
    fn prompt_is_idempotent_and_preserves_blocks() {
        let b = serde_json::json!({"messages":[{"role":"user","content":[{"type":"image"}]}]});
        let a = inject_system_prompt(&b, "P").unwrap();
        let c = inject_system_prompt(&a, "P").unwrap();
        assert_eq!(a, c);
        assert_eq!(a["messages"][0]["content"], "P");
        assert_eq!(a["messages"][1]["content"][0]["type"], "image");
    }
    #[test]
    fn anthropic_prompt_and_cache_blocks() {
        let b = serde_json::json!({"anthropic_version":"2023","system":[{"type":"text","text":"old","cache_control":{"type":"ephemeral"}}],"messages":[]});
        let a = inject_system_prompt(&b, "P").unwrap();
        assert_eq!(a["system"][0]["text"], "P");
        assert_eq!(a["system"][1]["cache_control"]["type"], "ephemeral");
    }
    #[test]
    fn responses_and_gemini_prompt_injection_are_idempotent() {
        let responses = serde_json::json!({"input":[{"role":"user","content":"hello"}]});
        let injected = inject_system_prompt(&responses, "system").unwrap();
        assert_eq!(injected["instructions"], "system");
        assert_eq!(inject_system_prompt(&injected, "system").unwrap(), injected);
        let gemini = serde_json::json!({"contents":[{"role":"user","parts":[{"text":"hello"}]}]});
        let injected = inject_system_prompt(&gemini, "system").unwrap();
        assert_eq!(injected["systemInstruction"]["parts"][0]["text"], "system");
        assert_eq!(inject_system_prompt(&injected, "system").unwrap(), injected);
    }
    #[test]
    fn response_errors_cover_json_and_equal() {
        let b = chat();
        let p = "/messages/1/content/0/text";
        for text in ["{}", "long result here"] {
            let r = OptimizerResponse {
                replacements: vec![Replacement {
                    path: p.into(),
                    text: text.into(),
                }],
                ..Default::default()
            };
            assert!(validate_optimizer_response(&b, &r).is_err());
        }
    }
}
